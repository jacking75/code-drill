package main

import (
	"fmt"
	"go/ast"
	"go/token"
	"go/types"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"time"
	"unicode/utf16"
)

type CallExtractor struct {
	ctx      *WorkspaceContext
	resolver *SymbolResolver
}

func NewCallExtractor(ctx *WorkspaceContext, resolver *SymbolResolver) *CallExtractor {
	return &CallExtractor{
		ctx:      ctx,
		resolver: resolver,
	}
}

// ============================================================================
// 1. Symbol Search (`search` command)
// ============================================================================

func (e *CallExtractor) SearchSymbols(query string, kindFilter string, limit int) SearchResponse {
	q := strings.TrimSpace(query)
	var matches []SearchMatchItem
	seen := make(map[string]bool)

	includeTypes := kindFilter == "all" || kindFilter == "class" || kindFilter == "type"
	includeMethods := kindFilter == "all" || kindFilter == "method"

	if includeTypes {
		for _, nt := range e.ctx.AllNamedTypes {
			item := TargetItem{Kind: TargetNamedType, NamedType: nt}
			symId := e.resolver.GetSymbolId(item)
			if symId == "" || seen[symId] {
				continue
			}
			name := nt.TypeName.Name()
			fullName := nt.PkgUnit.PkgName + "." + name
			if !matchesQuery(name, name, fullName, q) {
				continue
			}
			seen[symId] = true
			pos := e.ctx.Fset.Position(nt.TypeSpec.Pos())
			kind := mapNamedTypeKind(nt)
			matches = append(matches, SearchMatchItem{
				SymbolId:  symId,
				Kind:      kind,
				Name:      name,
				FullName:  fullName,
				Signature: fmt.Sprintf("type %s %s", name, strings.ToLower(kind)),
				FilePath:  e.ctx.GetRelativePath(pos.Filename),
				Line:      pos.Line,
			})
		}
	}

	if includeMethods {
		for _, fe := range e.ctx.AllFuncs {
			item := TargetItem{Kind: TargetFunc, Func: fe}
			symId := e.resolver.GetSymbolId(item)
			if symId == "" || seen[symId] {
				continue
			}
			name := fe.FuncObj.Name()
			shortType := e.resolver.GetShortContainerName(item)
			qualShort := name
			if shortType != "" {
				qualShort = shortType + "." + name
			}
			fullName := fe.PkgUnit.PkgName + "." + qualShort
			if !matchesQuery(name, qualShort, fullName, q) {
				continue
			}
			seen[symId] = true
			pos := e.ctx.Fset.Position(fe.FuncDecl.Pos())
			kind := "Function"
			if shortType != "" {
				kind = "Method"
			}
			matches = append(matches, SearchMatchItem{
				SymbolId:  symId,
				Kind:      kind,
				Name:      name,
				FullName:  qualShort,
				Signature: e.buildFuncSignature(fe),
				FilePath:  e.ctx.GetRelativePath(pos.Filename),
				Line:      pos.Line,
			})
		}
	}

	sort.Slice(matches, func(i, j int) bool {
		si := scoreSearchMatch(matches[i], q)
		sj := scoreSearchMatch(matches[j], q)
		if si != sj {
			return si < sj
		}
		if matches[i].FilePath != matches[j].FilePath {
			return matches[i].FilePath < matches[j].FilePath
		}
		return matches[i].Line < matches[j].Line
	})

	if limit > 0 && len(matches) > limit {
		matches = matches[:limit]
	}
	if matches == nil {
		matches = []SearchMatchItem{}
	}

	return SearchResponse{
		ProjectRoot: toForwardSlashes(e.ctx.RootPath),
		Query:       query,
		Matches:     matches,
	}
}

// ============================================================================
// 2. Flow Graph Extraction (`extract` command)
// ============================================================================

