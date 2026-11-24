using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;

namespace CodeDrill.CSharpAnalyzer;

public sealed class CallExtractor
{
    private readonly WorkspaceContext _ctx;
    private readonly SymbolResolver _resolver;

    private readonly record struct WorkItem(ISymbol Symbol, SyntaxTree? PreferredPartTree, string SymbolId);

    public CallExtractor(WorkspaceContext ctx, SymbolResolver resolver)
    {
        _ctx = ctx;
        _resolver = resolver;
    }

    public SearchResponse SearchSymbols(string query, string kindFilter = "all", int limit = 60)
    {
        var matches = new List<SearchMatchItem>();
        string q = query.Trim();

        foreach (var type in _ctx.AllNamedTypes)
        {
            if (kindFilter is "all" or "class" or "type")
            {
                if (MatchesQuery(type.Name, type.ToDisplayString(), q))
                {
                    var loc = GetWorkspaceLocation(type);
                    if (loc != null)
                    {
                        var lineSpan = loc.GetLineSpan();
                        matches.Add(new SearchMatchItem
                        {
                            SymbolId = SymbolResolver.GetSymbolId(type),
                            Kind = type.TypeKind.ToString(),
                            Name = type.Name,
                            FullName = type.ToDisplayString(),
                            Signature = $"{type.TypeKind.ToString().ToLowerInvariant()} {type.ToDisplayString()}",
                            FilePath = _ctx.GetRelativePath(lineSpan.Path),
                            Line = lineSpan.StartLinePosition.Line + 1
                        });
                    }
                }
            }

            if (kindFilter is "all" or "method")
            {
                foreach (var member in type.GetMembers())
                {
                    if (member is IMethodSymbol method && !method.IsImplicitlyDeclared &&
                        method.MethodKind is MethodKind.Ordinary or MethodKind.Constructor or MethodKind.ExplicitInterfaceImplementation)
                    {
                        string full = $"{type.ToDisplayString()}.{method.Name}";
                        if (MatchesQuery(method.Name, full, q))
                        {
                            var loc = GetWorkspaceLocation(method);
                            if (loc != null)
                            {
                                var lineSpan = loc.GetLineSpan();
                                matches.Add(new SearchMatchItem
                                {
                                    SymbolId = SymbolResolver.GetSymbolId(method),
                                    Kind = method.MethodKind == MethodKind.Constructor ? "Constructor" : "Method",
                                    Name = method.Name,
                                    FullName = full,
                                    Signature = FormatMethodSignature(method),
                                    FilePath = _ctx.GetRelativePath(lineSpan.Path),
                                    Line = lineSpan.StartLinePosition.Line + 1
                                });
                            }
                        }
                    }
                }
            }
        }

        var sorted = matches
            .OrderBy(m => ScoreMatch(m, q))
            .ThenBy(m => m.FilePath)
            .ThenBy(m => m.Line)
            .Take(limit)
            .ToList();

        return new SearchResponse
        {
            ProjectRoot = _ctx.RootPath.Replace('\\', '/'),
            Query = query,
            Matches = sorted
        };
    }

