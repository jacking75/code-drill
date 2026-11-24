using System.Text;
using System.Xml.Linq;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.Text;

namespace CodeDrill.CSharpAnalyzer;

public sealed class WorkspaceContext
{
    public string RootPath { get; }
    public IReadOnlyList<CSharpCompilation> Compilations { get; }
    public IReadOnlyDictionary<SyntaxTree, SemanticModel> TreeModels { get; }
    public IReadOnlySet<SyntaxTree> WorkspaceTrees { get; }
    public IReadOnlyList<INamedTypeSymbol> AllNamedTypes { get; }

    public WorkspaceContext(
        string rootPath,
        List<CSharpCompilation> compilations,
        Dictionary<SyntaxTree, SemanticModel> treeModels,
        HashSet<SyntaxTree> workspaceTrees,
        List<INamedTypeSymbol> allNamedTypes)
    {
        RootPath = rootPath;
        Compilations = compilations;
        TreeModels = treeModels;
        WorkspaceTrees = workspaceTrees;
        AllNamedTypes = allNamedTypes;
    }

    public bool IsInWorkspace(ISymbol symbol)
    {
        foreach (var loc in symbol.Locations)
        {
            if (loc.IsInSource && loc.SourceTree != null && WorkspaceTrees.Contains(loc.SourceTree))
                return true;
        }
        return false;
    }

    public SemanticModel? GetSemanticModel(SyntaxTree? tree)
    {
        if (tree == null)
            return null;
        return TreeModels.TryGetValue(tree, out var model) ? model : null;
    }

    public string GetRelativePath(string fullPath)
    {
        try
        {
            return Path.GetRelativePath(RootPath, fullPath).Replace('\\', '/');
        }
        catch
        {
            return fullPath.Replace('\\', '/');
        }
    }
}

public static class WorkspaceCompiler
{
    private static readonly HashSet<string> ExcludedDirNames = new(StringComparer.OrdinalIgnoreCase)
    {
        "bin", "obj", ".git", ".vs", ".idea", "node_modules", ".code-drill", "TestResults", "artifacts", "packages"
    };

    private static readonly string[] DefaultImplicitUsings =
    [
        "global using global::System;",
        "global using global::System.Collections.Generic;",
        "global using global::System.IO;",
        "global using global::System.Linq;",
        "global using global::System.Net.Http;",
        "global using global::System.Threading;",
        "global using global::System.Threading.Tasks;"
    ];