func (e *CallExtractor) ExtractFlowGraph(entrySpecs []string, title string, userQuery string) (*DrillGraph, error) {
	var rootTargets []TargetItem
	seenRoots := make(map[string]bool)

	for _, spec := range entrySpecs {
		for _, resolved := range e.resolveEntrySpec(spec) {
			id := e.resolver.GetSymbolId(resolved)
			if id != "" && !seenRoots[id] {
				seenRoots[id] = true
				rootTargets = append(rootTargets, resolved)
			}
		}
	}

	if len(rootTargets) == 0 {
		return nil, fmt.Errorf("no matching Go entry symbol found for: %s. Run 'search --lang go' first to inspect symbol names", strings.Join(entrySpecs, ", "))
	}

	definitions := make(map[string]SymbolDefinition)
	var queue []TargetItem
	enqueued := make(map[string]bool)

	enqueue := func(item TargetItem) {
		id := e.resolver.GetSymbolId(item)
		if id != "" && !enqueued[id] {
			enqueued[id] = true
			queue = append(queue, item)
		}
	}

	for _, rt := range rootTargets {
		enqueue(rt)
	}

	for len(queue) > 0 {
		cur := queue[0]
		queue = queue[1:]
		symId := e.resolver.GetSymbolId(cur)
		if _, exists := definitions[symId]; exists {
			continue
		}

		def, discovered := e.buildDefinition(cur, symId)
		if def == nil {
			continue
		}
		definitions[symId] = *def
		for _, next := range discovered {
			enqueue(next)
		}
	}

	// Expand initial call-flow TreeNodes
	nextSeq := 1
	primaryBySym := make(map[string]string)
	var nodesList []TreeNode
	var rootNodeIds []string

	var expandTree func(symId string, parentNodeId *string, viaCs *CallSiteInfo, implIdx int, implCount int, depth int, ancestors map[string]bool)
	expandTree = func(symId string, parentNodeId *string, viaCs *CallSiteInfo, implIdx int, implCount int, depth int, ancestors map[string]bool) {
		def, ok := definitions[symId]
		if !ok {
			return
		}

		nodeId := fmt.Sprintf("node_%d", nextSeq)
		nextSeq++

		isCycle := ancestors[symId]
		firstNodeId, alreadySeen := primaryBySym[symId]
		isDup := alreadySeen || isCycle
		if !alreadySeen {
			primaryBySym[symId] = nodeId
		}

		var viaCsId *string
		var viaLine *int
		var viaCallee *string
		var hlLine *int
		var declSym *string
		linkKind := "root"
		dispatchKind := "root"
		edgeNote := ""

		if viaCs != nil {
			csIdCopy := viaCs.CallSiteId
			lineCopy := viaCs.Line
			calleeCopy := viaCs.CalleeText
			declCopy := viaCs.DeclaredSymbol
			viaCsId = &csIdCopy
			viaLine = &lineCopy
			viaCallee = &calleeCopy
			declSym = &declCopy
			linkKind = viaCs.LinkKind
			dispatchKind = viaCs.DispatchKind
			edgeNote = viaCs.EdgeNote
			if viaCs.TargetMemberLines != nil {
				if ml, hasMl := viaCs.TargetMemberLines[symId]; hasMl {
					mlCopy := ml
					hlLine = &mlCopy
				}
			}
		}

		var primPtr *string
		if isDup && firstNodeId != "" {
			fCopy := firstNodeId
			primPtr = &fCopy
		}

		tn := TreeNode{
			NodeId:              nodeId,
			SymbolId:            symId,
			ParentNodeId:        parentNodeId,
			ViaCallSiteId:       viaCsId,
			LinkKind:            linkKind,
			ViaLine:             viaLine,
			ViaCalleeText:       viaCallee,
			HighlightLine:       hlLine,
			DispatchKind:        dispatchKind,
			DeclaredSymbol:      declSym,
			ImplementationIndex: implIdx,
			ImplementationCount: implCount,
			Depth:               depth,
			IsDuplicate:         isDup,
			IsCycle:             isCycle,
			PrimaryNodeId:       primPtr,
			InitiallyCollapsed:  isDup,
			EdgeNote:            edgeNote,
			ChildNodeIds:        []string{},
		}
		nodesList = append(nodesList, tn)

		if parentNodeId != nil {
			for idx := range nodesList {
				if nodesList[idx].NodeId == *parentNodeId {
					nodesList[idx].ChildNodeIds = append(nodesList[idx].ChildNodeIds, nodeId)
					break
				}
			}
		} else {
			rootNodeIds = append(rootNodeIds, nodeId)
		}

		if isDup {
			return
		}

		if isTypeDefinitionKind(def.Kind) && depth > 0 {
			return
		}

		nextAnc := make(map[string]bool, len(ancestors)+1)
		for k, v := range ancestors {
			nextAnc[k] = v
		}
		nextAnc[symId] = true

		parentCopy := nodeId
		for i := range def.CallSites {
			cs := &def.CallSites[i]
			if cs.LinkKind != "call" && depth > 0 {
				continue
			}
			if cs.LinkKind != "call" && def.Kind != "Struct" && def.Kind != "Class" {
				continue
			}

			var validTargets []string
			for _, tid := range cs.TargetSymbolIds {
				if _, exists := definitions[tid]; exists {
					validTargets = append(validTargets, tid)
				}
			}
			total := len(validTargets)
			for idx, tid := range validTargets {
				expandTree(tid, &parentCopy, cs, idx+1, total, depth+1, nextAnc)
			}
		}
	}

	for _, rt := range rootTargets {
		rootId := e.resolver.GetSymbolId(rt)
		expandTree(rootId, nil, nil, 1, 1, 0, map[string]bool{})
	}

	finalTitle := strings.TrimSpace(title)
	if finalTitle == "" {
		finalTitle = e.buildDefaultTitle(rootTargets, definitions)
	}
	finalQuery := strings.TrimSpace(userQuery)
	if finalQuery == "" {
		finalQuery = strings.Join(entrySpecs, ", ")
	}

	analyzedFiles := len(e.ctx.FileToPkg)

	return &DrillGraph{
		SchemaVersion: "1.0",
		Metadata: DrillMetadata{
			Title:       finalTitle,
			Query:       finalQuery,
			Language:    "go",
			ProjectRoot: toForwardSlashes(e.ctx.RootPath),
			GeneratedAt: time.Now().Format(time.RFC3339),
			Summary:     "",
			RootNodeIds: rootNodeIds,
			Stats: DrillStats{
				DefinitionCount:   len(definitions),
				NodeCount:         len(nodesList),
				AnalyzedFileCount: analyzedFiles,
			},
		},
		Definitions: definitions,
		Nodes:       nodesList,
	}, nil
}

// ============================================================================
// 3. Entry Specification Resolution
// ============================================================================