    public DrillGraph ExtractFlowGraph(IReadOnlyList<string> entrySpecs, string? title, string? userQuery)
    {
        var graph = new DrillGraph();
        graph.Metadata.ProjectRoot = _ctx.RootPath.Replace('\\', '/');
        graph.Metadata.Query = userQuery ?? string.Join(", ", entrySpecs);

        var rootSymbols = new List<ISymbol>();
        foreach (var spec in entrySpecs)
        {
            var resolved = ResolveEntrySpec(spec);
            foreach (var sym in resolved)
            {
                if (!rootSymbols.Any(existing => SymbolResolver.GetSymbolId(existing) == SymbolResolver.GetSymbolId(sym)))
                    rootSymbols.Add(sym);
            }
        }

        if (rootSymbols.Count == 0)
        {
            throw new InvalidOperationException(
                $"No matching entry symbol found for: {string.Join(", ", entrySpecs)}. Run 'search' first to inspect symbol names.");
        }

        // Queue of symbols (executable methods/properties AND local types/classes/structs/enums) to build definitions for
        var buildQueue = new Queue<WorkItem>();
        var enqueuedIds = new HashSet<string>();

        void EnqueueSymbol(ISymbol sym, SyntaxTree? partTree = null)
        {
            string id = SymbolResolver.GetSymbolId(sym, partTree);
            if (enqueuedIds.Add(id))
            {
                buildQueue.Enqueue(new WorkItem(sym, partTree, id));
            }
        }

        foreach (var rs in rootSymbols)
            EnqueueSymbol(rs);

        while (buildQueue.Count > 0)
        {
            var item = buildQueue.Dequeue();
            if (graph.Definitions.ContainsKey(item.SymbolId))
                continue;

            List<(ISymbol Sym, SyntaxTree? PartTree)> discovered;
            SymbolDefinition? def = item.Symbol switch
            {
                IMethodSymbol m => BuildMethodDefinition(m, item.SymbolId, out discovered),
                INamedTypeSymbol t => BuildFullTypeDefinition(t, item.PreferredPartTree, item.SymbolId, out discovered),
                _ => NullDefinition(out discovered)
            };

            if (def == null)
                continue;

            graph.Definitions[item.SymbolId] = def;

            foreach (var (nextSym, nextTree) in discovered)
            {
                EnqueueSymbol(nextSym, nextTree);
            }
        }

        // Build initial call-flow tree:
        // Expand execution call flows (`linkKind == "call"`) initially;
        // Type/class & data-member links (`linkKind == "type" | "member"`) stay available in `definitions`
        // so clicking ANY local type, class, interface, property, or field opens its full implementation window on demand!
        int nextNodeSeq = 1;
        var primaryNodeBySymbol = new Dictionary<string, string>();
        var nodesList = new List<TreeNode>();

        void ExpandTree(
            string symbolId,
            string? parentNodeId,
            CallSiteInfo? viaCallSite,
            int implIndex,
            int implCount,
            int depth,
            HashSet<string> ancestorSymbols)
        {
            if (!graph.Definitions.TryGetValue(symbolId, out var def))
                return;

            string nodeId = $"node_{nextNodeSeq++}";
            bool isCycle = ancestorSymbols.Contains(symbolId);
            bool alreadySeen = primaryNodeBySymbol.TryGetValue(symbolId, out string? firstNodeId);
            bool isDuplicate = alreadySeen || isCycle;

            if (!alreadySeen)
            {
                primaryNodeBySymbol[symbolId] = nodeId;
            }

            int? hlLine = null;
            if (viaCallSite?.TargetMemberLines != null &&
                viaCallSite.TargetMemberLines.TryGetValue(symbolId, out int targetMemberLine))
            {
                hlLine = targetMemberLine;
            }

            var node = new TreeNode
            {
                NodeId = nodeId,
                SymbolId = symbolId,
                ParentNodeId = parentNodeId,
                ViaCallSiteId = viaCallSite?.CallSiteId,
                LinkKind = viaCallSite?.LinkKind ?? "root",
                ViaLine = viaCallSite?.Line,
                ViaCalleeText = viaCallSite?.CalleeText,
                HighlightLine = hlLine,
                DispatchKind = viaCallSite?.DispatchKind ?? "root",
                DeclaredSymbol = viaCallSite?.DeclaredSymbol,
                ImplementationIndex = implIndex,
                ImplementationCount = implCount,
                Depth = depth,
                IsDuplicate = isDuplicate,
                IsCycle = isCycle,
                PrimaryNodeId = isDuplicate ? firstNodeId : null,
                InitiallyCollapsed = isDuplicate,
                EdgeNote = viaCallSite?.EdgeNote ?? string.Empty
            };

            nodesList.Add(node);

            if (parentNodeId != null)
            {
                var parentNode = nodesList.First(n => n.NodeId == parentNodeId);
                parentNode.ChildNodeIds.Add(nodeId);
            }
            else
            {
                graph.Metadata.RootNodeIds.Add(nodeId);
            }

            if (isDuplicate)
                return;

            // If root itself is a Class/Struct, don't eagerly explode every class in the codebase on initial load;
            // let the user click into methods/members/types inside the root class!
            if (def.Kind is "Class" or "Struct" or "Enum" or "Interface" or "Record" && depth > 0)
                return;

            var nextAncestors = new HashSet<string>(ancestorSymbols) { symbolId };
            foreach (var cs in def.CallSites)
            {
                if (cs.LinkKind != "call" && depth > 0)
                    continue;
                if (cs.LinkKind != "call" && def.Kind is not ("Class" or "Struct"))
                    continue;

                int totalImpls = cs.TargetSymbolIds.Count;
                for (int i = 0; i < totalImpls; i++)
                {
                    string targetSymId = cs.TargetSymbolIds[i];
                    if (graph.Definitions.ContainsKey(targetSymId))
                    {
                        ExpandTree(targetSymId, nodeId, cs, i + 1, totalImpls, depth + 1, nextAncestors);
                    }
                }
            }
        }

        foreach (var rs in rootSymbols)
        {
            string rootSymId = SymbolResolver.GetSymbolId(rs);
            ExpandTree(rootSymId, null, null, 1, 1, 0, new HashSet<string>());
        }

        graph.Nodes = nodesList;
        graph.Metadata.Title = !string.IsNullOrWhiteSpace(title)
            ? title!
            : BuildDefaultTitle(rootSymbols, graph.Definitions);
        graph.Metadata.Stats = new DrillStats
        {
            DefinitionCount = graph.Definitions.Count,
            NodeCount = graph.Nodes.Count,
            AnalyzedFileCount = _ctx.WorkspaceTrees.Count
        };

        return graph;
    }

    private static SymbolDefinition? NullDefinition(out List<(ISymbol, SyntaxTree?)> discovered)
    {
        discovered = new List<(ISymbol, SyntaxTree?)>();
        return null;
    }

    private List<ISymbol> ResolveEntrySpec(string spec)
    {
        string trimmed = spec.Trim();

        foreach (var type in _ctx.AllNamedTypes)
        {
            if (SymbolResolver.GetSymbolId(type) == trimmed)
                return [type];

            foreach (var m in type.GetMembers().OfType<IMethodSymbol>())
            {
                if (!m.IsImplicitlyDeclared && SymbolResolver.GetSymbolId(m) == trimmed)
                    return [m];
            }
        }

        int colonIdx = trimmed.LastIndexOf(':');
        if (colonIdx > 0 && int.TryParse(trimmed[(colonIdx + 1)..], out int targetLine))
        {
            string filePart = trimmed[..colonIdx].Replace('\\', '/');
            foreach (var tree in _ctx.WorkspaceTrees)
            {
                string normTreePath = tree.FilePath.Replace('\\', '/');
                if (normTreePath.EndsWith(filePart, StringComparison.OrdinalIgnoreCase))
                {
                    var model = _ctx.GetSemanticModel(tree);
                    if (model == null)
                        continue;

                    var text = tree.GetText();
                    if (targetLine >= 1 && targetLine <= text.Lines.Count)
                    {
                        var span = text.Lines[targetLine - 1].Span;
                        var node = tree.GetRoot().FindNode(span);
                        var memberDecl = node.AncestorsAndSelf().OfType<BaseMethodDeclarationSyntax>().FirstOrDefault();
                        if (memberDecl != null && model.GetDeclaredSymbol(memberDecl) is IMethodSymbol methodSym)
                            return [SymbolResolver.NormalizeMethod(methodSym)];

                        var typeDecl = node.AncestorsAndSelf().OfType<TypeDeclarationSyntax>().FirstOrDefault();
                        if (typeDecl != null && model.GetDeclaredSymbol(typeDecl) is INamedTypeSymbol typeSym)
                            return [typeSym];
                    }
                }
            }
        }

        string cleanName = trimmed;
        int parenIdx = cleanName.IndexOf('(');
        if (parenIdx > 0)
            cleanName = cleanName[..parenIdx].Trim();

        var exactMethods = new List<IMethodSymbol>();
        var partialMethods = new List<IMethodSymbol>();
        var exactTypes = new List<INamedTypeSymbol>();

        foreach (var type in _ctx.AllNamedTypes)
        {
            string fullType = type.ToDisplayString();
            if (type.Name.Equals(cleanName, StringComparison.OrdinalIgnoreCase) ||
                fullType.Equals(cleanName, StringComparison.OrdinalIgnoreCase) ||
                fullType.EndsWith("." + cleanName, StringComparison.OrdinalIgnoreCase))
            {
                exactTypes.Add(type);
            }

            foreach (var method in type.GetMembers().OfType<IMethodSymbol>())
            {
                if (method.IsImplicitlyDeclared)
                    continue;

                string shortPair = $"{type.Name}.{method.Name}";
                string fullPair = $"{fullType}.{method.Name}";

                if (shortPair.Equals(cleanName, StringComparison.OrdinalIgnoreCase) ||
                    fullPair.Equals(cleanName, StringComparison.OrdinalIgnoreCase) ||
                    fullPair.EndsWith("." + cleanName, StringComparison.OrdinalIgnoreCase))
                {
                    exactMethods.Add(SymbolResolver.NormalizeMethod(method));
                }
                else if (method.Name.Equals(cleanName, StringComparison.OrdinalIgnoreCase))
                {
                    partialMethods.Add(SymbolResolver.NormalizeMethod(method));
                }
            }
        }

        var chosenMethods = exactMethods.Count > 0 ? exactMethods : partialMethods;
        if (chosenMethods.Count > 0)
        {
            var concreteExpanded = new List<ISymbol>();
            foreach (var m in chosenMethods)
            {
                if (m.ContainingType?.TypeKind == TypeKind.Interface || m.IsAbstract)
                {
                    var resolved = _resolver.ResolveMethodPolymorphic(m, null, isBaseCall: false);
                    if (resolved != null && resolved.TargetSymbols.Count > 0)
                    {
                        concreteExpanded.AddRange(resolved.TargetSymbols);
                        continue;
                    }
                }
                concreteExpanded.Add(m);
            }
            return concreteExpanded;
        }

        if (exactTypes.Count > 0)
        {
            var expandedTypes = new List<ISymbol>();
            foreach (var t in exactTypes)
            {
                if (t.TypeKind == TypeKind.Interface)
                {
                    var impls = _resolver.FindConcreteTypesImplementingInterface(t.OriginalDefinition);
                    if (impls.Count > 0)
                    {
                        expandedTypes.AddRange(impls);
                        continue;
                    }
                }
                expandedTypes.Add(t);
            }
            return expandedTypes;
        }

        return [];
    }

