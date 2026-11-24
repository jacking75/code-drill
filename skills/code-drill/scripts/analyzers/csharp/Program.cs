using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;

namespace CodeDrill.CSharpAnalyzer;

public static class Program
{
    private static readonly JsonSerializerOptions JsonOpts = new()
    {
        WriteIndented = true,
        Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping
    };

    public static int Main(string[] args)
    {
        Console.OutputEncoding = new UTF8Encoding(false);
        Console.InputEncoding = new UTF8Encoding(false);

        if (args.Length == 0 || args[0] is "-h" or "--help" or "help")
        {
            PrintUsage();
            return 0;
        }

        try
        {
            string command = args[0].ToLowerInvariant();
            return command switch
            {
                "search" => RunSearch(args[1..]),
                "extract" => RunExtract(args[1..]),
                _ => Fail($"Unknown command '{command}'. Expected 'search' or 'extract'.")
            };
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"[CodeDrill.CSharpAnalyzer Error] {ex.Message}");
            return 1;
        }
    }

    private static int RunSearch(string[] args)
    {
        string root = Directory.GetCurrentDirectory();
        string query = "*";
        string kind = "all";
        int limit = 60;
        string? outputPath = null;

        for (int i = 0; i < args.Length; i++)
        {
            switch (args[i])
            {
                case "--root":
                case "--target":
                    root = RequireValue(args, ref i);
                    break;
                case "--query":
                case "-q":
                    query = RequireValue(args, ref i);
                    break;
                case "--kind":
                    kind = RequireValue(args, ref i).ToLowerInvariant();
                    break;
                case "--limit":
                    limit = int.Parse(RequireValue(args, ref i));
                    break;
                case "--output":
                case "-o":
                    outputPath = RequireValue(args, ref i);
                    break;
            }
        }

        var ctx = WorkspaceCompiler.Load(root);
        var resolver = new SymbolResolver(ctx);
        var extractor = new CallExtractor(ctx, resolver);
        var response = extractor.SearchSymbols(query, kind, limit);

        string json = JsonSerializer.Serialize(response, JsonOpts);
        WriteOutput(json, outputPath);
        return 0;
    }

    private static int RunExtract(string[] args)
    {
        string root = Directory.GetCurrentDirectory();
        var entries = new List<string>();
        string? title = null;
        string? userQuery = null;
        string? outputPath = null;

        for (int i = 0; i < args.Length; i++)
        {
            switch (args[i])
            {
                case "--root":
                case "--target":
                    root = RequireValue(args, ref i);
                    break;
                case "--entry":
                case "-e":
                    entries.Add(RequireValue(args, ref i));
                    break;
                case "--title":
                    title = RequireValue(args, ref i);
                    break;
                case "--query":
                    userQuery = RequireValue(args, ref i);
                    break;
                case "--output":
                case "-o":
                    outputPath = RequireValue(args, ref i);
                    break;
            }
        }

        if (entries.Count == 0)
            return Fail("At least one '--entry <Class.Method | File.cs:Line | Class>' argument is required.");

        var ctx = WorkspaceCompiler.Load(root);
        var resolver = new SymbolResolver(ctx);
        var extractor = new CallExtractor(ctx, resolver);
        var graph = extractor.ExtractFlowGraph(entries, title, userQuery);

        string json = JsonSerializer.Serialize(graph, JsonOpts);
        WriteOutput(json, outputPath);
        return 0;
    }

    private static void WriteOutput(string content, string? outputPath)
    {
        if (!string.IsNullOrWhiteSpace(outputPath))
        {
            string full = Path.GetFullPath(outputPath!);
            string? dir = Path.GetDirectoryName(full);
            if (!string.IsNullOrEmpty(dir))
                Directory.CreateDirectory(dir);

            File.WriteAllText(full, content, new UTF8Encoding(false));
            Console.WriteLine($"Wrote output to {full}");
        }
        else
        {
            Console.WriteLine(content);
        }
    }

    private static string RequireValue(string[] args, ref int index)
    {
        if (index + 1 >= args.Length)
            throw new ArgumentException($"Missing value after '{args[index]}'.");
        index++;
        return args[index];
    }

    private static int Fail(string message)
    {
        Console.Error.WriteLine(message);
        return 1;
    }

    private static void PrintUsage()
    {
        Console.WriteLine("""
            CodeDrill C# Analyzer (Roslyn)
            Usage:
              search  --root <dir|sln|csproj> [--query <keyword>] [--kind all|method|class] [--limit 60] [--output <file.json>]
              extract --root <dir|sln|csproj> --entry <Class.Method|File.cs:Line|Class> [--entry ...] [--title <str>] [--query <str>] [--output <file.json>]
            """);
    }
}