func (e *CallExtractor) resolveEntrySpec(spec string) []TargetItem {
	trimmed := strings.TrimSpace(spec)
	if trimmed == "" {
		return nil
	}

	// 1. Exact symbolId match
	for _, fe := range e.ctx.AllFuncs {
		it := TargetItem{Kind: TargetFunc, Func: fe}
		if e.resolver.GetSymbolId(it) == trimmed {
			return []TargetItem{it}
		}
	}
	for _, nt := range e.ctx.AllNamedTypes {
		it := TargetItem{Kind: TargetNamedType, NamedType: nt}
		if e.resolver.GetSymbolId(it) == trimmed {
			return []TargetItem{it}
		}
	}

	// 2. `file.go:line` match
	if colonIdx := strings.LastIndex(trimmed, ":"); colonIdx > 0 {
		if targetLine, err := strconv.Atoi(trimmed[colonIdx+1:]); err == nil && targetLine >= 1 {
			filePart := strings.ToLower(filepath.ToSlash(trimmed[:colonIdx]))
			for _, fe := range e.ctx.AllFuncs {
				startPos := e.ctx.Fset.Position(fe.FuncDecl.Pos())
				endPos := e.ctx.Fset.Position(fe.FuncDecl.End())
				normFile := strings.ToLower(filepath.ToSlash(startPos.Filename))
				if strings.HasSuffix(normFile, filePart) && targetLine >= startPos.Line && targetLine <= endPos.Line {
					return []TargetItem{{Kind: TargetFunc, Func: fe}}
				}
			}
			for _, nt := range e.ctx.AllNamedTypes {
				startPos := e.ctx.Fset.Position(nt.GenDecl.Pos())
				endPos := e.ctx.Fset.Position(nt.GenDecl.End())
				normFile := strings.ToLower(filepath.ToSlash(startPos.Filename))
				if strings.HasSuffix(normFile, filePart) && targetLine >= startPos.Line && targetLine <= endPos.Line {
					return []TargetItem{{Kind: TargetNamedType, NamedType: nt}}
				}
			}
		}
	}

	// 3. Qualified or short function/method/interface-method match
	clean := trimmed
	if pIdx := strings.Index(clean, "("); pIdx > 0 {
		clean = strings.TrimSpace(clean[:pIdx])
	}
	clean = strings.TrimPrefix(clean, "*")
	cleanLower := strings.ToLower(clean)

	var exactFuncs []TargetItem
	var ciQualFuncs []TargetItem
	var ciShortFuncs []TargetItem

	for _, fe := range e.ctx.AllFuncs {
		it := TargetItem{Kind: TargetFunc, Func: fe}
		name := fe.FuncObj.Name()
		shortType := e.resolver.GetShortContainerName(it)
		qualShort := name
		if shortType != "" {
			qualShort = shortType + "." + name
		}
		pkgQual := fe.PkgUnit.PkgName + "." + qualShort

		if qualShort == clean || pkgQual == clean {
			exactFuncs = append(exactFuncs, it)
		} else if strings.EqualFold(qualShort, cleanLower) || strings.EqualFold(pkgQual, cleanLower) {
			ciQualFuncs = append(ciQualFuncs, it)
		} else if name == clean {
			ciShortFuncs = append([]TargetItem{it}, ciShortFuncs...)
		} else if strings.EqualFold(name, cleanLower) {
			ciShortFuncs = append(ciShortFuncs, it)
		}
	}

	// Also check `InterfaceName.MethodName` as entry point -> expand to all concrete implementations!
	if dotIdx := strings.LastIndex(clean, "."); dotIdx > 0 {
		leftPart := clean[:dotIdx]
		rightPart := clean[dotIdx+1:]
		for _, nt := range e.ctx.AllNamedTypes {
			if nt.IsIface && nt.IfaceType != nil && strings.EqualFold(nt.TypeName.Name(), leftPart) {
				for i := 0; i < nt.IfaceType.NumMethods(); i++ {
					m := nt.IfaceType.Method(i)
					if strings.EqualFold(m.Name(), rightPart) {
						impls := e.resolver.FindInterfaceMethodImplementations(nt.IfaceType, m.Name())
						if len(impls) > 0 {
							return impls
						}
					}
				}
			}
		}
	}

	chosen := exactFuncs
	if len(chosen) == 0 {
		chosen = ciQualFuncs
	}
	if len(chosen) == 0 {
		chosen = ciShortFuncs
	}
	if len(chosen) > 0 {
		return chosen
	}

	// 4. Struct / Interface type entry
	for _, nt := range e.ctx.AllNamedTypes {
		if strings.EqualFold(nt.TypeName.Name(), cleanLower) {
			if nt.IsIface && nt.IfaceType != nil {
				implTypes := e.resolver.FindConcreteTypesImplementingInterface(nt.IfaceType)
				if len(implTypes) > 0 {
					var out []TargetItem
					for _, it := range implTypes {
						out = append(out, TargetItem{Kind: TargetNamedType, NamedType: it})
					}
					return out
				}
			}
			return []TargetItem{{Kind: TargetNamedType, NamedType: nt}}
		}
	}

	return nil
}

// ============================================================================
// 4. Definition & CallSite Builder
// ============================================================================

func (e *CallExtractor) buildDefinition(item TargetItem, symbolId string) (*SymbolDefinition, []TargetItem) {
	switch item.Kind {
	case TargetFunc:
		return e.buildFuncDefinition(item.Func, symbolId)
	case TargetClosure:
		return e.buildClosureDefinition(item.Closure, symbolId)
	case TargetNamedType:
		return e.buildNamedTypeDefinition(item.NamedType, symbolId)
	case TargetConstBlock:
		return e.buildConstBlockDefinition(item.ConstBlock, symbolId)
	}
	return nil, nil
}