    private SymbolDefinition? BuildFullTypeDefinition(
        INamedTypeSymbol rawType,
        SyntaxTree? preferredPartTree,
        string symbolId,
        out List<(ISymbol Sym, SyntaxTree? PartTree)> discovered)
    {
        discovered = new List<(ISymbol, SyntaxTree?)>();
        var typeSym = SymbolResolver.NormalizeType(rawType);

        var syntaxRefs = typeSym.DeclaringSyntaxReferences
            .Where(r => _ctx.WorkspaceTrees.Contains(r.SyntaxTree))
            .ToList();

        if (syntaxRefs.Count == 0)
            return null;

        SyntaxReference chosenRef = preferredPartTree != null
            ? (syntaxRefs.FirstOrDefault(r => r.SyntaxTree == preferredPartTree) ?? syntaxRefs[0])
            : syntaxRefs[0];

        var syntaxNode = chosenRef.GetSyntax();
        var tree = chosenRef.SyntaxTree;
        var model = _ctx.GetSemanticModel(tree);
        if (model == null)
            return null;

        TextSpan codeSpan = GetCleanTypeDeclarationSpan(syntaxNode);
        var sourceText = tree.GetText();
        var linePosSpan = sourceText.Lines.GetLinePositionSpan(codeSpan);
        int startLine = linePosSpan.Start.Line + 1;
        int endLine = linePosSpan.End.Line + 1;

        var rawLines = new List<string>();
        for (int lineIdx = startLine - 1; lineIdx <= endLine - 1; lineIdx++)
        {
            rawLines.Add(sourceText.Lines[lineIdx].ToString());
        }

        int dedentSpaces = ComputeCommonLeadingSpaces(rawLines);
        var cleanLines = rawLines.Select(l => DedentLine(l, dedentSpaces)).ToList();

        // Extract clickable links inside the type declaration (base types, field/property types, method bodies, etc.)
        var callSites = ExtractLinksInsideSyntax(
            syntaxNode,
            syntaxNode,
            model,
            sourceText,
            startLine,
            endLine,
            dedentSpaces,
            currentEnclosingTypeId: symbolId,
            allowNestedExecutableDescent: true,
            out var innerDiscovered);

        discovered.AddRange(innerDiscovered);

        // If this is a partial class with additional part files, also enqueue other part files and expose a header/first-line jump if needed
        if (syntaxRefs.Count > 1 && preferredPartTree == null)
        {
            foreach (var otherRef in syntaxRefs.Skip(1))
            {
                discovered.Add((typeSym, otherRef.SyntaxTree));
            }
        }

        string kindLabel = typeSym.TypeKind switch
        {
            TypeKind.Struct => "Struct",
            TypeKind.Enum => "Enum",
            TypeKind.Interface => "Interface",
            TypeKind.Delegate => "Delegate",
            _ => typeSym.IsRecord ? "Record" : "Class"
        };

        var implIfaces = typeSym.Interfaces.Select(i => i.Name).Distinct().ToList();
        string? baseDisplay = (typeSym.BaseType != null && typeSym.BaseType.SpecialType == SpecialType.None)
            ? typeSym.BaseType.Name
            : null;

        string partSuffix = (syntaxRefs.Count > 1 && chosenRef != syntaxRefs[0])
            ? $" ({Path.GetFileName(tree.FilePath)})"
            : "";

        return new SymbolDefinition
        {
            SymbolId = symbolId,
            Name = typeSym.Name + partSuffix,
            ContainingType = typeSym.ContainingNamespace?.ToDisplayString() ?? string.Empty,
            ShortType = string.Empty,
            ContainingTypeSymbolId = typeSym.ContainingType != null && _ctx.IsInWorkspace(typeSym.ContainingType)
                ? SymbolResolver.GetSymbolId(typeSym.ContainingType)
                : null,
            Signature = $"{kindLabel.ToLowerInvariant()} {typeSym.ToDisplayString()}",
            Kind = kindLabel,
            Modifiers = ExtractTypeModifiers(typeSym),
            ImplementedInterfaces = implIfaces,
            OverridesSymbol = baseDisplay,
            Language = "csharp",
            FilePath = _ctx.GetRelativePath(tree.FilePath),
            StartLine = startLine,
            EndLine = endLine,
            Code = string.Join("\n", cleanLines),
            Category = ClassifyTypeCategory(typeSym),
            CallSites = callSites
        };
    }