    public static WorkspaceContext Load(string targetPath)
    {
        Encoding.RegisterProvider(CodePagesEncodingProvider.Instance);

        string fullTarget = Path.GetFullPath(targetPath);
        string rootDir;
        List<string> csprojFiles = new();

        if (File.Exists(fullTarget))
        {
            rootDir = Path.GetDirectoryName(fullTarget) ?? Directory.GetCurrentDirectory();
            if (fullTarget.EndsWith(".csproj", StringComparison.OrdinalIgnoreCase))
            {
                CollectTransitiveCsprojs(fullTarget, csprojFiles);
                rootDir = FindCommonRoot(csprojFiles) ?? rootDir;
            }
            else if (fullTarget.EndsWith(".sln", StringComparison.OrdinalIgnoreCase))
            {
                foreach (var slnProj in ParseSlnProjects(fullTarget))
                    CollectTransitiveCsprojs(slnProj, csprojFiles);
                rootDir = FindCommonRoot(csprojFiles) ?? rootDir;
            }
            else if (fullTarget.EndsWith(".cs", StringComparison.OrdinalIgnoreCase))
            {
                string? nearestCsproj = FindNearestEnclosingCsproj(rootDir);
                if (nearestCsproj != null)
                {
                    CollectTransitiveCsprojs(nearestCsproj, csprojFiles);
                    rootDir = FindCommonRoot(csprojFiles) ?? rootDir;
                }
            }
        }
        else if (Directory.Exists(fullTarget))
        {
            rootDir = fullTarget;
            foreach (var dirProj in EnumerateFilesFiltered(rootDir, "*.csproj"))
                CollectTransitiveCsprojs(dirProj, csprojFiles);
            if (csprojFiles.Count > 0)
                rootDir = FindCommonRoot(csprojFiles) ?? rootDir;
        }
        else
        {
            throw new DirectoryNotFoundException($"Target path not found: {targetPath}");
        }

        var runtimeRefs = LoadRuntimeMetadataReferences();
        var compilations = new List<CSharpCompilation>();
        var treeModels = new Dictionary<SyntaxTree, SemanticModel>();
        var workspaceTrees = new HashSet<SyntaxTree>();

        if (csprojFiles.Count > 0)
        {
            BuildProjectGraphCompilations(rootDir, csprojFiles, runtimeRefs, compilations, treeModels, workspaceTrees);
        }
        else
        {
            // Only scan loose .cs files when no .csproj exists in target
            var looseCsFiles = EnumerateFilesFiltered(rootDir, "*.cs").ToList();
            if (looseCsFiles.Count > 0)
            {
                var parseOptions = CSharpParseOptions.Default.WithLanguageVersion(LanguageVersion.Preview);
                var trees = new List<SyntaxTree>();
                foreach (var file in looseCsFiles)
                {
                    var tree = ParseCsFile(file, parseOptions);
                    trees.Add(tree);
                    workspaceTrees.Add(tree);
                }

                var implicitTree = CSharpSyntaxTree.ParseText(string.Join("\n", DefaultImplicitUsings), parseOptions);
                var comp = CSharpCompilation.Create(
                    "LooseSources",
                    trees.Append(implicitTree),
                    runtimeRefs,
                    new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, allowUnsafe: true));

                compilations.Add(comp);
                foreach (var tree in trees)
                {
                    treeModels[tree] = comp.GetSemanticModel(tree);
                }
            }
        }

        var allNamedTypes = new List<INamedTypeSymbol>();
        var seenTypeLocations = new HashSet<string>();
        foreach (var comp in compilations)
        {
            CollectNamedTypes(comp.Assembly.GlobalNamespace, workspaceTrees, allNamedTypes, seenTypeLocations);
        }

