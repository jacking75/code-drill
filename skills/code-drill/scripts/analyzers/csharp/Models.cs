using System.Text.Json.Serialization;

namespace CodeDrill.CSharpAnalyzer;

public sealed class DrillGraph
{
    [JsonPropertyName("schemaVersion")]
    public string SchemaVersion { get; set; } = "1.0";

    [JsonPropertyName("metadata")]
    public DrillMetadata Metadata { get; set; } = new();

    [JsonPropertyName("definitions")]
    public Dictionary<string, SymbolDefinition> Definitions { get; set; } = new();

    [JsonPropertyName("nodes")]
    public List<TreeNode> Nodes { get; set; } = new();
}

public sealed class DrillMetadata
{
    [JsonPropertyName("title")]
    public string Title { get; set; } = string.Empty;

    [JsonPropertyName("query")]
    public string Query { get; set; } = string.Empty;

    [JsonPropertyName("language")]
    public string Language { get; set; } = "csharp";

    [JsonPropertyName("projectRoot")]
    public string ProjectRoot { get; set; } = string.Empty;

    [JsonPropertyName("generatedAt")]
    public string GeneratedAt { get; set; } = DateTimeOffset.Now.ToString("O");

    [JsonPropertyName("summary")]
    public string Summary { get; set; } = string.Empty;

    [JsonPropertyName("rootNodeIds")]
    public List<string> RootNodeIds { get; set; } = new();

    [JsonPropertyName("stats")]
    public DrillStats Stats { get; set; } = new();
}

public sealed class DrillStats
{
    [JsonPropertyName("definitionCount")]
    public int DefinitionCount { get; set; }

    [JsonPropertyName("nodeCount")]
    public int NodeCount { get; set; }

    [JsonPropertyName("analyzedFileCount")]
    public int AnalyzedFileCount { get; set; }
}

public sealed class SymbolDefinition
{
    [JsonPropertyName("symbolId")]
    public string SymbolId { get; set; } = string.Empty;

    [JsonPropertyName("name")]
    public string Name { get; set; } = string.Empty;

    [JsonPropertyName("containingType")]
    public string ContainingType { get; set; } = string.Empty;

    [JsonPropertyName("shortType")]
    public string ShortType { get; set; } = string.Empty;

    [JsonPropertyName("containingTypeSymbolId")]
    public string? ContainingTypeSymbolId { get; set; }

    [JsonPropertyName("signature")]
    public string Signature { get; set; } = string.Empty;

    [JsonPropertyName("kind")]
    public string Kind { get; set; } = "Method";

    [JsonPropertyName("modifiers")]
    public List<string> Modifiers { get; set; } = new();

    [JsonPropertyName("implementedInterfaces")]
    public List<string> ImplementedInterfaces { get; set; } = new();

    [JsonPropertyName("overridesSymbol")]
    public string? OverridesSymbol { get; set; }

    [JsonPropertyName("language")]
    public string Language { get; set; } = "csharp";

    [JsonPropertyName("filePath")]
    public string FilePath { get; set; } = string.Empty;

    [JsonPropertyName("startLine")]
    public int StartLine { get; set; }

    [JsonPropertyName("endLine")]
    public int EndLine { get; set; }

    [JsonPropertyName("code")]
    public string Code { get; set; } = string.Empty;

    [JsonPropertyName("summary")]
    public string Summary { get; set; } = string.Empty;

    [JsonPropertyName("category")]
    public string Category { get; set; } = "core";

    [JsonPropertyName("callSites")]
    public List<CallSiteInfo> CallSites { get; set; } = new();
}

public sealed class CallSiteInfo
{
    [JsonPropertyName("callSiteId")]
    public string CallSiteId { get; set; } = string.Empty;

    [JsonPropertyName("linkKind")]
    public string LinkKind { get; set; } = "call"; // "call" | "member" | "type"

    [JsonPropertyName("line")]
    public int Line { get; set; }