    private SymbolDefinition? BuildMethodDefinition(
        IMethodSymbol rawMethod,
        string symbolId,
        out List<(ISymbol Sym, SyntaxTree? PartTree)> discovered)
    {
        discovered = new List<(ISymbol, SyntaxTree?)>();
        IMethodSymbol method = SymbolResolver.NormalizeMethod(rawMethod);

        var syntaxRef = method.DeclaringSyntaxReferences
            .FirstOrDefault(r => _ctx.WorkspaceTrees.Contains(r.SyntaxTree));
        if (syntaxRef == null)
            return null;

        var syntaxNode = syntaxRef.GetSyntax();
        // For expression-bodied property getter (`public IServerConfig Config => AppServer.Config;`),
        // use the enclosing PropertyDeclarationSyntax so return type `IServerConfig` and signature are included!
        SyntaxNode spanSyntaxNode = syntaxNode;
        if (method.MethodKind is MethodKind.PropertyGet or MethodKind.PropertySet &&
            syntaxNode is ArrowExpressionClauseSyntax &&
            syntaxNode.Parent is PropertyDeclarationSyntax propSyntax)
        {
            spanSyntaxNode = propSyntax;
        }

        var tree = syntaxRef.SyntaxTree;
        var model = _ctx.GetSemanticModel(tree);
        if (model == null)
            return null;

        TextSpan codeSpan = GetCleanDeclarationSpan(spanSyntaxNode);
        var sourceText = tree.GetText();
        var linePosSpan = sourceText.Lines.GetLinePositionSpan(codeSpan);
        int startLine = linePosSpan.Start.Line + 1;
        int endLine = linePosSpan.End.Line + 1;

        var rawLines = new List<string>();
        for (int lineIdx = startLine - 1; lineIdx <= endLine - 1; lineIdx++)
        {
            rawLines.Add(sourceText.Lines[lineIdx].ToString());
        }

        int dedentSpaces = ComputeCommonLeadingSpaces(rawLines);
        var cleanLines = rawLines.Select(l => DedentLine(l, dedentSpaces)).ToList();

        string? containingTypeId = null;
        if (method.ContainingType != null && _ctx.IsInWorkspace(method.ContainingType))
        {
            containingTypeId = SymbolResolver.GetSymbolId(method.ContainingType, tree);
            discovered.Add((method.ContainingType.OriginalDefinition, tree));
            // Also ensure primary part of partial class is available
            discovered.Add((method.ContainingType.OriginalDefinition, null));
        }

        var callSites = ExtractLinksInsideSyntax(
            spanSyntaxNode,
            syntaxNode,
            model,
            sourceText,
            startLine,
            endLine,
            dedentSpaces,
            currentEnclosingTypeId: null, // Allow clicking fields/properties inside method to open its declaring class!
            allowNestedExecutableDescent: false,
            out var innerDiscovered);

        discovered.AddRange(innerDiscovered);

        var implInterfaces = FindImplementedInterfaceNames(method);
        string? overridesDisplay = method.OverriddenMethod != null
            ? SymbolResolver.FormatShortMember(method.OverriddenMethod.OriginalDefinition)
            : null;

        return new SymbolDefinition
        {
            SymbolId = symbolId,
            Name = FormatDisplayMethodName(method),
            ContainingType = method.ContainingType?.ToDisplayString() ?? string.Empty,
            ShortType = method.ContainingType?.Name ?? string.Empty,
            ContainingTypeSymbolId = containingTypeId,
            Signature = FormatMethodSignature(method),
            Kind = MapMethodKind(method),
            Modifiers = ExtractModifiers(method),
            ImplementedInterfaces = implInterfaces,
            OverridesSymbol = overridesDisplay,
            Language = "csharp",
            FilePath = _ctx.GetRelativePath(tree.FilePath),
            StartLine = startLine,
            EndLine = endLine,
            Code = string.Join("\n", cleanLines),
            Category = ClassifySymbolCategory(method),
            CallSites = callSites
        };
    }

    private sealed record RawLinkCandidate(
        int Priority, // 1 = call (highest), 2 = member, 3 = type
        TextSpan HighlightSpan,
        string ExpressionText,
        ResolvedTargets Targets,
        SyntaxTree? PreferredTargetTree = null);