func (e *CallExtractor) buildFuncDefinition(fe *FuncEntry, symbolId string) (*SymbolDefinition, []TargetItem) {
	if fe == nil || fe.FuncDecl == nil {
		return nil, nil
	}
	startPos := e.ctx.Fset.Position(fe.FuncDecl.Pos())
	endPos := e.ctx.Fset.Position(fe.FuncDecl.End())
	filePath := startPos.Filename
	startLine := startPos.Line
	endLine := endPos.Line

	cleanLines, dedentSpaces := e.extractDedentedLines(filePath, startLine, endLine)

	var discovered []TargetItem
	var containingTypeSymId *string
	shortType := ""

	if sig, ok := fe.FuncObj.Type().(*types.Signature); ok && sig.Recv() != nil {
		if recvTn := unwrapNamedTypeName(sig.Recv().Type()); recvTn != nil {
			shortType = recvTn.Name()
			if ntEntry, exists := e.ctx.TypeSpecMap[recvTn]; exists {
				ntItem := TargetItem{Kind: TargetNamedType, NamedType: ntEntry}
				cid := e.resolver.GetSymbolId(ntItem)
				containingTypeSymId = &cid
				discovered = append(discovered, ntItem)
			}
		}
	}

	callSites, innerDiscovered := e.extractLinksInsideNode(
		fe.FuncDecl,
		fe.FuncDecl,
		fe.PkgUnit,
		filePath,
		startLine,
		endLine,
		dedentSpaces,
		symbolId,
		"",
		false,
	)
	discovered = append(discovered, innerDiscovered...)

	kind := "Function"
	if shortType != "" {
		kind = "Method"
	} else if strings.HasPrefix(fe.FuncObj.Name(), "New") && len(fe.FuncObj.Name()) > 3 {
		kind = "Function"
	}

	implIfaces := e.findImplementedInterfacesForMethod(fe)

	return &SymbolDefinition{
		SymbolId:               symbolId,
		Name:                   fe.FuncObj.Name(),
		ContainingType:         fe.PkgUnit.ImportPath,
		ShortType:              shortType,
		ContainingTypeSymbolId: containingTypeSymId,
		Signature:              e.buildFuncSignature(fe),
		Kind:                   kind,
		Modifiers:              exportModifiers(fe.FuncObj.Exported()),
		ImplementedInterfaces:  implIfaces,
		OverridesSymbol:        nil,
		Language:               "go",
		FilePath:               e.ctx.GetRelativePath(filePath),
		StartLine:              startLine,
		EndLine:                endLine,
		Code:                   strings.Join(cleanLines, "\n"),
		Summary:                "",
		Category:               classifyGoCategory(shortType, fe.FuncObj.Name(), fe.PkgUnit.PkgName),
		CallSites:              callSites,
	}, discovered
}

func (e *CallExtractor) buildClosureDefinition(ct *ClosureTarget, symbolId string) (*SymbolDefinition, []TargetItem) {
	if ct == nil || ct.FuncLit == nil {
		return nil, nil
	}
	startPos := e.ctx.Fset.Position(ct.FuncLit.Pos())
	endPos := e.ctx.Fset.Position(ct.FuncLit.End())
	filePath := startPos.Filename
	startLine := startPos.Line
	endLine := endPos.Line

	cleanLines, dedentSpaces := e.extractDedentedLines(filePath, startLine, endLine)
	callSites, discovered := e.extractLinksInsideNode(
		ct.FuncLit,
		ct.FuncLit,
		ct.PkgUnit,
		filePath,
		startLine,
		endLine,
		dedentSpaces,
		symbolId,
		"",
		false,
	)

	name := fmt.Sprintf("func@%d", startLine)
	return &SymbolDefinition{
		SymbolId:               symbolId,
		Name:                   name,
		ContainingType:         ct.PkgUnit.ImportPath,
		ShortType:              "",
		ContainingTypeSymbolId: nil,
		Signature:              firstCleanLine(cleanLines, name),
		Kind:                   "Lambda",
		Modifiers:              []string{},
		ImplementedInterfaces:  []string{},
		OverridesSymbol:        nil,
		Language:               "go",
		FilePath:               e.ctx.GetRelativePath(filePath),
		StartLine:              startLine,
		EndLine:                endLine,
		Code:                   strings.Join(cleanLines, "\n"),
		Summary:                "",
		Category:               "core",
		CallSites:              callSites,
	}, discovered
}

