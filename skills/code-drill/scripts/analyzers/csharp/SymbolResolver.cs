using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace CodeDrill.CSharpAnalyzer;

public sealed class ResolvedTargets
{
    public required string LinkKind { get; init; } // "call" | "member" | "type"
    public required string DispatchKind { get; init; }
    public required string DeclaredSymbolDisplay { get; init; }
    public List<ISymbol> TargetSymbols { get; init; } = new();
    public Dictionary<string, int>? TargetMemberLines { get; init; }
}

/// <summary>
/// Represents a specific file-part of a NamedType (handles partial classes cleanly with exact line numbers).
/// </summary>
public sealed class TypePartTarget
{
    public required INamedTypeSymbol TypeSymbol { get; init; }
    public required SyntaxReference SyntaxRef { get; init; }
    public required string SymbolId { get; init; }
}

public sealed class SymbolResolver
{
    private readonly WorkspaceContext _ctx;
    private readonly Dictionary<string, HashSet<IMethodSymbol>> _delegateDirectTargets = new();
    private readonly Dictionary<string, HashSet<string>> _delegateFlowLinks = new();
    private readonly Dictionary<string, ISymbol> _carrierSymbolsByKey = new();

    public SymbolResolver(WorkspaceContext ctx)
    {
        _ctx = ctx;
        BuildDelegateFlowIndex();
    }

    public static IMethodSymbol NormalizeMethod(IMethodSymbol method)
    {
        if (method.ReducedFrom != null)
            return method.ReducedFrom.OriginalDefinition;
        return method.OriginalDefinition;
    }

    public static INamedTypeSymbol NormalizeType(INamedTypeSymbol type)
    {
        return type.OriginalDefinition;
    }

    public static string GetSymbolId(ISymbol symbol, SyntaxTree? preferredPartTree = null)
    {
        if (symbol is INamedTypeSymbol nt)
        {
            var normType = NormalizeType(nt);
            string baseId = normType.GetDocumentationCommentId()
                ?? $"T:{normType.ToDisplayString(SymbolDisplayFormat.CSharpErrorMessageFormat)}";

            var declRefs = normType.DeclaringSyntaxReferences;
            if (declRefs.Length > 1 && preferredPartTree != null)
            {
                var primaryTree = declRefs[0].SyntaxTree;
                if (preferredPartTree != primaryTree)
                {
                    return $"{baseId}#part:{Path.GetFileName(preferredPartTree.FilePath)}";
                }
            }
            return baseId;
        }

        ISymbol norm = symbol is IMethodSymbol m ? NormalizeMethod(m) : symbol.OriginalDefinition;
        string? docId = norm.GetDocumentationCommentId();
        var loc = norm.Locations.FirstOrDefault(l => l.IsInSource);
        if (!string.IsNullOrEmpty(docId))
        {
            return docId!;
        }

        string locKey = loc != null ? $"@{Path.GetFileName(loc.SourceTree?.FilePath)}:{loc.SourceSpan.Start}" : "";
        return $"{norm.Kind}:{norm.ToDisplayString(SymbolDisplayFormat.CSharpErrorMessageFormat)}{locKey}";
    }

    public string? GetCarrierKey(ISymbol? symbol)
    {
        if (symbol == null)
            return null;
        ISymbol orig = symbol.OriginalDefinition;
        var loc = orig.Locations.FirstOrDefault(l => l.IsInSource);
        if (loc == null)
            return null;
        return $"{orig.Kind}|{loc.SourceTree?.FilePath}:{loc.SourceSpan.Start}|{orig.Name}";
    }