    private List<CallSiteInfo> ExtractLinksInsideSyntax(
        SyntaxNode rootSpanSyntax,
        SyntaxNode executableBoundaryRoot,
        SemanticModel model,
        SourceText sourceText,
        int startLine,
        int endLine,
        int dedentSpaces,
        string? currentEnclosingTypeId,
        bool allowNestedExecutableDescent,
        out List<(ISymbol Sym, SyntaxTree? PartTree)> discovered)
    {
        discovered = new List<(ISymbol, SyntaxTree?)>();
        var candidates = new List<RawLinkCandidate>();

        foreach (var desc in rootSpanSyntax.DescendantNodes())
        {
            if (!allowNestedExecutableDescent && desc != executableBoundaryRoot && IsNestedExecutableBoundary(desc, executableBoundaryRoot))
                continue;

            // 1. Method / Delegate / Local function invocations (`call`)
            if (desc is InvocationExpressionSyntax invocation)
            {
                var resolved = _resolver.ResolveInvocation(invocation, model);
                if (resolved != null && resolved.TargetSymbols.Count > 0)
                {
                    var hlSpan = GetInvocationHighlightSpan(invocation);
                    candidates.Add(new RawLinkCandidate(1, hlSpan, CompactSingleLine(invocation.ToString()), resolved));
                }
                continue;
            }

            // 2. Object creation `new Foo(...)` (`call` if explicit constructor exists, else `type` to Foo's class/struct!)
            if (desc is ObjectCreationExpressionSyntax objCreation)
            {
                var ctorSym = model.GetSymbolInfo(objCreation).Symbol as IMethodSymbol;
                if (ctorSym != null && !ctorSym.IsImplicitlyDeclared && _ctx.IsInWorkspace(ctorSym))
                {
                    var resolved = _resolver.ResolveMethodPolymorphic(ctorSym, ctorSym.ContainingType, isBaseCall: true);
                    if (resolved != null && resolved.TargetSymbols.Count > 0)
                    {
                        candidates.Add(new RawLinkCandidate(1, GetTypeIdentifierSpan(objCreation.Type), CompactSingleLine(objCreation.ToString()), resolved));
                        continue;
                    }
                }

                var createdType = model.GetTypeInfo(objCreation).Type;
                var typeResolved = _resolver.ResolveTypeReference(createdType, currentEnclosingTypeId);
                if (typeResolved != null && typeResolved.TargetSymbols.Count > 0)
                {
                    candidates.Add(new RawLinkCandidate(3, GetTypeIdentifierSpan(objCreation.Type), CompactSingleLine(objCreation.ToString()), typeResolved));
                }
                continue;
            }

            if (desc is ImplicitObjectCreationExpressionSyntax implicitCreation)
            {
                var ctorSym = model.GetSymbolInfo(implicitCreation).Symbol as IMethodSymbol;
                if (ctorSym != null && !ctorSym.IsImplicitlyDeclared && _ctx.IsInWorkspace(ctorSym))
                {
                    var resolved = _resolver.ResolveMethodPolymorphic(ctorSym, ctorSym.ContainingType, isBaseCall: true);
                    if (resolved != null && resolved.TargetSymbols.Count > 0)
                    {
                        candidates.Add(new RawLinkCandidate(1, implicitCreation.NewKeyword.Span, CompactSingleLine(implicitCreation.ToString()), resolved));
                        continue;
                    }
                }

                var createdType = model.GetTypeInfo(implicitCreation).Type;
                var typeResolved = _resolver.ResolveTypeReference(createdType, currentEnclosingTypeId);
                if (typeResolved != null && typeResolved.TargetSymbols.Count > 0)
                {
                    candidates.Add(new RawLinkCandidate(3, implicitCreation.NewKeyword.Span, CompactSingleLine(implicitCreation.ToString()), typeResolved));
                }
                continue;
            }

            // 3. Constructor `: base(...)` or `: this(...)`
            if (desc is ConstructorInitializerSyntax ctorInit)
            {
                var initSym = model.GetSymbolInfo(ctorInit).Symbol as IMethodSymbol;
                if (initSym != null && !initSym.IsImplicitlyDeclared && _ctx.IsInWorkspace(initSym))
                {
                    var resolved = _resolver.ResolveMethodPolymorphic(initSym, initSym.ContainingType, isBaseCall: true);
                    if (resolved != null && resolved.TargetSymbols.Count > 0)
                    {
                        candidates.Add(new RawLinkCandidate(1, ctorInit.ThisOrBaseKeyword.Span, CompactSingleLine(ctorInit.ToString()), resolved));
                    }
                }
                continue;
            }

            // 4. Identifiers & Generic Names (Properties, Fields, Constants, Events, Local Types, Interfaces, `var`)
            if (desc is SimpleNameSyntax simpleName)
            {
                // Skip method name inside InvocationExpression (already handled above)
                if (simpleName.Parent is InvocationExpressionSyntax directInv && directInv.Expression == simpleName)
                    continue;
                if (simpleName.Parent is MemberAccessExpressionSyntax parentMa && parentMa.Name == simpleName &&
                    parentMa.Parent is InvocationExpressionSyntax maInv && maInv.Expression == parentMa)
                    continue;

                TextSpan tokenSpan = simpleName is GenericNameSyntax gName ? gName.Identifier.Span : simpleName.Identifier.Span;

                // Handle `var` keyword when inferred type is a workspace class/interface/struct!
                if (simpleName is IdentifierNameSyntax idSyntax && idSyntax.IsVar)
                {
                    var inferredType = model.GetTypeInfo(idSyntax).Type;
                    var varTypeResolved = _resolver.ResolveTypeReference(inferredType, currentEnclosingTypeId);
                    if (varTypeResolved != null && varTypeResolved.TargetSymbols.Count > 0)
                    {
                        candidates.Add(new RawLinkCandidate(3, tokenSpan, $"var ({varTypeResolved.DeclaredSymbolDisplay})", varTypeResolved));
                    }
                    continue;
                }

                var symInfo = model.GetSymbolInfo(simpleName);
                var sym = symInfo.Symbol ?? symInfo.CandidateSymbols.FirstOrDefault();
                if (sym == null)
                    continue;

                // 4a. Property access (both custom body `call` AND auto-property / interface property `member`!)
                if (sym is IPropertySymbol propSym)
                {
                    SyntaxNode exprContext = (simpleName.Parent is MemberAccessExpressionSyntax pma && pma.Name == simpleName)
                        ? pma
                        : simpleName;

                    ITypeSymbol? recvType = exprContext is MemberAccessExpressionSyntax rma
                        ? model.GetTypeInfo(rma.Expression).Type
                        : null;
                    bool isBase = exprContext is MemberAccessExpressionSyntax bma && bma.Expression is BaseExpressionSyntax;
                    bool isWrite = IsAssignmentLeftTarget(exprContext);
                    IMethodSymbol? accessor = isWrite ? propSym.SetMethod : (propSym.GetMethod ?? propSym.SetMethod);

                    // Avoid linking a property's own declaration header to itself
                    if (IsDeclarationIdentifierOfSelf(simpleName, rootSpanSyntax))
                        continue;

                    if (accessor != null && _ctx.IsInWorkspace(propSym) && HasExplicitAccessorBody(accessor))
                    {
                        string linkKind = currentEnclosingTypeId == null ? "call" : "member";
                        var resolved = _resolver.ResolveMethodPolymorphic(accessor, recvType, isBase, linkKind);
                        if (resolved != null && resolved.TargetSymbols.Count > 0)
                        {
                            candidates.Add(new RawLinkCandidate(linkKind == "call" ? 1 : 2, tokenSpan, CompactSingleLine(exprContext.ToString()), resolved));
                            continue;
                        }
                    }

                    // Auto-property or interface property -> link to its value's concrete class AND declaring concrete class!
                    var memberResolved = _resolver.ResolveDataMemberReference(propSym, recvType, currentEnclosingTypeId);
                    if (memberResolved != null && memberResolved.TargetSymbols.Count > 0)
                    {
                        candidates.Add(new RawLinkCandidate(2, tokenSpan, CompactSingleLine(exprContext.ToString()), memberResolved));
                    }
                    continue;
                }

                // 4b. Field / Constant / Enum value / Event access (`member`)
                if (sym is IFieldSymbol or IEventSymbol)
                {
                    SyntaxNode exprContext = (simpleName.Parent is MemberAccessExpressionSyntax fma && fma.Name == simpleName)
                        ? fma
                        : simpleName;
                    ITypeSymbol? recvType = exprContext is MemberAccessExpressionSyntax rma
                        ? model.GetTypeInfo(rma.Expression).Type
                        : null;

                    var memberResolved = _resolver.ResolveDataMemberReference(sym, recvType, currentEnclosingTypeId);
                    if (memberResolved != null && memberResolved.TargetSymbols.Count > 0)
                    {
                        candidates.Add(new RawLinkCandidate(2, tokenSpan, CompactSingleLine(exprContext.ToString()), memberResolved));
                    }
                    continue;
                }

                // 4c. NamedType or TypeParameter reference (`IServerConfig`, `ClientSession`, `MainServer`, `ErrorCode`, etc.)
                if (sym is ITypeSymbol typeSym)
                {
                    var typeResolved = _resolver.ResolveTypeReference(typeSym, currentEnclosingTypeId);
                    if (typeResolved != null && typeResolved.TargetSymbols.Count > 0)
                    {
                        candidates.Add(new RawLinkCandidate(3, tokenSpan, simpleName.Identifier.ValueText, typeResolved));
                    }
                    continue;
                }

                // 4d. Method group reference (e.g. `Room.NetSendFunc = this.SendData;`)
                if (sym is IMethodSymbol methodGroupSym && _ctx.IsInWorkspace(methodGroupSym) && !methodGroupSym.IsImplicitlyDeclared)
                {
                    var resolved = _resolver.ResolveMethodPolymorphic(methodGroupSym, null, isBaseCall: false, linkKind: "member");
                    if (resolved != null && resolved.TargetSymbols.Count > 0)
                    {
                        candidates.Add(new RawLinkCandidate(2, tokenSpan, simpleName.Identifier.ValueText, resolved));
                    }
                }
            }
        }

        // Also scan property/field declaration types when inside a TypeDeclarationSyntax (e.g. `public IServerConfig Config { get; private set; }`)
        // Note: SimpleNameSyntax above ALREADY visits `IServerConfig` in `public IServerConfig Config`!

        // Deduplicate overlapping spans (keep highest priority: 1=call > 2=member > 3=type, then earliest start)
        var accepted = new List<RawLinkCandidate>();
        foreach (var cand in candidates.OrderBy(c => c.Priority).ThenBy(c => c.HighlightSpan.Start).ThenByDescending(c => c.HighlightSpan.Length))
        {
            if (cand.HighlightSpan.Length == 0)
                continue;
            bool overlaps = accepted.Any(existing => existing.HighlightSpan.IntersectsWith(cand.HighlightSpan));
            if (!overlaps)
                accepted.Add(cand);
        }

        var orderedHits = accepted.OrderBy(a => a.HighlightSpan.Start).ToList();
        var callSites = new List<CallSiteInfo>();
        var discoveredKeys = new HashSet<string>();
        int csSeq = 1;

        foreach (var hit in orderedHits)
        {
            var spanPos = sourceText.Lines.GetLinePositionSpan(hit.HighlightSpan);
            int absLine = spanPos.Start.Line + 1;
            if (absLine < startLine || absLine > endLine)
                continue;

            string rawOrigLine = sourceText.Lines[absLine - 1].ToString();
            int origStartCol0 = spanPos.Start.Character;
            int origEndCol0 = spanPos.Start.Line == spanPos.End.Line
                ? spanPos.End.Character
                : rawOrigLine.Length;

            int expandedStartCol0 = VisualColumnAfterTabExpansion(rawOrigLine, origStartCol0);
            int expandedEndCol0 = VisualColumnAfterTabExpansion(rawOrigLine, origEndCol0);

            int relCol1 = Math.Max(1, expandedStartCol0 - dedentSpaces + 1);
            int relEndCol1 = Math.Max(relCol1 + 1, expandedEndCol0 - dedentSpaces + 1);

            string calleeText = sourceText.ToString(hit.HighlightSpan).Trim();
            var targetIds = new List<string>();

            foreach (var targetSym in hit.Targets.TargetSymbols)
            {
                // Check if targetMemberLines specifies a specific partial file tree
                SyntaxTree? partTree = null;
                if (targetSym is INamedTypeSymbol nt && hit.Targets.TargetMemberLines != null)
                {
                    foreach (var sr in nt.OriginalDefinition.DeclaringSyntaxReferences)
                    {
                        string candidatePartId = SymbolResolver.GetSymbolId(nt, sr.SyntaxTree);
                        if (hit.Targets.TargetMemberLines.ContainsKey(candidatePartId))
                        {
                            partTree = sr.SyntaxTree;
                            break;
                        }
                    }
                }

                string tid = SymbolResolver.GetSymbolId(targetSym, partTree);
                if (!targetIds.Contains(tid))
                    targetIds.Add(tid);

                if (discoveredKeys.Add(tid))
                    discovered.Add((targetSym, partTree));
            }

            if (targetIds.Count == 0)
                continue;

            callSites.Add(new CallSiteInfo
            {
                CallSiteId = $"cs_{csSeq++}",
                LinkKind = hit.Targets.LinkKind,
                Line = absLine,
                RelativeLine = absLine - startLine,
                Column = relCol1,
                EndColumn = relEndCol1,
                CalleeText = calleeText,
                ExpressionText = hit.ExpressionText,
                DeclaredSymbol = hit.Targets.DeclaredSymbolDisplay,
                DispatchKind = hit.Targets.DispatchKind,
                TargetSymbolIds = targetIds,
                TargetMemberLines = hit.Targets.TargetMemberLines
            });
        }

        return callSites;
    }

