package main

type DrillGraph struct {
	SchemaVersion string                      `json:"schemaVersion"`
	Metadata      DrillMetadata               `json:"metadata"`
	Definitions   map[string]SymbolDefinition `json:"definitions"`
	Nodes         []TreeNode                  `json:"nodes"`
}

type DrillMetadata struct {
	Title       string     `json:"title"`
	Query       string     `json:"query"`
	Language    string     `json:"language"`
	ProjectRoot string     `json:"projectRoot"`
	GeneratedAt string     `json:"generatedAt"`
	Summary     string     `json:"summary"`
	RootNodeIds []string   `json:"rootNodeIds"`
	Stats       DrillStats `json:"stats"`
}

type DrillStats struct {
	DefinitionCount   int `json:"definitionCount"`
	NodeCount         int `json:"nodeCount"`
	AnalyzedFileCount int `json:"analyzedFileCount"`
}

type SymbolDefinition struct {
	SymbolId               string         `json:"symbolId"`
	Name                   string         `json:"name"`
	ContainingType         string         `json:"containingType"`
	ShortType              string         `json:"shortType"`
	ContainingTypeSymbolId *string        `json:"containingTypeSymbolId"`
	Signature              string         `json:"signature"`
	Kind                   string         `json:"kind"`
	Modifiers              []string       `json:"modifiers"`
	ImplementedInterfaces  []string       `json:"implementedInterfaces"`
	OverridesSymbol        *string        `json:"overridesSymbol"`
	Language               string         `json:"language"`
	FilePath               string         `json:"filePath"`
	StartLine              int            `json:"startLine"`
	EndLine                int            `json:"endLine"`
	Code                   string         `json:"code"`
	Summary                string         `json:"summary"`
	Category               string         `json:"category"`
	CallSites              []CallSiteInfo `json:"callSites"`
}

type CallSiteInfo struct {
	CallSiteId        string         `json:"callSiteId"`
	LinkKind          string         `json:"linkKind"`
	Line              int            `json:"line"`
	RelativeLine      int            `json:"relativeLine"`
	Column            int            `json:"column"`
	EndColumn         int            `json:"endColumn"`
	CalleeText        string         `json:"calleeText"`
	ExpressionText    string         `json:"expressionText"`
	DeclaredSymbol    string         `json:"declaredSymbol"`
	DispatchKind      string         `json:"dispatchKind"`
	TargetSymbolIds   []string       `json:"targetSymbolIds"`
	TargetMemberLines map[string]int `json:"targetMemberLines,omitempty"`
	EdgeNote          string         `json:"edgeNote"`
}

type TreeNode struct {
	NodeId              string   `json:"nodeId"`
	SymbolId            string   `json:"symbolId"`
	ParentNodeId        *string  `json:"parentNodeId"`
	ViaCallSiteId       *string  `json:"viaCallSiteId"`
	LinkKind            string   `json:"linkKind"`
	ViaLine             *int     `json:"viaLine"`
	ViaCalleeText       *string  `json:"viaCalleeText"`
	HighlightLine       *int     `json:"highlightLine"`
	DispatchKind        string   `json:"dispatchKind"`
	DeclaredSymbol      *string  `json:"declaredSymbol"`
	ImplementationIndex int      `json:"implementationIndex"`
	ImplementationCount int      `json:"implementationCount"`
	Depth               int      `json:"depth"`
	IsDuplicate         bool     `json:"isDuplicate"`
	IsCycle             bool     `json:"isCycle"`
	PrimaryNodeId       *string  `json:"primaryNodeId"`
	InitiallyCollapsed  bool     `json:"initiallyCollapsed"`
	EdgeNote            string   `json:"edgeNote"`
	ChildNodeIds        []string `json:"childNodeIds"`
}

type SearchResponse struct {
	ProjectRoot string            `json:"projectRoot"`
	Query       string            `json:"query"`
	Matches     []SearchMatchItem `json:"matches"`
}

type SearchMatchItem struct {
	SymbolId  string `json:"symbolId"`
	Kind      string `json:"kind"`
	Name      string `json:"name"`
	FullName  string `json:"fullName"`
	Signature string `json:"signature"`
	FilePath  string `json:"filePath"`
	Line      int    `json:"line"`
}