    private void BuildDelegateFlowIndex()
    {
        foreach (var tree in _ctx.WorkspaceTrees)
        {
            var model = _ctx.GetSemanticModel(tree);
            if (model == null)
                continue;

            var root = tree.GetRoot();

            foreach (var assign in root.DescendantNodes().OfType<AssignmentExpressionSyntax>())
            {
                ISymbol? lhsCarrier = ExtractCarrierSymbol(assign.Left, model);
                if (lhsCarrier != null)
                {
                    RegisterRhsBinding(lhsCarrier, assign.Right, model);
                }
            }

            foreach (var declarator in root.DescendantNodes().OfType<VariableDeclaratorSyntax>())
            {
                if (declarator.Initializer != null)
                {
                    var lhsSym = model.GetDeclaredSymbol(declarator);
                    if (lhsSym != null)
                        RegisterRhsBinding(lhsSym, declarator.Initializer.Value, model);
                }
            }

            foreach (var propDecl in root.DescendantNodes().OfType<PropertyDeclarationSyntax>())
            {
                if (propDecl.Initializer != null)
                {
                    var lhsSym = model.GetDeclaredSymbol(propDecl);
                    if (lhsSym != null)
                        RegisterRhsBinding(lhsSym, propDecl.Initializer.Value, model);
                }
            }

            foreach (var argList in root.DescendantNodes().OfType<ArgumentListSyntax>())
            {
                SyntaxNode? parent = argList.Parent;
                if (parent == null)
                    continue;

                var symInfo = model.GetSymbolInfo(parent);
                var invokedMethod = symInfo.Symbol as IMethodSymbol
                    ?? symInfo.CandidateSymbols.OfType<IMethodSymbol>().FirstOrDefault();

                ISymbol? collectionReceiverCarrier = null;
                if (parent is InvocationExpressionSyntax inv &&
                    inv.Expression is MemberAccessExpressionSyntax ma &&
                    (ma.Name.Identifier.ValueText is "Add" or "TryAdd"))
                {
                    collectionReceiverCarrier = ExtractCarrierSymbol(ma.Expression, model);
                }

                if (parent is InvocationExpressionSyntax tryGetInv &&
                    tryGetInv.Expression is MemberAccessExpressionSyntax tryGetMa &&
                    tryGetMa.Name.Identifier.ValueText == "TryGetValue" &&
                    argList.Arguments.Count >= 2)
                {
                    var dictCarrier = ExtractCarrierSymbol(tryGetMa.Expression, model);
                    var outArg = argList.Arguments[1].Expression;
                    ISymbol? outSym = null;
                    if (outArg is DeclarationExpressionSyntax declExpr &&
                        declExpr.Designation is SingleVariableDesignationSyntax singleVar)
                    {
                        outSym = model.GetDeclaredSymbol(singleVar);
                    }
                    else
                    {
                        outSym = ExtractCarrierSymbol(outArg, model);
                    }

                    if (dictCarrier != null && outSym != null)
                    {
                        AddCarrierLink(dictCarrier, outSym);
                    }
                }

                for (int i = 0; i < argList.Arguments.Count; i++)
                {
                    var argExpr = argList.Arguments[i].Expression;

                    if (invokedMethod != null && _ctx.IsInWorkspace(invokedMethod))
                    {
                        var normInvoked = NormalizeMethod(invokedMethod);
                        if (i < normInvoked.Parameters.Length)
                        {
                            var paramSym = normInvoked.Parameters[i];
                            if (IsDelegateLikeType(paramSym.Type))
                            {
                                RegisterRhsBinding(paramSym, argExpr, model);
                            }
                        }
                    }

                    if (collectionReceiverCarrier != null && i >= 1)
                    {
                        RegisterRhsBinding(collectionReceiverCarrier, argExpr, model);
                    }
                }
            }
        }

        for (int hop = 0; hop < 5; hop++)
        {
            bool changed = false;
            foreach (var (srcKey, dstKeys) in _delegateFlowLinks)
            {
                if (!_delegateDirectTargets.TryGetValue(srcKey, out var srcMethods) || srcMethods.Count == 0)
                    continue;

                foreach (var dstKey in dstKeys)
                {
                    if (!_delegateDirectTargets.TryGetValue(dstKey, out var dstSet))
                    {
                        dstSet = new HashSet<IMethodSymbol>(SymbolEqualityComparer.Default);
                        _delegateDirectTargets[dstKey] = dstSet;
                    }

                    foreach (var m in srcMethods)
                    {
                        if (dstSet.Add(m))
                            changed = true;
                    }
                }
            }
            if (!changed)
                break;
        }
    }

    private static bool IsDelegateLikeType(ITypeSymbol? type)
    {
        if (type == null)
            return false;
        if (type.TypeKind == TypeKind.Delegate)
            return true;
        if (type is INamedTypeSymbol named && named.Name == "Nullable" && named.TypeArguments.Length == 1)
            return IsDelegateLikeType(named.TypeArguments[0]);
        return false;
    }