    private static bool IsDeclarationIdentifierOfSelf(SimpleNameSyntax nameSyntax, SyntaxNode rootSpanSyntax)
    {
        if (rootSpanSyntax is PropertyDeclarationSyntax pd && pd.Identifier == nameSyntax.Identifier)
            return true;
        return false;
    }

    private static TextSpan GetTypeIdentifierSpan(TypeSyntax typeSyntax)
    {
        return typeSyntax switch
        {
            GenericNameSyntax gn => gn.Identifier.Span,
            QualifiedNameSyntax qn => GetTypeIdentifierSpan(qn.Right),
            NullableTypeSyntax nt => GetTypeIdentifierSpan(nt.ElementType),
            _ => typeSyntax.Span
        };
    }

    private static bool IsNestedExecutableBoundary(SyntaxNode node, SyntaxNode rootMethodSyntax)
    {
        SyntaxNode? cur = node.Parent;
        while (cur != null && cur != rootMethodSyntax)
        {
            if (cur is LocalFunctionStatementSyntax or AnonymousFunctionExpressionSyntax)
                return true;
            cur = cur.Parent;
        }
        return false;
    }

    private static TextSpan GetCleanTypeDeclarationSpan(SyntaxNode syntaxNode)
    {
        if (syntaxNode is BaseTypeDeclarationSyntax btd && btd.AttributeLists.Count > 0)
        {
            var nextTok = btd.AttributeLists.Last().GetLastToken().GetNextToken();
            int start = nextTok.RawKind != 0 ? nextTok.SpanStart : btd.SpanStart;
            return TextSpan.FromBounds(start, btd.Span.End);
        }
        if (syntaxNode is DelegateDeclarationSyntax del && del.AttributeLists.Count > 0)
        {
            var nextTok = del.AttributeLists.Last().GetLastToken().GetNextToken();
            int start = nextTok.RawKind != 0 ? nextTok.SpanStart : del.SpanStart;
            return TextSpan.FromBounds(start, del.Span.End);
        }
        return syntaxNode.Span;
    }