func (e *CallExtractor) buildNamedTypeDefinition(nt *NamedTypeEntry, symbolId string) (*SymbolDefinition, []TargetItem) {
	if nt == nil || nt.TypeSpec == nil {
		return nil, nil
	}

	var spanNode ast.Node = nt.TypeSpec
	if nt.GenDecl != nil && len(nt.GenDecl.Specs) == 1 {
		spanNode = nt.GenDecl
	}

	startPos := e.ctx.Fset.Position(spanNode.Pos())
	endPos := e.ctx.Fset.Position(spanNode.End())
	filePath := startPos.Filename
	startLine := startPos.Line
	endLine := endPos.Line

	cleanLines, dedentSpaces := e.extractDedentedLines(filePath, startLine, endLine)
	callSites, discovered := e.extractLinksInsideNode(
		spanNode,
		spanNode,
		nt.PkgUnit,
		filePath,
		startLine,
		endLine,
		dedentSpaces,
		symbolId,
		symbolId,
		true,
	)

	kind := mapNamedTypeKind(nt)
	implIfaces := e.findImplementedInterfacesForType(nt)

	return &SymbolDefinition{
		SymbolId:               symbolId,
		Name:                   nt.TypeName.Name(),
		ContainingType:         nt.PkgUnit.ImportPath,
		ShortType:              "",
		ContainingTypeSymbolId: nil,
		Signature:              firstCleanLine(cleanLines, "type "+nt.TypeName.Name()),
		Kind:                   kind,
		Modifiers:              exportModifiers(nt.TypeName.Exported()),
		ImplementedInterfaces:  implIfaces,
		OverridesSymbol:        nil,
		Language:               "go",
		FilePath:               e.ctx.GetRelativePath(filePath),
		StartLine:              startLine,
		EndLine:                endLine,
		Code:                   strings.Join(cleanLines, "\n"),
		Summary:                "",
		Category:               classifyGoCategory(nt.TypeName.Name(), "", nt.PkgUnit.PkgName),
		CallSites:              callSites,
	}, discovered
}

func (e *CallExtractor) buildConstBlockDefinition(cb *ConstBlockEntry, symbolId string) (*SymbolDefinition, []TargetItem) {
	if cb == nil || cb.GenDecl == nil {
		return nil, nil
	}
	startPos := e.ctx.Fset.Position(cb.GenDecl.Pos())
	endPos := e.ctx.Fset.Position(cb.GenDecl.End())
	filePath := startPos.Filename
	startLine := startPos.Line
	endLine := endPos.Line

	cleanLines, dedentSpaces := e.extractDedentedLines(filePath, startLine, endLine)
	callSites, discovered := e.extractLinksInsideNode(
		cb.GenDecl,
		cb.GenDecl,
		cb.PkgUnit,
		filePath,
		startLine,
		endLine,
		dedentSpaces,
		symbolId,
		symbolId,
		true,
	)

	name := fmt.Sprintf("const (%s)", cb.PkgUnit.PkgName)
	return &SymbolDefinition{
		SymbolId:               symbolId,
		Name:                   name,
		ContainingType:         cb.PkgUnit.ImportPath,
		ShortType:              "",
		ContainingTypeSymbolId: nil,
		Signature:              "const (...)",
		Kind:                   "Enum",
		Modifiers:              []string{},
		ImplementedInterfaces:  []string{},
		OverridesSymbol:        nil,
		Language:               "go",
		FilePath:               e.ctx.GetRelativePath(filePath),
		StartLine:              startLine,
		EndLine:                endLine,
		Code:                   strings.Join(cleanLines, "\n"),
		Summary:                "",
		Category:               "core",
		CallSites:              callSites,
	}, discovered
}

type rawCandidate struct {
	priority int // 1=call, 2=member, 3=type
	startPos token.Pos
	endPos   token.Pos
	exprText string
	resolved *ResolvedTargets
}