    private ISymbol? ExtractCarrierSymbol(ExpressionSyntax expr, SemanticModel model)
    {
        expr = UnwrapParens(expr);
        if (expr is ElementAccessExpressionSyntax elemAccess)
        {
            return ExtractCarrierSymbol(elemAccess.Expression, model);
        }

        var info = model.GetSymbolInfo(expr);
        var sym = info.Symbol ?? info.CandidateSymbols.FirstOrDefault();
        if (sym is IFieldSymbol or IPropertySymbol or IEventSymbol or IParameterSymbol or ILocalSymbol)
            return sym;
        return null;
    }

    private void RegisterRhsBinding(ISymbol lhsCarrier, ExpressionSyntax rhsExpr, SemanticModel model)
    {
        rhsExpr = UnwrapParens(rhsExpr);

        if (rhsExpr is AnonymousFunctionExpressionSyntax anonFn)
        {
            if (model.GetSymbolInfo(anonFn).Symbol is IMethodSymbol lambdaSym && _ctx.IsInWorkspace(lambdaSym))
            {
                AddDirectDelegateTarget(lhsCarrier, lambdaSym);
            }
            return;
        }

        if (rhsExpr is ObjectCreationExpressionSyntax objCreate &&
            objCreate.ArgumentList?.Arguments.Count == 1)
        {
            var typeInfo = model.GetTypeInfo(objCreate);
            if (IsDelegateLikeType(typeInfo.Type))
            {
                RegisterRhsBinding(lhsCarrier, objCreate.ArgumentList.Arguments[0].Expression, model);
                return;
            }
        }

        var rhsSymInfo = model.GetSymbolInfo(rhsExpr);
        var rhsSym = rhsSymInfo.Symbol ?? rhsSymInfo.CandidateSymbols.FirstOrDefault();
        if (rhsSym is IMethodSymbol methodTarget)
        {
            var norm = NormalizeMethod(methodTarget);
            if (_ctx.IsInWorkspace(norm))
                AddDirectDelegateTarget(lhsCarrier, norm);
        }
        else if (rhsSym is IFieldSymbol or IPropertySymbol or IEventSymbol or IParameterSymbol or ILocalSymbol)
        {
            AddCarrierLink(rhsSym, lhsCarrier);
        }
    }

    private void AddDirectDelegateTarget(ISymbol carrier, IMethodSymbol targetMethod)
    {
        string? key = GetCarrierKey(carrier);
        if (key == null)
            return;
        _carrierSymbolsByKey[key] = carrier;
        if (!_delegateDirectTargets.TryGetValue(key, out var set))
        {
            set = new HashSet<IMethodSymbol>(SymbolEqualityComparer.Default);
            _delegateDirectTargets[key] = set;
        }
        set.Add(targetMethod);
    }

    private void AddCarrierLink(ISymbol fromCarrier, ISymbol toCarrier)
    {
        string? fromKey = GetCarrierKey(fromCarrier);
        string? toKey = GetCarrierKey(toCarrier);
        if (fromKey == null || toKey == null || fromKey == toKey)
            return;
        _carrierSymbolsByKey[fromKey] = fromCarrier;
        _carrierSymbolsByKey[toKey] = toCarrier;
        if (!_delegateFlowLinks.TryGetValue(fromKey, out var set))
        {
            set = new HashSet<string>();
            _delegateFlowLinks[fromKey] = set;
        }
        set.Add(toKey);
    }

    private static ExpressionSyntax UnwrapParens(ExpressionSyntax expr)
    {
        while (expr is ParenthesizedExpressionSyntax p)
            expr = p.Expression;
        return expr;
    }