    private static TextSpan GetCleanDeclarationSpan(SyntaxNode syntaxNode)
    {
        if (syntaxNode is MethodDeclarationSyntax md && md.AttributeLists.Count > 0)
        {
            int start = md.Modifiers.Count > 0
                ? md.Modifiers.First().SpanStart
                : md.ReturnType.SpanStart;
            return TextSpan.FromBounds(start, md.Span.End);
        }
        if (syntaxNode is ConstructorDeclarationSyntax cd && cd.AttributeLists.Count > 0)
        {
            int start = cd.Modifiers.Count > 0
                ? cd.Modifiers.First().SpanStart
                : cd.Identifier.SpanStart;
            return TextSpan.FromBounds(start, cd.Span.End);
        }
        if (syntaxNode is PropertyDeclarationSyntax pd && pd.AttributeLists.Count > 0)
        {
            int start = pd.Modifiers.Count > 0
                ? pd.Modifiers.First().SpanStart
                : pd.Type.SpanStart;
            return TextSpan.FromBounds(start, pd.Span.End);
        }
        return syntaxNode.Span;
    }

    private static TextSpan GetInvocationHighlightSpan(InvocationExpressionSyntax invocation)
    {
        return invocation.Expression switch
        {
            MemberAccessExpressionSyntax ma => ma.Name.Span,
            MemberBindingExpressionSyntax mb => mb.Name.Span,
            GenericNameSyntax gn => gn.Identifier.Span,
            _ => invocation.Expression.Span
        };
    }

    private static bool IsAssignmentLeftTarget(SyntaxNode expr)
    {
        if (expr.Parent is AssignmentExpressionSyntax assign && assign.Left == expr)
            return true;
        if (expr.Parent is PrefixUnaryExpressionSyntax pre &&
            pre.Kind() is SyntaxKind.PreIncrementExpression or SyntaxKind.PreDecrementExpression)
            return true;
        if (expr.Parent is PostfixUnaryExpressionSyntax post &&
            post.Kind() is SyntaxKind.PostIncrementExpression or SyntaxKind.PostDecrementExpression)
            return true;
        return false;
    }

    private static bool HasExplicitAccessorBody(IMethodSymbol accessor)
    {
        if (accessor.IsImplicitlyDeclared)
            return false;

        foreach (var sr in accessor.DeclaringSyntaxReferences)
        {
            var node = sr.GetSyntax();
            if (node is AccessorDeclarationSyntax accSyntax)
            {
                if (accSyntax.Body != null || accSyntax.ExpressionBody != null)
                    return true;
            }
            else if (node is ArrowExpressionClauseSyntax)
            {
                return true;
            }
        }
        return false;
    }

    private static int ComputeCommonLeadingSpaces(List<string> rawLines)
    {
        int minIndent = int.MaxValue;
        foreach (var line in rawLines)
        {
            string expanded = line.Replace("\t", "    ");
            if (string.IsNullOrWhiteSpace(expanded))
                continue;

            int spaces = 0;
            while (spaces < expanded.Length && expanded[spaces] == ' ')
                spaces++;

            if (spaces < minIndent)
                minIndent = spaces;
        }
        return minIndent == int.MaxValue ? 0 : minIndent;
    }

    private static string DedentLine(string rawLine, int dedentSpaces)
    {
        string expanded = rawLine.Replace("\t", "    ");
        if (string.IsNullOrWhiteSpace(expanded))
            return string.Empty;
        return expanded.Length >= dedentSpaces ? expanded[dedentSpaces..] : expanded.TrimStart();
    }

    private static int VisualColumnAfterTabExpansion(string rawLine, int charIndex)
    {
        int col = 0;
        int bound = Math.Min(charIndex, rawLine.Length);
        for (int i = 0; i < bound; i++)
        {
            col += rawLine[i] == '\t' ? 4 : 1;
        }
        return col;
    }