func (e *CallExtractor) extractLinksInsideNode(
	rootSpan ast.Node,
	execRoot ast.Node,
	unit *PackageUnit,
	filePath string,
	startLine int,
	endLine int,
	dedentSpaces int,
	currentSymId string,
	excludeSelfTypeId string,
	allowNestedDescent bool,
) ([]CallSiteInfo, []TargetItem) {
	info := unit.TypesInfo
	if info == nil {
		return []CallSiteInfo{}, nil
	}

	goCallSet := make(map[*ast.CallExpr]bool)
	ast.Inspect(rootSpan, func(n ast.Node) bool {
		if gs, ok := n.(*ast.GoStmt); ok && gs.Call != nil {
			goCallSet[gs.Call] = true
		}
		return true
	})

	var candidates []rawCandidate
	pushCand := func(prio int, sPos, ePos token.Pos, exprStr string, res *ResolvedTargets) {
		if res == nil || len(res.Targets) == 0 || !sPos.IsValid() || !ePos.IsValid() || ePos <= sPos {
			return
		}
		candidates = append(candidates, rawCandidate{
			priority: prio,
			startPos: sPos,
			endPos:   ePos,
			exprText: compactSingleLine(exprStr),
			resolved: res,
		})
	}

	var walk func(n ast.Node)
	walk = func(n ast.Node) {
		if n == nil {
			return
		}
		if !allowNestedDescent && n != execRoot && n != rootSpan {
			// Only block FuncLit if it was registered as a deferred callback/closure!
			// Inline `go func() { ... }()`, `defer func() { ... }()`, `errgroup.Go(func() error { ... })` remain transparent!
			if fnLit, isLit := n.(*ast.FuncLit); isLit {
				if _, isDeferred := e.resolver.registeredClosures[fnLit]; isDeferred {
					return
				}
			}
		}

		switch node := n.(type) {
		case *ast.CallExpr:
			if res := e.resolver.ResolveCall(node, unit, goCallSet[node]); res != nil {
				hlStart, hlEnd := getGoCallHighlightSpan(node.Fun)
				pushCand(1, hlStart, hlEnd, e.nodeText(filePath, node.Pos(), node.End()), res)
			}
		case *ast.SendStmt:
			// Channel send `p.packetCh <- packet` -> highlight `<-` arrow and link to channel consumer worker!
			if res := e.resolver.ResolveChannelSend(node, unit, currentSymId); res != nil {
				pushCand(1, node.Arrow, node.Arrow+2, e.nodeText(filePath, node.Pos(), node.End()), res)
			}
		case *ast.AssignStmt:
			// For short variable declaration `session := s.GetSessionByID(...)`, link LHS identifier to inferred workspace struct/interface!
			if node.Tok == token.DEFINE {
				for _, lhsExpr := range node.Lhs {
					if ident, ok := lhsExpr.(*ast.Ident); ok && ident.Name != "_" {
						if defObj := info.Defs[ident]; defObj != nil {
							if typeRes := e.resolver.ResolveTypeReference(defObj.Type(), excludeSelfTypeId); typeRes != nil {
								pushCand(3, ident.Pos(), ident.End(), ident.Name, typeRes)
							}
						}
					}
				}
			}
		case *ast.Ident:
			e.inspectIdentCandidate(node, execRoot, unit, filePath, excludeSelfTypeId, pushCand)
		}

		ast.Inspect(n, func(child ast.Node) bool {
			if child == nil || child == n {
				return true
			}
			walk(child)
			return false
		})
	}

	walk(rootSpan)

	// Sort by priority (1=call > 2=member > 3=type), then startPos, then longest span
	sort.Slice(candidates, func(i, j int) bool {
		if candidates[i].priority != candidates[j].priority {
			return candidates[i].priority < candidates[j].priority
		}
		if candidates[i].startPos != candidates[j].startPos {
			return candidates[i].startPos < candidates[j].startPos
		}
		return (candidates[i].endPos - candidates[i].startPos) > (candidates[j].endPos - candidates[j].startPos)
	})

	var accepted []rawCandidate
	for _, cand := range candidates {
		overlaps := false
		for _, ex := range accepted {
			if cand.startPos < ex.endPos && ex.startPos < cand.endPos {
				overlaps = true
				break
			}
		}
		if !overlaps {
			accepted = append(accepted, cand)
		}
	}

	sort.Slice(accepted, func(i, j int) bool {
		return accepted[i].startPos < accepted[j].startPos
	})

	fileLines := e.ctx.GetFileLines(filePath)
	callSites := []CallSiteInfo{}
	var discovered []TargetItem
	seenDiscovered := make(map[string]bool)
	csSeq := 1

	for _, hit := range accepted {
		sPos := e.ctx.Fset.Position(hit.startPos)
		ePos := e.ctx.Fset.Position(hit.endPos)
		absLine := sPos.Line
		if absLine < startLine || absLine > endLine || absLine-1 >= len(fileLines) {
			continue
		}

		rawLine := fileLines[absLine-1]
		startByteCol0 := sPos.Column - 1
		endByteCol0 := len(rawLine)
		if sPos.Line == ePos.Line {
			endByteCol0 = ePos.Column - 1
		}
		if startByteCol0 < 0 {
			startByteCol0 = 0
		}
		if startByteCol0 > len(rawLine) {
			startByteCol0 = len(rawLine)
		}
		if endByteCol0 < startByteCol0 {
			endByteCol0 = startByteCol0
		}
		if endByteCol0 > len(rawLine) {
			endByteCol0 = len(rawLine)
		}

		calleeText := strings.TrimSpace(rawLine[startByteCol0:endByteCol0])
		if calleeText == "" {
			continue
		}

		expStartCol0 := utf16VisualColAfterTabs(rawLine, startByteCol0)
		expEndCol0 := utf16VisualColAfterTabs(rawLine, endByteCol0)

		relCol1 := expStartCol0 - dedentSpaces + 1
		if relCol1 < 1 {
			relCol1 = 1
		}
		relEndCol1 := expEndCol0 - dedentSpaces + 1
		if relEndCol1 <= relCol1 {
			relEndCol1 = relCol1 + 1
		}

		var targetIds []string
		seenTargetInCs := make(map[string]bool)
		for _, tItem := range hit.resolved.Targets {
			tid := e.resolver.GetSymbolId(tItem)
			if tid == "" {
				continue
			}
			if !seenTargetInCs[tid] {
				seenTargetInCs[tid] = true
				targetIds = append(targetIds, tid)
			}
			if !seenDiscovered[tid] {
				seenDiscovered[tid] = true
				discovered = append(discovered, tItem)
			}
		}

		if len(targetIds) == 0 {
			continue
		}

		callSites = append(callSites, CallSiteInfo{
			CallSiteId:        fmt.Sprintf("cs_%d", csSeq),
			LinkKind:          hit.resolved.LinkKind,
			Line:              absLine,
			RelativeLine:      absLine - startLine,
			Column:            relCol1,
			EndColumn:         relEndCol1,
			CalleeText:        calleeText,
			ExpressionText:    hit.exprText,
			DeclaredSymbol:    hit.resolved.DeclaredSymbolDisplay,
			DispatchKind:      hit.resolved.DispatchKind,
			TargetSymbolIds:   targetIds,
			TargetMemberLines: hit.resolved.TargetMemberLines,
			EdgeNote:          hit.resolved.EdgeNote,
		})
		csSeq++
	}

	return callSites, discovered
}