        return new WorkspaceContext(rootDir, compilations, treeModels, workspaceTrees, allNamedTypes);
    }

    private sealed class CsprojSpec
    {
        public required string CsprojPath { get; init; }
        public required string ProjectDir { get; init; }
        public required string AssemblyName { get; init; }
        public required bool ImplicitUsings { get; init; }
        public required List<string> PreprocessorSymbols { get; init; }
        public required List<string> ProjectReferences { get; init; }
        public required List<string> HintDllPaths { get; init; }
    }

    private static void BuildProjectGraphCompilations(
        string rootDir,
        List<string> csprojPaths,
        List<MetadataReference> runtimeRefs,
        List<CSharpCompilation> compilations,
        Dictionary<SyntaxTree, SemanticModel> treeModels,
        HashSet<SyntaxTree> workspaceTrees)
    {
        var specs = new Dictionary<string, CsprojSpec>(StringComparer.OrdinalIgnoreCase);
        var queue = new Queue<string>(csprojPaths.Select(Path.GetFullPath));

        while (queue.Count > 0)
        {
            string projPath = queue.Dequeue();
            if (specs.ContainsKey(projPath) || !File.Exists(projPath))
                continue;

            var spec = ParseCsproj(projPath);
            specs[projPath] = spec;
            foreach (var dep in spec.ProjectReferences)
            {
                if (!specs.ContainsKey(dep))
                    queue.Enqueue(dep);
            }
        }

        // Order projects topologically so dependencies are compiled first
        var ordered = TopologicalSort(specs);

        // Determine nested project directories so parent project does not swallow child project's .cs files
        var allProjDirs = specs.Values.Select(s => NormalizeDir(s.ProjectDir)).ToHashSet(StringComparer.OrdinalIgnoreCase);

        var builtByPath = new Dictionary<string, CSharpCompilation>(StringComparer.OrdinalIgnoreCase);

        foreach (var spec in ordered)
        {
            string myDir = NormalizeDir(spec.ProjectDir);
            var nestedProjDirs = allProjDirs
                .Where(d => !d.Equals(myDir, StringComparison.OrdinalIgnoreCase) && d.StartsWith(myDir, StringComparison.OrdinalIgnoreCase))
                .ToList();

            var parseOptions = CSharpParseOptions.Default
                .WithLanguageVersion(LanguageVersion.Preview)
                .WithPreprocessorSymbols(spec.PreprocessorSymbols);

            var csFiles = EnumerateFilesFiltered(spec.ProjectDir, "*.cs")
                .Where(f =>
                {
                    string full = Path.GetFullPath(f);
                    return !nestedProjDirs.Any(nd => full.StartsWith(nd, StringComparison.OrdinalIgnoreCase));
                })
                .ToList();

            var projectTrees = new List<SyntaxTree>();
            foreach (var file in csFiles)
            {
                var tree = ParseCsFile(file, parseOptions);
                projectTrees.Add(tree);
                workspaceTrees.Add(tree);
            }

            var compTrees = new List<SyntaxTree>(projectTrees);
            if (spec.ImplicitUsings)
            {
                compTrees.Add(CSharpSyntaxTree.ParseText(string.Join("\n", DefaultImplicitUsings), parseOptions));
            }

            var refs = new List<MetadataReference>(runtimeRefs);
            foreach (var hintDll in spec.HintDllPaths)
            {
                if (File.Exists(hintDll))
                {
                    try { refs.Add(MetadataReference.CreateFromFile(hintDll)); } catch { }
                }
            }

            foreach (var depPath in spec.ProjectReferences)
            {
                if (builtByPath.TryGetValue(depPath, out var depComp))
                {
                    refs.Add(depComp.ToMetadataReference());
                }
            }

            var comp = CSharpCompilation.Create(
                spec.AssemblyName,
                compTrees,
                refs,
                new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, allowUnsafe: true));

            builtByPath[spec.CsprojPath] = comp;
            compilations.Add(comp);

            foreach (var tree in projectTrees)
            {
                treeModels[tree] = comp.GetSemanticModel(tree);
            }
        }
    }

    private static List<CsprojSpec> TopologicalSort(Dictionary<string, CsprojSpec> specs)
    {
        var result = new List<CsprojSpec>();
        var state = new Dictionary<string, int>(StringComparer.OrdinalIgnoreCase); // 0=unvisited, 1=visiting, 2=visited

        void Visit(string path)
        {
            if (!specs.TryGetValue(path, out var spec))
                return;
            if (state.TryGetValue(path, out int st))
            {
                if (st == 2 || st == 1)
                    return;
            }

            state[path] = 1;
            foreach (var dep in spec.ProjectReferences)
            {
                Visit(dep);
            }
            state[path] = 2;
            result.Add(spec);
        }

        foreach (var key in specs.Keys)
        {
            Visit(key);
        }
        return result;
    }

    private static CsprojSpec ParseCsproj(string csprojPath)
    {
        string fullPath = Path.GetFullPath(csprojPath);
        string projDir = Path.GetDirectoryName(fullPath) ?? Directory.GetCurrentDirectory();
        string assemblyName = Path.GetFileNameWithoutExtension(fullPath);
        bool implicitUsings = false;
        var symbols = new List<string> { "DEBUG", "TRACE" };
        var projRefs = new List<string>();
        var hintDlls = new List<string>();

        try
        {
            var doc = XDocument.Load(fullPath);
            string sdkAttr = doc.Root?.Attribute("Sdk")?.Value ?? string.Empty;
            if (sdkAttr.Contains("Microsoft.NET.Sdk.Web", StringComparison.OrdinalIgnoreCase))
            {
                implicitUsings = true;
            }

            foreach (var el in doc.Descendants())
            {
                string local = el.Name.LocalName;
                if (local.Equals("AssemblyName", StringComparison.OrdinalIgnoreCase) && !string.IsNullOrWhiteSpace(el.Value))
                {
                    assemblyName = el.Value.Trim();
                }
                else if (local.Equals("ImplicitUsings", StringComparison.OrdinalIgnoreCase))
                {
                    string v = el.Value.Trim();
                    implicitUsings = v.Equals("enable", StringComparison.OrdinalIgnoreCase) || v.Equals("true", StringComparison.OrdinalIgnoreCase);
                }
                else if (local.Equals("DefineConstants", StringComparison.OrdinalIgnoreCase))
                {
                    foreach (var tok in el.Value.Split([';', ',', ' '], StringSplitOptions.RemoveEmptyEntries))
                    {
                        if (!tok.Contains('$') && !symbols.Contains(tok))
                            symbols.Add(tok);
                    }
                }
                else if (local.Equals("ProjectReference", StringComparison.OrdinalIgnoreCase))
                {
                    string? inc = el.Attribute("Include")?.Value;
                    if (!string.IsNullOrWhiteSpace(inc))
                    {
                        string resolved = Path.GetFullPath(Path.Combine(projDir, inc.Replace('\\', Path.DirectorySeparatorChar)));
                        if (File.Exists(resolved))
                            projRefs.Add(resolved);
                    }
                }
                else if (local.Equals("HintPath", StringComparison.OrdinalIgnoreCase) && !string.IsNullOrWhiteSpace(el.Value))
                {
                    string resolved = Path.GetFullPath(Path.Combine(projDir, el.Value.Trim().Replace('\\', Path.DirectorySeparatorChar)));
                    if (File.Exists(resolved))
                        hintDlls.Add(resolved);
                }
            }
        }
        catch
        {
            // Keep safe defaults
        }

        return new CsprojSpec
        {
            CsprojPath = fullPath,
            ProjectDir = projDir,
            AssemblyName = assemblyName,
            ImplicitUsings = implicitUsings,
            PreprocessorSymbols = symbols,
            ProjectReferences = projRefs,
            HintDllPaths = hintDlls
        };
    }

    private static void CollectTransitiveCsprojs(string startCsproj, List<string> collected)
    {
        var visited = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var queue = new Queue<string>();
        queue.Enqueue(Path.GetFullPath(startCsproj));

        while (queue.Count > 0)
        {
            var cur = queue.Dequeue();
            if (!visited.Add(cur) || !File.Exists(cur))
                continue;
            if (!collected.Any(existing => existing.Equals(cur, StringComparison.OrdinalIgnoreCase)))
                collected.Add(cur);
            var spec = ParseCsproj(cur);
            foreach (var dep in spec.ProjectReferences)
                queue.Enqueue(dep);
        }
    }

    private static string? FindNearestEnclosingCsproj(string startDir)
    {
        string? cur = Path.GetFullPath(startDir);
        while (!string.IsNullOrEmpty(cur) && Directory.Exists(cur))
        {
            var found = Directory.GetFiles(cur, "*.csproj").FirstOrDefault();
            if (found != null)
                return found;
            cur = Directory.GetParent(cur)?.FullName;
        }
        return null;
    }

    private static List<string> ParseSlnProjects(string slnPath)
    {
        var results = new List<string>();
        string slnDir = Path.GetDirectoryName(Path.GetFullPath(slnPath)) ?? Directory.GetCurrentDirectory();
        foreach (var line in File.ReadAllLines(slnPath))
        {
            var trimmed = line.Trim();
            if (!trimmed.StartsWith("Project(", StringComparison.OrdinalIgnoreCase))
                continue;
            var parts = trimmed.Split(',');
            if (parts.Length < 2)
                continue;
            string relPath = parts[1].Trim().Trim('"');
            if (relPath.EndsWith(".csproj", StringComparison.OrdinalIgnoreCase))
            {
                string full = Path.GetFullPath(Path.Combine(slnDir, relPath.Replace('\\', Path.DirectorySeparatorChar)));
                if (File.Exists(full))
                    results.Add(full);
            }
        }
        return results;
    }

    private static string? FindCommonRoot(List<string> paths)
    {
        if (paths.Count == 0)
            return null;
        string? current = Path.GetDirectoryName(paths[0]);
        foreach (var p in paths.Skip(1))
        {
            string? dir = Path.GetDirectoryName(p);
            while (!string.IsNullOrEmpty(current) && dir != null &&
                   !NormalizeDir(dir).StartsWith(NormalizeDir(current), StringComparison.OrdinalIgnoreCase))
            {
                current = Directory.GetParent(current)?.FullName;
            }
        }
        return current;
    }

    private static string NormalizeDir(string dir)
    {
        string full = Path.GetFullPath(dir);
        if (!full.EndsWith(Path.DirectorySeparatorChar))
            full += Path.DirectorySeparatorChar;
        return full;
    }

    private static SyntaxTree ParseCsFile(string filePath, CSharpParseOptions options)
    {
        byte[] bytes = File.ReadAllBytes(filePath);
        string text;
        try
        {
            var utf8Strict = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false, throwOnInvalidBytes: true);
            // Strip UTF-8 BOM if present
            int offset = (bytes.Length >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF) ? 3 : 0;
            text = utf8Strict.GetString(bytes, offset, bytes.Length - offset);
        }
        catch
        {
            var cp949 = Encoding.GetEncoding(949);
            text = cp949.GetString(bytes);
        }

        return CSharpSyntaxTree.ParseText(SourceText.From(text, Encoding.UTF8), options, path: Path.GetFullPath(filePath));
    }

    private static List<MetadataReference> LoadRuntimeMetadataReferences()
    {
        var refs = new List<MetadataReference>();
        if (AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES") is string tpa)
        {
            foreach (var dll in tpa.Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries))
            {
                if (dll.EndsWith(".dll", StringComparison.OrdinalIgnoreCase) && File.Exists(dll))
                {
                    try { refs.Add(MetadataReference.CreateFromFile(dll)); } catch { }
                }
            }
        }
        return refs;
    }

    private static IEnumerable<string> EnumerateFilesFiltered(string rootDir, string pattern)
    {
        var stack = new Stack<string>();
        stack.Push(rootDir);

        while (stack.Count > 0)
        {
            string current = stack.Pop();
            IEnumerable<string> files;
            try
            {
                files = Directory.EnumerateFiles(current, pattern);
            }
            catch
            {
                continue;
            }

            foreach (var f in files)
            {
                if (f.EndsWith(".g.cs", StringComparison.OrdinalIgnoreCase) ||
                    f.EndsWith(".Designer.cs", StringComparison.OrdinalIgnoreCase) ||
                    f.EndsWith("AssemblyAttributes.cs", StringComparison.OrdinalIgnoreCase) ||
                    f.EndsWith("AssemblyInfo.cs", StringComparison.OrdinalIgnoreCase))
                {
                    continue;
                }
                yield return f;
            }

            IEnumerable<string> subDirs;
            try
            {
                subDirs = Directory.EnumerateDirectories(current);
            }
            catch
            {
                continue;
            }

            foreach (var sub in subDirs)
            {
                string dirName = Path.GetFileName(sub);
                if (!ExcludedDirNames.Contains(dirName))
                    stack.Push(sub);
            }
        }
    }

    private static void CollectNamedTypes(
        INamespaceSymbol ns,
        IReadOnlySet<SyntaxTree> workspaceTrees,
        List<INamedTypeSymbol> output,
        HashSet<string> seenLocations)
    {
        foreach (var type in ns.GetTypeMembers())
        {
            CollectNamedTypeRecursive(type, workspaceTrees, output, seenLocations);
        }

        foreach (var childNs in ns.GetNamespaceMembers())
        {
            CollectNamedTypes(childNs, workspaceTrees, output, seenLocations);
        }
    }

    private static void CollectNamedTypeRecursive(
        INamedTypeSymbol type,
        IReadOnlySet<SyntaxTree> workspaceTrees,
        List<INamedTypeSymbol> output,
        HashSet<string> seenLocations)
    {
        var loc = type.Locations.FirstOrDefault(l => l.IsInSource && l.SourceTree != null && workspaceTrees.Contains(l.SourceTree));
        if (loc != null)
        {
            string key = $"{loc.SourceTree!.FilePath}:{loc.SourceSpan.Start}";
            if (seenLocations.Add(key))
            {
                output.Add(type);
            }
        }

        foreach (var nested in type.GetTypeMembers())
        {
            CollectNamedTypeRecursive(nested, workspaceTrees, output, seenLocations);
        }
    }
}