    public ResolvedTargets? ResolveInvocation(InvocationExpressionSyntax invocation, SemanticModel model)
    {
        var symInfo = model.GetSymbolInfo(invocation);
        var method = symInfo.Symbol as IMethodSymbol
            ?? symInfo.CandidateSymbols.OfType<IMethodSymbol>().FirstOrDefault();

        if (method == null)
            return null;

        if (method.MethodKind == MethodKind.DelegateInvoke)
        {
            ExpressionSyntax carrierExpr = invocation.Expression;
            if (carrierExpr is MemberAccessExpressionSyntax ma && ma.Name.Identifier.ValueText == "Invoke")
            {
                carrierExpr = ma.Expression;
            }

            var carrierSym = ExtractCarrierSymbol(carrierExpr, model);
            string? carrierKey = GetCarrierKey(carrierSym);
            if (carrierKey != null && _delegateDirectTargets.TryGetValue(carrierKey, out var delTargets) && delTargets.Count > 0)
            {
                var ordered = delTargets
                    .Where(m => _ctx.IsInWorkspace(m))
                    .OrderBy(m => m.ContainingType?.Name)
                    .ThenBy(m => m.Name)
                    .Cast<ISymbol>()
                    .ToList();

                if (ordered.Count > 0)
                {
                    string carrierLabel = carrierSym != null
                        ? $"{carrierSym.ContainingType?.Name}.{carrierSym.Name}"
                        : invocation.Expression.ToString();

                    return new ResolvedTargets
                    {
                        LinkKind = "call",
                        DispatchKind = "delegate",
                        DeclaredSymbolDisplay = carrierLabel,
                        TargetSymbols = ordered
                    };
                }
            }
            return null;
        }

        bool isBaseCall = invocation.Expression is MemberAccessExpressionSyntax memberAccess &&
                          memberAccess.Expression is BaseExpressionSyntax;

        ITypeSymbol? receiverType = null;
        if (invocation.Expression is MemberAccessExpressionSyntax recvAccess)
        {
            receiverType = model.GetTypeInfo(recvAccess.Expression).Type;
        }
        else if (invocation.Expression is ConditionalAccessExpressionSyntax condAccess)
        {
            receiverType = model.GetTypeInfo(condAccess.Expression).Type;
        }

        return ResolveMethodPolymorphic(method, receiverType, isBaseCall);
    }

    public ResolvedTargets? ResolveMethodPolymorphic(IMethodSymbol method, ITypeSymbol? receiverType, bool isBaseCall, string linkKind = "call")
    {
        var normDeclared = NormalizeMethod(method);
        string declaredDisplay = FormatShortMember(normDeclared);

        if (isBaseCall)
        {
            if (!_ctx.IsInWorkspace(normDeclared) || normDeclared.IsImplicitlyDeclared)
                return null;

            return new ResolvedTargets
            {
                LinkKind = linkKind,
                DispatchKind = "direct",
                DeclaredSymbolDisplay = declaredDisplay,
                TargetSymbols = [normDeclared]
            };
        }

        if (normDeclared.ContainingType?.TypeKind == TypeKind.Interface)
        {
            var impls = FindInterfaceImplementations(normDeclared, receiverType);
            if (impls.Count == 0)
                return null;

            return new ResolvedTargets
            {
                LinkKind = linkKind,
                DispatchKind = "interface",
                DeclaredSymbolDisplay = declaredDisplay,
                TargetSymbols = impls.Cast<ISymbol>().ToList()
            };
        }

        if (normDeclared.IsAbstract || normDeclared.IsVirtual || normDeclared.IsOverride)
        {
            var impls = FindVirtualOrAbstractImplementations(method, normDeclared, receiverType);
            if (impls.Count == 0)
                return null;

            string kind = normDeclared.IsAbstract
                ? "abstract"
                : (impls.Count == 1 && SymbolEqualityComparer.Default.Equals(impls[0], normDeclared) && !normDeclared.IsOverride
                    ? "virtual"
                    : "override");

            return new ResolvedTargets
            {
                LinkKind = linkKind,
                DispatchKind = kind,
                DeclaredSymbolDisplay = declaredDisplay,
                TargetSymbols = impls.Cast<ISymbol>().ToList()
            };
        }

        if (!_ctx.IsInWorkspace(normDeclared) || normDeclared.IsImplicitlyDeclared)
            return null;

        return new ResolvedTargets
        {
            LinkKind = linkKind,
            DispatchKind = "direct",
            DeclaredSymbolDisplay = declaredDisplay,
            TargetSymbols = [normDeclared]
        };
    }