    [JsonPropertyName("relativeLine")]
    public int RelativeLine { get; set; }

    [JsonPropertyName("column")]
    public int Column { get; set; }

    [JsonPropertyName("endColumn")]
    public int EndColumn { get; set; }

    [JsonPropertyName("calleeText")]
    public string CalleeText { get; set; } = string.Empty;

    [JsonPropertyName("expressionText")]
    public string ExpressionText { get; set; } = string.Empty;

    [JsonPropertyName("declaredSymbol")]
    public string DeclaredSymbol { get; set; } = string.Empty;

    [JsonPropertyName("dispatchKind")]
    public string DispatchKind { get; set; } = "direct";

    [JsonPropertyName("targetSymbolIds")]
    public List<string> TargetSymbolIds { get; set; } = new();

    [JsonPropertyName("targetMemberLines")]
    public Dictionary<string, int>? TargetMemberLines { get; set; }

    [JsonPropertyName("edgeNote")]
    public string EdgeNote { get; set; } = string.Empty;
}

public sealed class TreeNode
{
    [JsonPropertyName("nodeId")]
    public string NodeId { get; set; } = string.Empty;

    [JsonPropertyName("symbolId")]
    public string SymbolId { get; set; } = string.Empty;

    [JsonPropertyName("parentNodeId")]
    public string? ParentNodeId { get; set; }

    [JsonPropertyName("viaCallSiteId")]
    public string? ViaCallSiteId { get; set; }

    [JsonPropertyName("linkKind")]
    public string LinkKind { get; set; } = "call";

    [JsonPropertyName("viaLine")]
    public int? ViaLine { get; set; }

    [JsonPropertyName("viaCalleeText")]
    public string? ViaCalleeText { get; set; }

    [JsonPropertyName("highlightLine")]
    public int? HighlightLine { get; set; }

    [JsonPropertyName("dispatchKind")]
    public string DispatchKind { get; set; } = "root";

    [JsonPropertyName("declaredSymbol")]
    public string? DeclaredSymbol { get; set; }

    [JsonPropertyName("implementationIndex")]
    public int ImplementationIndex { get; set; } = 1;

    [JsonPropertyName("implementationCount")]
    public int ImplementationCount { get; set; } = 1;

    [JsonPropertyName("depth")]
    public int Depth { get; set; }

    [JsonPropertyName("isDuplicate")]
    public bool IsDuplicate { get; set; }

    [JsonPropertyName("isCycle")]
    public bool IsCycle { get; set; }

    [JsonPropertyName("primaryNodeId")]
    public string? PrimaryNodeId { get; set; }

    [JsonPropertyName("initiallyCollapsed")]
    public bool InitiallyCollapsed { get; set; }

    [JsonPropertyName("edgeNote")]
    public string EdgeNote { get; set; } = string.Empty;

    [JsonPropertyName("childNodeIds")]
    public List<string> ChildNodeIds { get; set; } = new();
}

public sealed class SearchResponse
{
    [JsonPropertyName("projectRoot")]
    public string ProjectRoot { get; set; } = string.Empty;

    [JsonPropertyName("query")]
    public string Query { get; set; } = string.Empty;

    [JsonPropertyName("matches")]
    public List<SearchMatchItem> Matches { get; set; } = new();
}

public sealed class SearchMatchItem
{
    [JsonPropertyName("symbolId")]
    public string SymbolId { get; set; } = string.Empty;

    [JsonPropertyName("kind")]
    public string Kind { get; set; } = string.Empty;

    [JsonPropertyName("name")]
    public string Name { get; set; } = string.Empty;

    [JsonPropertyName("fullName")]
    public string FullName { get; set; } = string.Empty;

    [JsonPropertyName("signature")]
    public string Signature { get; set; } = string.Empty;

    [JsonPropertyName("filePath")]
    public string FilePath { get; set; } = string.Empty;

    [JsonPropertyName("line")]
    public int Line { get; set; }
}