    private static string CompactSingleLine(string text)
    {
        var collapsed = string.Join(" ", text.Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries).Select(s => s.Trim()));
        return collapsed.Length > 120 ? collapsed[..117] + "..." : collapsed;
    }

    private static List<string> FindImplementedInterfaceNames(IMethodSymbol method)
    {
        var list = new List<string>();
        var containing = method.ContainingType;
        if (containing == null || containing.TypeKind == TypeKind.Interface)
            return list;

        foreach (var iface in containing.AllInterfaces)
        {
            foreach (var ifaceMember in iface.GetMembers().OfType<IMethodSymbol>())
            {
                var impl = containing.FindImplementationForInterfaceMember(ifaceMember);
                if (impl != null && SymbolEqualityComparer.Default.Equals(impl.OriginalDefinition, method.OriginalDefinition))
                {
                    string label = $"{iface.Name}.{ifaceMember.Name}";
                    if (!list.Contains(label))
                        list.Add(label);
                }
            }
        }
        return list;
    }

    private static List<string> ExtractTypeModifiers(INamedTypeSymbol type)
    {
        var mods = new List<string>();
        if (type.DeclaredAccessibility == Accessibility.Public) mods.Add("public");
        else if (type.DeclaredAccessibility == Accessibility.Internal) mods.Add("internal");
        else if (type.DeclaredAccessibility == Accessibility.Private) mods.Add("private");
        if (type.IsStatic) mods.Add("static");
        else if (type.IsAbstract && type.TypeKind == TypeKind.Class) mods.Add("abstract");
        else if (type.IsSealed && type.TypeKind == TypeKind.Class) mods.Add("sealed");
        return mods;
    }

    private static List<string> ExtractModifiers(IMethodSymbol method)
    {
        var mods = new List<string>();
        if (method.DeclaredAccessibility == Accessibility.Public) mods.Add("public");
        else if (method.DeclaredAccessibility == Accessibility.Protected) mods.Add("protected");
        else if (method.DeclaredAccessibility == Accessibility.Internal) mods.Add("internal");
        else if (method.DeclaredAccessibility == Accessibility.Private) mods.Add("private");

        if (method.IsStatic) mods.Add("static");
        if (method.IsAbstract) mods.Add("abstract");
        if (method.IsVirtual) mods.Add("virtual");
        if (method.IsOverride) mods.Add("override");
        if (method.IsAsync) mods.Add("async");
        return mods;
    }

    private static string ClassifyTypeCategory(INamedTypeSymbol type)
    {
        string name = type.Name;
        string ns = type.ContainingNamespace?.ToDisplayString() ?? string.Empty;
        if (name.Contains("Log", StringComparison.OrdinalIgnoreCase) || ns.Contains("Logging", StringComparison.OrdinalIgnoreCase))
            return "logger";
        if (name.EndsWith("Handler", StringComparison.OrdinalIgnoreCase))
            return "handler";
        return "type";
    }

    private static string ClassifySymbolCategory(IMethodSymbol method)
    {
        string typeName = method.ContainingType?.Name ?? string.Empty;
        string ns = method.ContainingNamespace?.ToDisplayString() ?? string.Empty;

        if (typeName.Contains("Log", StringComparison.OrdinalIgnoreCase) ||
            ns.Contains("Logging", StringComparison.OrdinalIgnoreCase))
        {
            return "logger";
        }

        if (typeName.EndsWith("Handler", StringComparison.OrdinalIgnoreCase))
            return "handler";

        if (typeName.EndsWith("Helper", StringComparison.OrdinalIgnoreCase) ||
            typeName.EndsWith("Util", StringComparison.OrdinalIgnoreCase) ||
            typeName.EndsWith("Extensions", StringComparison.OrdinalIgnoreCase))
        {
            return "utility";
        }

        return "core";
    }

    private static string FormatDisplayMethodName(IMethodSymbol method)
    {
        return method.MethodKind switch
        {
            MethodKind.Constructor => $"{method.ContainingType?.Name}()",
            MethodKind.PropertyGet => $"{method.AssociatedSymbol?.Name}.get",
            MethodKind.PropertySet => $"{method.AssociatedSymbol?.Name}.set",
            MethodKind.AnonymousFunction => $"lambda@{method.Locations.FirstOrDefault()?.GetLineSpan().StartLinePosition.Line + 1}",
            _ => method.Name
        };
    }

    private static string MapMethodKind(IMethodSymbol method)
    {
        return method.MethodKind switch
        {
            MethodKind.Constructor => "Constructor",
            MethodKind.PropertyGet => "PropertyGet",
            MethodKind.PropertySet => "PropertySet",
            MethodKind.LocalFunction => "LocalFunction",
            MethodKind.AnonymousFunction => "Lambda",
            _ => "Method"
        };
    }

    private static string FormatMethodSignature(IMethodSymbol method)
    {
        var fmt = new SymbolDisplayFormat(
            genericsOptions: SymbolDisplayGenericsOptions.IncludeTypeParameters,
            memberOptions: SymbolDisplayMemberOptions.IncludeParameters | SymbolDisplayMemberOptions.IncludeType | SymbolDisplayMemberOptions.IncludeModifiers | SymbolDisplayMemberOptions.IncludeAccessibility,
            parameterOptions: SymbolDisplayParameterOptions.IncludeType | SymbolDisplayParameterOptions.IncludeName,
            miscellaneousOptions: SymbolDisplayMiscellaneousOptions.UseSpecialTypes | SymbolDisplayMiscellaneousOptions.IncludeNullableReferenceTypeModifier);
        return method.ToDisplayString(fmt);
    }

    private Location? GetWorkspaceLocation(ISymbol symbol)
    {
        return symbol.Locations.FirstOrDefault(l => l.IsInSource && l.SourceTree != null && _ctx.WorkspaceTrees.Contains(l.SourceTree));
    }

    private static bool MatchesQuery(string shortName, string fullName, string query)
    {
        if (string.IsNullOrWhiteSpace(query) || query == "*")
            return true;

        var tokens = query.Split([' ', '.'], StringSplitOptions.RemoveEmptyEntries);
        if (tokens.Length == 0)
            return true;

        return tokens.All(tok =>
            shortName.Contains(tok, StringComparison.OrdinalIgnoreCase) ||
            fullName.Contains(tok, StringComparison.OrdinalIgnoreCase));
    }

    private static int ScoreMatch(SearchMatchItem item, string query)
    {
        if (item.Name.Equals(query, StringComparison.OrdinalIgnoreCase)) return 0;
        if (item.FullName.EndsWith("." + query, StringComparison.OrdinalIgnoreCase)) return 1;
        if (item.Name.StartsWith(query, StringComparison.OrdinalIgnoreCase)) return 2;
        return 3;
    }

    private static string BuildDefaultTitle(List<ISymbol> roots, Dictionary<string, SymbolDefinition> defs)
    {
        var names = roots.Select(r =>
        {
            string id = SymbolResolver.GetSymbolId(r);
            if (defs.TryGetValue(id, out var d))
                return string.IsNullOrEmpty(d.ShortType) ? d.Name : $"{d.ShortType}.{d.Name}";
            return r.Name;
        });
        return $"{string.Join(", ", names)} 호출 흐름";
    }
}