    /// <summary>
    /// Resolves a local type or interface reference to concrete implementation class/struct/enum definitions in the workspace.
    /// </summary>
    public ResolvedTargets? ResolveTypeReference(ITypeSymbol? rawType, string? excludeSelfTypeId = null)
    {
        var namedList = UnwrapToWorkspaceNamedTypes(rawType);
        if (namedList.Count == 0)
            return null;

        var targets = new List<ISymbol>();
        var seenIds = new HashSet<string>();
        bool anyInterfaceOrAbstract = false;
        string declaredLabel = namedList[0].Name;

        foreach (var nt in namedList)
        {
            var orig = NormalizeType(nt);
            if (orig.TypeKind == TypeKind.Interface)
            {
                anyInterfaceOrAbstract = true;
                var implTypes = FindConcreteTypesImplementingInterface(orig);
                if (implTypes.Count > 0)
                {
                    foreach (var impl in implTypes)
                    {
                        string id = GetSymbolId(impl);
                        if (id != excludeSelfTypeId && seenIds.Add(id))
                            targets.Add(impl);
                    }
                }
                else if (_ctx.IsInWorkspace(orig))
                {
                    string id = GetSymbolId(orig);
                    if (id != excludeSelfTypeId && seenIds.Add(id))
                        targets.Add(orig);
                }
            }
            else if (orig.TypeKind == TypeKind.Class && orig.IsAbstract)
            {
                anyInterfaceOrAbstract = true;
                // Include the abstract base class itself (holds shared fields/properties like AppServerBase.Config)
                if (_ctx.IsInWorkspace(orig))
                {
                    string selfId = GetSymbolId(orig);
                    if (selfId != excludeSelfTypeId && seenIds.Add(selfId))
                        targets.Add(orig);
                }
                // Also include concrete subclasses in workspace (up to 5 so base utility classes don't explode)
                var concreteSubs = FindConcreteSubclasses(orig).Take(5);
                foreach (var sub in concreteSubs)
                {
                    string id = GetSymbolId(sub);
                    if (id != excludeSelfTypeId && seenIds.Add(id))
                        targets.Add(sub);
                }
            }
            else if (_ctx.IsInWorkspace(orig))
            {
                string id = GetSymbolId(orig);
                if (id != excludeSelfTypeId && seenIds.Add(id))
                    targets.Add(orig);
            }
        }

        if (targets.Count == 0)
            return null;

        return new ResolvedTargets
        {
            LinkKind = "type",
            DispatchKind = anyInterfaceOrAbstract ? "interface" : "type",
            DeclaredSymbolDisplay = declaredLabel,
            TargetSymbols = targets
        };
    }

    /// <summary>
    /// Resolves auto-properties, interface properties, fields, constants, events, and enum members
    /// to both their value's concrete local class(es) AND their declaring concrete class(es) with exact member line highlights!
    /// </summary>
    public ResolvedTargets? ResolveDataMemberReference(
        ISymbol memberSymbol,
        ITypeSymbol? receiverType,
        string? currentEnclosingSymbolId)
    {
        var origMember = memberSymbol.OriginalDefinition;
        ITypeSymbol? memberValueType = origMember switch
        {
            IPropertySymbol p => p.Type,
            IFieldSymbol f => f.Type,
            IEventSymbol e => e.Type,
            _ => null
        };

        var targets = new List<ISymbol>();
        var seenIds = new HashSet<string>();
        var lineHints = new Dictionary<string, int>();
        bool isPoly = false;

        // 1. If the member's own type is a local class/interface/struct/enum (e.g., Config -> IServerConfig -> ServerConfig, AppServer -> AppServerBase/MainServer),
        //    resolve those concrete local type(s) first so clicking `Config` or `AppServer` shows its class!
        //    (Skip for enum value access like ErrorCode.None where valueType == containingType, handled cleanly in step 2 with line highlight)
        bool isEnumField = origMember is IFieldSymbol ef && ef.ContainingType?.TypeKind == TypeKind.Enum;
        if (!isEnumField && memberValueType != null)
        {
            var valueTypeResolved = ResolveTypeReference(memberValueType, currentEnclosingSymbolId);
            if (valueTypeResolved != null)
            {
                if (valueTypeResolved.DispatchKind == "interface")
                    isPoly = true;
                foreach (var vt in valueTypeResolved.TargetSymbols)
                {
                    string id = GetSymbolId(vt);
                    if (seenIds.Add(id))
                        targets.Add(vt);
                }
            }
        }

        // 2. Also resolve the concrete declaring class/struct/enum where this member is defined (with member line number!)
        var declaringMemberImpls = ResolveConcreteMemberDeclarations(origMember, receiverType);
        if (origMember.ContainingType?.TypeKind == TypeKind.Interface || origMember.IsAbstract)
            isPoly = true;

        foreach (var implSym in declaringMemberImpls)
        {
            var declType = implSym.ContainingType?.OriginalDefinition;
            if (declType == null || !_ctx.IsInWorkspace(declType))
                continue;

            var loc = implSym.Locations.FirstOrDefault(l => l.IsInSource && l.SourceTree != null && _ctx.WorkspaceTrees.Contains(l.SourceTree));
            string typeId = GetSymbolId(declType, loc?.SourceTree);

            if (loc != null)
            {
                int memberLine = loc.GetLineSpan().StartLinePosition.Line + 1;
                lineHints[typeId] = memberLine;
            }

            if (typeId != currentEnclosingSymbolId && seenIds.Add(typeId))
            {
                targets.Add(declType);
            }
        }

        if (targets.Count == 0)
            return null;

        string shortDecl = origMember.ContainingType != null
            ? $"{origMember.ContainingType.Name}.{origMember.Name}"
            : origMember.Name;

        return new ResolvedTargets
        {
            LinkKind = "member",
            DispatchKind = isPoly ? "interface" : "member",
            DeclaredSymbolDisplay = shortDecl,
            TargetSymbols = targets,
            TargetMemberLines = lineHints.Count > 0 ? lineHints : null
        };
    }