func (e *CallExtractor) inspectIdentCandidate(
	ident *ast.Ident,
	execRoot ast.Node,
	unit *PackageUnit,
	_ string,
	excludeSelfTypeId string,
	pushCand func(int, token.Pos, token.Pos, string, *ResolvedTargets),
) {
	info := unit.TypesInfo
	if ident == nil || ident.Name == "_" {
		return
	}

	// Skip function/type own declaration identifier
	if fd, ok := execRoot.(*ast.FuncDecl); ok && fd.Name == ident {
		return
	}
	if ts, ok := execRoot.(*ast.TypeSpec); ok && ts.Name == ident {
		return
	}

	obj := info.Uses[ident]
	if obj == nil {
		// Embedded anonymous struct field inside struct TypeSpec (`*AppSessionBase` in `type ClientSession struct { *AppSessionBase }`)
		if defObj, isDef := info.Defs[ident]; isDef {
			if vObj, ok := defObj.(*types.Var); ok && vObj.Embedded() {
				if typeRes := e.resolver.ResolveTypeReference(vObj.Type(), excludeSelfTypeId); typeRes != nil {
					pushCand(3, ident.Pos(), ident.End(), ident.Name, typeRes)
				}
			}
		}
		return
	}

	switch o := obj.(type) {
	case *types.TypeName:
		if typeRes := e.resolver.ResolveTypeReference(o.Type(), excludeSelfTypeId); typeRes != nil {
			pushCand(3, ident.Pos(), ident.End(), ident.Name, typeRes)
		}
	case *types.Func:
		// Method value or function passed by reference (direct calls already claimed priority 1 on the exact same span!)
		origFn := normalizeOriginFunc(o)
		if fe, ok := e.ctx.FuncDeclMap[origFn]; ok {
			it := TargetItem{Kind: TargetFunc, Func: fe}
			pushCand(2, ident.Pos(), ident.End(), ident.Name, &ResolvedTargets{
				LinkKind:              "member",
				DispatchKind:          "member",
				DeclaredSymbolDisplay: e.resolver.GetQualifiedDisplayName(it),
				Targets:               []TargetItem{it},
			})
		}
	case *types.Const, *types.Var:
		if memberRes := e.resolver.ResolveFieldOrConstReference(o, excludeSelfTypeId); memberRes != nil {
			pushCand(2, ident.Pos(), ident.End(), ident.Name, memberRes)
		}
	}
}

func getGoCallHighlightSpan(funExpr ast.Expr) (token.Pos, token.Pos) {
	expr := unwrapIndexExpr(funExpr)
	if sel, ok := expr.(*ast.SelectorExpr); ok {
		return sel.Sel.Pos(), sel.Sel.End()
	}
	return expr.Pos(), expr.End()
}

// ============================================================================
// 5. Formatting, Dedent & UTF-16 Column Helpers
// ============================================================================

func (e *CallExtractor) extractDedentedLines(filePath string, startLine int, endLine int) ([]string, int) {
	allLines := e.ctx.GetFileLines(filePath)
	if len(allLines) == 0 {
		return nil, 0
	}
	if startLine < 1 {
		startLine = 1
	}
	if endLine > len(allLines) {
		endLine = len(allLines)
	}

	var rawSlice []string
	for i := startLine - 1; i <= endLine-1; i++ {
		rawSlice = append(rawSlice, allLines[i])
	}

	minIndent := 1 << 30
	for _, line := range rawSlice {
		expanded := strings.ReplaceAll(line, "\t", "    ")
		if strings.TrimSpace(expanded) == "" {
			continue
		}
		spaces := 0
		for spaces < len(expanded) && expanded[spaces] == ' ' {
			spaces++
		}
		if spaces < minIndent {
			minIndent = spaces
		}
	}
	if minIndent == 1<<30 {
		minIndent = 0
	}

	clean := make([]string, len(rawSlice))
	for idx, line := range rawSlice {
		expanded := strings.ReplaceAll(line, "\t", "    ")
		if strings.TrimSpace(expanded) == "" {
			clean[idx] = ""
		} else if len(expanded) >= minIndent {
			clean[idx] = expanded[minIndent:]
		} else {
			clean[idx] = strings.TrimLeft(expanded, " ")
		}
	}
	return clean, minIndent
}

// utf16VisualColAfterTabs converts a UTF-8 byte offset within rawLine into a 0-based UTF-16 visual column
// after expanding '\t' to 4 spaces (matching JavaScript String.prototype.slice in viewer-template.html).
func utf16VisualColAfterTabs(rawLine string, byteOffset int) int {
	if byteOffset > len(rawLine) {
		byteOffset = len(rawLine)
	}
	prefix := rawLine[:byteOffset]
	col := 0
	for _, r := range prefix {
		if r == '\t' {
			col += 4
		} else {
			n := utf16.RuneLen(r)
			if n < 0 {
				n = 1
			}
			col += n
		}
	}
	return col
}

func (e *CallExtractor) nodeText(filePath string, startPos, endPos token.Pos) string {
	s := e.ctx.Fset.Position(startPos)
	end := e.ctx.Fset.Position(endPos)
	lines := e.ctx.GetFileLines(filePath)
	if s.Line < 1 || s.Line > len(lines) {
		return ""
	}
	if s.Line == end.Line {
		line := lines[s.Line-1]
		sc := clampInt(s.Column-1, 0, len(line))
		ec := clampInt(end.Column-1, sc, len(line))
		return line[sc:ec]
	}
	return lines[s.Line-1][clampInt(s.Column-1, 0, len(lines[s.Line-1])):]
}

func clampInt(v, lo, hi int) int {
	if v < lo {
		return lo
	}
	if v > hi {
		return hi
	}
	return v
}

func compactSingleLine(s string) string {
	parts := strings.Fields(s)
	joined := strings.Join(parts, " ")
	if len(joined) > 120 {
		return joined[:117] + "..."
	}
	return joined
}