    private List<ISymbol> ResolveConcreteMemberDeclarations(ISymbol origMember, ITypeSymbol? receiverType)
    {
        var results = new List<ISymbol>();
        var containing = origMember.ContainingType;
        if (containing == null)
            return results;

        if (containing.TypeKind == TypeKind.Interface)
        {
            foreach (var cand in FindConcreteTypesImplementingInterface(containing.OriginalDefinition))
            {
                if (receiverType is INamedTypeSymbol recvNamed && recvNamed.TypeKind == TypeKind.Class &&
                    !InheritsFromOrEquals(cand, recvNamed.OriginalDefinition))
                {
                    continue;
                }

                var impl = cand.FindImplementationForInterfaceMember(origMember);
                if (impl != null && _ctx.IsInWorkspace(impl))
                    results.Add(impl.OriginalDefinition);
            }
            if (results.Count > 0)
                return results;
        }
        else if (origMember is IPropertySymbol prop && (prop.IsAbstract || prop.IsVirtual || prop.IsOverride))
        {
            if (prop.GetMethod != null)
            {
                var resolvedGetter = ResolveMethodPolymorphic(prop.GetMethod, receiverType, isBaseCall: false);
                if (resolvedGetter != null)
                {
                    foreach (var gm in resolvedGetter.TargetSymbols.OfType<IMethodSymbol>())
                    {
                        if (gm.AssociatedSymbol != null)
                            results.Add(gm.AssociatedSymbol.OriginalDefinition);
                    }
                }
            }
            if (results.Count > 0)
                return results;
        }

        if (_ctx.IsInWorkspace(origMember))
            results.Add(origMember);

        return results;
    }

    private List<INamedTypeSymbol> UnwrapToWorkspaceNamedTypes(ITypeSymbol? type)
    {
        var list = new List<INamedTypeSymbol>();
        if (type == null)
            return list;

        if (type is IArrayTypeSymbol arr)
            return UnwrapToWorkspaceNamedTypes(arr.ElementType);

        if (type is IPointerTypeSymbol ptr)
            return UnwrapToWorkspaceNamedTypes(ptr.PointedAtType);

        if (type is ITypeParameterSymbol tp)
        {
            foreach (var c in tp.ConstraintTypes)
                list.AddRange(UnwrapToWorkspaceNamedTypes(c));
            return list;
        }

        if (type is INamedTypeSymbol named)
        {
            if (named.OriginalDefinition.SpecialType == SpecialType.System_Nullable_T && named.TypeArguments.Length == 1)
                return UnwrapToWorkspaceNamedTypes(named.TypeArguments[0]);

            var orig = NormalizeType(named);
            if (_ctx.IsInWorkspace(orig))
            {
                list.Add(orig);
            }
        }
        return list;
    }

    public List<INamedTypeSymbol> FindConcreteTypesImplementingInterface(INamedTypeSymbol targetInterfaceOrig)
    {
        var results = new List<INamedTypeSymbol>();
        var seen = new HashSet<string>();
        string targetId = GetSymbolId(targetInterfaceOrig);

        foreach (var cand in _ctx.AllNamedTypes)
        {
            if (cand.TypeKind is not (TypeKind.Class or TypeKind.Struct) || cand.IsAbstract)
                continue;

            if (cand.AllInterfaces.Any(i => SameSymbol(i.OriginalDefinition, targetInterfaceOrig, targetId)))
            {
                var orig = NormalizeType(cand);
                if (_ctx.IsInWorkspace(orig) && seen.Add(GetSymbolId(orig)))
                    results.Add(orig);
            }
        }

        return results.OrderBy(t => t.Name).ToList();
    }

    public List<INamedTypeSymbol> FindConcreteSubclasses(INamedTypeSymbol baseClassOrig)
    {
        var results = new List<INamedTypeSymbol>();
        var seen = new HashSet<string>();
        string baseId = GetSymbolId(baseClassOrig);

        // Include both concrete subclasses (e.g. MainServer) and intermediate implementation classes (e.g. AppServer)
        foreach (var cand in _ctx.AllNamedTypes)
        {
            if (cand.TypeKind != TypeKind.Class)
                continue;

            var orig = NormalizeType(cand);
            string candId = GetSymbolId(orig);
            if (candId != baseId && InheritsFromOrEquals(cand, baseClassOrig))
            {
                if (_ctx.IsInWorkspace(orig) && seen.Add(candId))
                    results.Add(orig);
            }
        }

        return results
            .OrderBy(t => t.IsAbstract ? 0 : 1)
            .ThenBy(t => t.Name)
            .ToList();
    }

    private List<IMethodSymbol> FindInterfaceImplementations(IMethodSymbol interfaceMethod, ITypeSymbol? receiverType)
    {
        var results = new List<IMethodSymbol>();
        var seenIds = new HashSet<string>();
        var targetInterface = interfaceMethod.ContainingType.OriginalDefinition;
        string targetIfaceId = GetSymbolId(targetInterface);
        string targetMethodId = GetSymbolId(interfaceMethod);

        foreach (var candidateType in _ctx.AllNamedTypes)
        {
            if (candidateType.TypeKind is not (TypeKind.Class or TypeKind.Struct))
                continue;
            if (candidateType.IsAbstract)
                continue;

            if (receiverType is INamedTypeSymbol recvNamed &&
                recvNamed.TypeKind == TypeKind.Class &&
                !InheritsFromOrEquals(candidateType, recvNamed.OriginalDefinition))
            {
                continue;
            }

            foreach (var iface in candidateType.AllInterfaces)
            {
                if (!SameSymbol(iface.OriginalDefinition, targetInterface, targetIfaceId))
                    continue;

                IMethodSymbol? memberToFind = iface.GetMembers(interfaceMethod.Name)
                    .OfType<IMethodSymbol>()
                    .FirstOrDefault(m => SameSymbol(m.OriginalDefinition, interfaceMethod, targetMethodId));

                if (memberToFind == null)
                    continue;

                if (candidateType.FindImplementationForInterfaceMember(memberToFind) is IMethodSymbol implMethod)
                {
                    var normImpl = NormalizeMethod(implMethod);
                    if (_ctx.IsInWorkspace(normImpl) && !normImpl.IsImplicitlyDeclared && !normImpl.IsAbstract)
                    {
                        string id = GetSymbolId(normImpl);
                        if (seenIds.Add(id))
                            results.Add(normImpl);
                    }
                }
            }
        }

        return results
            .OrderBy(m => m.ContainingType?.Name)
            .ThenBy(m => m.Name)
            .ToList();
    }