func firstCleanLine(lines []string, fallback string) string {
	if len(lines) == 0 {
		return fallback
	}
	first := strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(lines[0]), "{"))
	if first == "" {
		return fallback
	}
	return first
}

func (e *CallExtractor) buildFuncSignature(fe *FuncEntry) string {
	pos := e.ctx.Fset.Position(fe.FuncDecl.Pos())
	lines := e.ctx.GetFileLines(pos.Filename)
	if pos.Line >= 1 && pos.Line <= len(lines) {
		first := strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(lines[pos.Line-1]), "{"))
		if first != "" {
			return first
		}
	}
	return fe.FuncObj.String()
}

func (e *CallExtractor) findImplementedInterfacesForMethod(fe *FuncEntry) []string {
	sig, ok := fe.FuncObj.Type().(*types.Signature)
	if !ok || sig.Recv() == nil {
		return []string{}
	}
	recvTn := unwrapNamedTypeName(sig.Recv().Type())
	if recvTn == nil {
		return []string{}
	}
	ntEntry, ok := e.ctx.TypeSpecMap[recvTn]
	if !ok || ntEntry.Named == nil {
		return []string{}
	}

	var labels []string
	ptrType := types.NewPointer(ntEntry.Named)
	mName := fe.FuncObj.Name()

	for _, cand := range e.ctx.AllNamedTypes {
		if !cand.IsIface || cand.IfaceType == nil || cand.IfaceType.NumMethods() == 0 {
			continue
		}
		if !types.Implements(ntEntry.Named, cand.IfaceType) && !types.Implements(ptrType, cand.IfaceType) {
			continue
		}
		for i := 0; i < cand.IfaceType.NumMethods(); i++ {
			if cand.IfaceType.Method(i).Name() == mName {
				labels = append(labels, cand.TypeName.Name()+"."+mName)
				break
			}
		}
	}
	if labels == nil {
		return []string{}
	}
	sort.Strings(labels)
	return labels
}

func (e *CallExtractor) findImplementedInterfacesForType(nt *NamedTypeEntry) []string {
	if nt.IsIface || nt.Named == nil {
		return []string{}
	}
	var labels []string
	ptrType := types.NewPointer(nt.Named)
	for _, cand := range e.ctx.AllNamedTypes {
		if !cand.IsIface || cand.IfaceType == nil || cand.IfaceType.NumMethods() == 0 {
			continue
		}
		if types.Implements(nt.Named, cand.IfaceType) || types.Implements(ptrType, cand.IfaceType) {
			labels = append(labels, cand.TypeName.Name())
		}
	}
	if labels == nil {
		return []string{}
	}
	sort.Strings(labels)
	return labels
}

func mapNamedTypeKind(nt *NamedTypeEntry) string {
	if nt.IsIface {
		return "Interface"
	}
	if _, isStruct := nt.TypeName.Type().Underlying().(*types.Struct); isStruct {
		return "Struct"
	}
	return "TypeAlias"
}

func isTypeDefinitionKind(kind string) bool {
	switch kind {
	case "Class", "Struct", "Enum", "Interface", "Record", "TypeAlias", "Namespace":
		return true
	}
	return false
}

func exportModifiers(exported bool) []string {
	if exported {
		return []string{"public"}
	}
	return []string{"private"}
}

func classifyGoCategory(typeName, memberName, pkgName string) string {
	combined := strings.ToLower(typeName + "." + memberName + "." + pkgName)
	if strings.Contains(combined, "log") {
		return "logger"
	}
	if strings.HasSuffix(strings.ToLower(typeName), "handler") || strings.HasSuffix(strings.ToLower(memberName), "handler") {
		return "handler"
	}
	if strings.Contains(pkgName, "util") || strings.HasSuffix(strings.ToLower(typeName), "helper") {
		return "utility"
	}
	return "core"
}

func matchesQuery(shortName, qualShort, fullName, query string) bool {
	if query == "" || query == "*" {
		return true
	}
	tokens := strings.FieldsFunc(strings.ToLower(query), func(r rune) bool {
		return r == ' ' || r == '.' || r == '/'
	})
	sLower := strings.ToLower(shortName)
	qLower := strings.ToLower(qualShort)
	fLower := strings.ToLower(fullName)

	for _, tok := range tokens {
		if !strings.Contains(sLower, tok) && !strings.Contains(qLower, tok) && !strings.Contains(fLower, tok) {
			return false
		}
	}
	return true
}

func scoreSearchMatch(item SearchMatchItem, query string) int {
	q := strings.ToLower(strings.TrimSpace(query))
	n := strings.ToLower(item.Name)
	f := strings.ToLower(item.FullName)
	if n == q || f == q {
		return 0
	}
	if strings.HasSuffix(f, "."+q) {
		return 1
	}
	if strings.HasPrefix(n, q) {
		return 2
	}
	return 3
}

func (e *CallExtractor) buildDefaultTitle(roots []TargetItem, defs map[string]SymbolDefinition) string {
	var names []string
	for _, r := range roots {
		id := e.resolver.GetSymbolId(r)
		if d, ok := defs[id]; ok {
			if d.ShortType != "" {
				names = append(names, d.ShortType+"."+d.Name)
			} else {
				names = append(names, d.Name)
			}
		} else {
			names = append(names, e.resolver.GetQualifiedDisplayName(r))
		}
	}
	return strings.Join(names, ", ") + " 호출 흐름"
}