    private List<IMethodSymbol> FindVirtualOrAbstractImplementations(
        IMethodSymbol invokedMethod,
        IMethodSymbol normDeclared,
        ITypeSymbol? receiverType)
    {
        var results = new List<IMethodSymbol>();
        var seenIds = new HashSet<string>();

        INamedTypeSymbol? receiverNamed = UnwrapReceiverNamedType(receiverType)
            ?? invokedMethod.ContainingType?.OriginalDefinition;

        IMethodSymbol rootSlot = normDeclared;
        while (rootSlot.OverriddenMethod != null)
        {
            rootSlot = rootSlot.OverriddenMethod.OriginalDefinition;
        }

        bool anyConcreteClassMatched = false;
        foreach (var candidateType in _ctx.AllNamedTypes)
        {
            if (candidateType.TypeKind != TypeKind.Class || candidateType.IsAbstract)
                continue;

            if (receiverNamed != null && !InheritsFromOrEquals(candidateType, receiverNamed.OriginalDefinition))
                continue;

            anyConcreteClassMatched = true;
            IMethodSymbol? mostSpecific = FindMostDerivedOverrideForSlot(candidateType, rootSlot);
            if (mostSpecific != null && _ctx.IsInWorkspace(mostSpecific) && !mostSpecific.IsAbstract && !mostSpecific.IsImplicitlyDeclared)
            {
                string id = GetSymbolId(mostSpecific);
                if (seenIds.Add(id))
                    results.Add(mostSpecific);
            }
        }

        if (!anyConcreteClassMatched && !normDeclared.IsAbstract && _ctx.IsInWorkspace(normDeclared))
        {
            results.Add(normDeclared);
        }

        return results
            .OrderBy(m => m.ContainingType?.Name)
            .ThenBy(m => m.Name)
            .ToList();
    }

    private static INamedTypeSymbol? UnwrapReceiverNamedType(ITypeSymbol? type)
    {
        if (type == null)
            return null;
        if (type is INamedTypeSymbol named)
        {
            if (named.OriginalDefinition.SpecialType == SpecialType.System_Nullable_T && named.TypeArguments.Length == 1)
                return UnwrapReceiverNamedType(named.TypeArguments[0]);
            return named;
        }
        if (type is ITypeParameterSymbol typeParam)
        {
            foreach (var constraint in typeParam.ConstraintTypes)
            {
                var unwrapped = UnwrapReceiverNamedType(constraint);
                if (unwrapped != null && unwrapped.TypeKind == TypeKind.Class)
                    return unwrapped;
            }
        }
        return null;
    }

    private static IMethodSymbol? FindMostDerivedOverrideForSlot(INamedTypeSymbol concreteType, IMethodSymbol rootSlot)
    {
        INamedTypeSymbol? cur = concreteType;
        while (cur != null)
        {
            var curOrig = cur.OriginalDefinition;
            foreach (var member in curOrig.GetMembers(rootSlot.Name).OfType<IMethodSymbol>())
            {
                if (MatchesSlot(member, rootSlot))
                    return NormalizeMethod(member);
            }
            cur = cur.BaseType;
        }
        return null;
    }

    private static bool MatchesSlot(IMethodSymbol candidate, IMethodSymbol rootSlot)
    {
        string rootId = GetSymbolId(rootSlot);
        IMethodSymbol? cur = candidate.OriginalDefinition;
        while (cur != null)
        {
            if (SameSymbol(cur, rootSlot, rootId))
                return true;
            cur = cur.OverriddenMethod?.OriginalDefinition;
        }
        return false;
    }

    private static bool InheritsFromOrEquals(INamedTypeSymbol candidate, INamedTypeSymbol targetOrig)
    {
        string targetId = GetSymbolId(targetOrig);
        INamedTypeSymbol? cur = candidate;
        while (cur != null)
        {
            if (SameSymbol(cur.OriginalDefinition, targetOrig, targetId))
                return true;
            cur = cur.BaseType;
        }
        return false;
    }

    private static bool SameSymbol(ISymbol a, ISymbol b, string? bSymbolId = null)
    {
        if (SymbolEqualityComparer.Default.Equals(a, b))
            return true;
        return GetSymbolId(a) == (bSymbolId ?? GetSymbolId(b));
    }

    public static string FormatShortMember(ISymbol symbol)
    {
        if (symbol is INamedTypeSymbol nt)
            return nt.Name;
        string typeName = symbol.ContainingType?.Name ?? "";
        string memberName = symbol is IMethodSymbol { MethodKind: MethodKind.Constructor }
            ? typeName
            : symbol.Name;
        return string.IsNullOrEmpty(typeName) ? memberName : $"{typeName}.{memberName}";
    }
}
