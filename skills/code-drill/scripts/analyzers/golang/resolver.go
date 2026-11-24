package main

import (
	"fmt"
	"go/ast"
	"go/token"
	"go/types"
	"sort"
)

// TargetItem represents a buildable definition unit in Go:
// - FuncEntry (*FuncEntry): top-level function or receiver method
// - ClosureItem (*ClosureTarget): anonymous FuncLit registered as a callback
// - NamedTypeEntry (*NamedTypeEntry): struct, interface, or defined type
// - ConstBlockEntry (*ConstBlockEntry): const (...) enum-style group
type TargetKind int

const (
	TargetFunc TargetKind = iota
	TargetClosure
	TargetNamedType
	TargetConstBlock
)

type ClosureTarget struct {
	FuncLit *ast.FuncLit
	PkgUnit *PackageUnit
}

type TargetItem struct {
	Kind       TargetKind
	Func       *FuncEntry
	Closure    *ClosureTarget
	NamedType  *NamedTypeEntry
	ConstBlock *ConstBlockEntry
}

type ResolvedTargets struct {
	LinkKind              string
	DispatchKind          string
	DeclaredSymbolDisplay string
	Targets               []TargetItem
	TargetMemberLines     map[string]int
	EdgeNote              string
}

type SymbolResolver struct {
	ctx *WorkspaceContext

	// carrierKey -> map[symbolId]TargetItem
	delegateDirectTargets map[string]map[string]TargetItem
	// carrierKey -> set of downstream carrierKeys
	delegateFlowLinks map[string]map[string]bool
	// FuncLit pointer -> true if registered as a deferred callback/closure
	registeredClosures map[*ast.FuncLit]*ClosureTarget
	// channel carrierKey -> consumer functions reading from that channel (`<-ch` or `for range ch`)
	channelConsumers map[string]map[string]TargetItem
}

func NewSymbolResolver(ctx *WorkspaceContext) *SymbolResolver {
	r := &SymbolResolver{
		ctx:                   ctx,
		delegateDirectTargets: make(map[string]map[string]TargetItem),
		delegateFlowLinks:     make(map[string]map[string]bool),
		registeredClosures:    make(map[*ast.FuncLit]*ClosureTarget),
		channelConsumers:      make(map[string]map[string]TargetItem),
	}
	r.buildDelegateAndChannelIndex()
	return r
}

func (r *SymbolResolver) GetSymbolId(item TargetItem) string {
	switch item.Kind {
	case TargetFunc:
		if item.Func == nil {
			return ""
		}
		pos := r.ctx.Fset.Position(item.Func.FuncDecl.Pos())
		rel := r.ctx.GetRelativePath(pos.Filename)
		qual := r.GetQualifiedDisplayName(item)
		return fmt.Sprintf("go:%s#%s@L%d", rel, qual, pos.Line)
	case TargetClosure:
		if item.Closure == nil {
			return ""
		}
		pos := r.ctx.Fset.Position(item.Closure.FuncLit.Pos())
		rel := r.ctx.GetRelativePath(pos.Filename)
		return fmt.Sprintf("go:%s#func@L%d", rel, pos.Line)
	case TargetNamedType:
		if item.NamedType == nil {
			return ""
		}
		pos := r.ctx.Fset.Position(item.NamedType.TypeSpec.Pos())
		rel := r.ctx.GetRelativePath(pos.Filename)
		return fmt.Sprintf("go:%s#%s@L%d", rel, item.NamedType.TypeName.Name(), pos.Line)
	case TargetConstBlock:
		if item.ConstBlock == nil {
			return ""
		}
		pos := r.ctx.Fset.Position(item.ConstBlock.GenDecl.Pos())
		rel := r.ctx.GetRelativePath(pos.Filename)
		return fmt.Sprintf("go:%s#const@L%d", rel, pos.Line)
	}
	return ""
}

func (r *SymbolResolver) GetShortContainerName(item TargetItem) string {
	if item.Kind == TargetFunc && item.Func != nil {
		sig, ok := item.Func.FuncObj.Type().(*types.Signature)
		if ok && sig.Recv() != nil {
			if tn := unwrapNamedTypeName(sig.Recv().Type()); tn != nil {
				return tn.Name()
			}
		}
		// Package name when not in `main`? Keep empty for top-level functions or use package name if helpful;
		// matching TypeScript convention: receiver struct is ShortType, top-level function has ShortType="" (or package in ContainingType).
		return ""
	}
	return ""
}

func (r *SymbolResolver) GetDisplayName(item TargetItem) string {
	switch item.Kind {
	case TargetFunc:
		if item.Func != nil {
			return item.Func.FuncObj.Name()
		}
	case TargetClosure:
		if item.Closure != nil {
			pos := r.ctx.Fset.Position(item.Closure.FuncLit.Pos())
			return fmt.Sprintf("func@%d", pos.Line)
		}
	case TargetNamedType:
		if item.NamedType != nil {
			return item.NamedType.TypeName.Name()
		}
	case TargetConstBlock:
		if item.ConstBlock != nil {
			pos := r.ctx.Fset.Position(item.ConstBlock.GenDecl.Pos())
			return fmt.Sprintf("const@L%d", pos.Line)
		}
	}
	return "symbol"
}

func (r *SymbolResolver) GetQualifiedDisplayName(item TargetItem) string {
	shortType := r.GetShortContainerName(item)
	name := r.GetDisplayName(item)
	if shortType != "" {
		return shortType + "." + name
	}
	return name
}

func unwrapNamedTypeName(t types.Type) *types.TypeName {
	if t == nil {
		return nil
	}
	if ptr, ok := t.(*types.Pointer); ok {
		t = ptr.Elem()
	}
	if named, ok := t.(*types.Named); ok {
		return named.Obj()
	}
	return nil
}

func normalizeOriginFunc(fn *types.Func) *types.Func {
	if fn == nil {
		return nil
	}
	if orig := fn.Origin(); orig != nil {
		return orig
	}
	return fn
}

func normalizeOriginVar(v *types.Var) *types.Var {
	if v == nil {
		return nil
	}
	if orig := v.Origin(); orig != nil {
		return orig
	}
	return v
}

// ============================================================================
// 1. First-Class Function, Composite Literal, Map & Channel Flow Indexing
// ============================================================================

func (r *SymbolResolver) getCarrierKey(obj types.Object) string {
	if obj == nil {
		return ""
	}
	if v, ok := obj.(*types.Var); ok {
		obj = normalizeOriginVar(v)
	}
	if !r.ctx.IsInWorkspaceObj(obj) {
		return ""
	}
	pos := r.ctx.Fset.Position(obj.Pos())
	return fmt.Sprintf("%s:%d|%s", r.ctx.GetRelativePath(pos.Filename), pos.Offset, obj.Name())
}

func (r *SymbolResolver) extractCarrierObj(expr ast.Expr, info *types.Info) types.Object {
	expr = unwrapParens(expr)
	if expr == nil || info == nil {
		return nil
	}
	switch e := expr.(type) {
	case *ast.IndexExpr:
		return r.extractCarrierObj(e.X, info)
	case *ast.SelectorExpr:
		if sel, ok := info.Selections[e]; ok {
			return sel.Obj()
		}
		return info.Uses[e.Sel]
	case *ast.Ident:
		if u := info.Uses[e]; u != nil {
			return u
		}
		return info.Defs[e]
	}
	return nil
}

func unwrapParens(expr ast.Expr) ast.Expr {
	for {
		p, ok := expr.(*ast.ParenExpr)
		if !ok {
			return expr
		}
		expr = p.X
	}
}

func (r *SymbolResolver) buildDelegateAndChannelIndex() {
	for _, unit := range r.ctx.PackagesOrdered {
		info := unit.TypesInfo
		if info == nil {
			continue
		}

		for _, af := range unit.ASTFiles {
			// Walk top-level declarations so we also know enclosing FuncDecl for channel consumers!
			for _, decl := range af.Decls {
				switch d := decl.(type) {
				case *ast.GenDecl:
					ast.Inspect(d, func(n ast.Node) bool {
						if vs, ok := n.(*ast.ValueSpec); ok {
							for i, ident := range vs.Names {
								if i < len(vs.Values) {
									lhsObj := info.Defs[ident]
									r.registerRhsBinding(r.getCarrierKey(lhsObj), vs.Values[i], unit)
								}
							}
						}
						r.inspectExprBindings(n, unit, nil)
						return true
					})
				case *ast.FuncDecl:
					fnObj, _ := info.Defs[d.Name].(*types.Func)
					enclosingEntry := r.ctx.FuncDeclMap[normalizeOriginFunc(fnObj)]
					ast.Inspect(d, func(n ast.Node) bool {
						r.inspectStmtAndExprBindings(n, unit, enclosingEntry)
						return true
					})
				}
			}
		}
	}

	// Propagate delegate targets up to 6 hops (arg -> param -> struct literal field -> method call)
	for hop := 0; hop < 6; hop++ {
		changed := false
		for srcKey, dstKeys := range r.delegateFlowLinks {
			srcSet := r.delegateDirectTargets[srcKey]
			if len(srcSet) == 0 {
				continue
			}
			for dstKey := range dstKeys {
				dstSet := r.delegateDirectTargets[dstKey]
				if dstSet == nil {
					dstSet = make(map[string]TargetItem)
					r.delegateDirectTargets[dstKey] = dstSet
				}
				for symId, item := range srcSet {
					if _, exists := dstSet[symId]; !exists {
						dstSet[symId] = item
						changed = true
					}
				}
			}
		}
		if !changed {
			break
		}
	}
}

func (r *SymbolResolver) inspectStmtAndExprBindings(n ast.Node, unit *PackageUnit, enclosingFn *FuncEntry) {
	info := unit.TypesInfo
	switch node := n.(type) {
	case *ast.AssignStmt:
		// Handle comma-ok map lookup: `handler, ok := p.handlerMap[id]`
		if len(node.Lhs) == 2 && len(node.Rhs) == 1 {
			if idxExpr, ok := unwrapParens(node.Rhs[0]).(*ast.IndexExpr); ok {
				mapCarrier := r.getCarrierKey(r.extractCarrierObj(idxExpr.X, info))
				lhsCarrier := r.getCarrierKey(r.extractCarrierObj(node.Lhs[0], info))
				if mapCarrier != "" && lhsCarrier != "" {
					r.addCarrierLink(mapCarrier, lhsCarrier)
				}
			}
			// Handle comma-ok channel receive: `pkt, ok := <-p.packetCh`
			if unExpr, ok := unwrapParens(node.Rhs[0]).(*ast.UnaryExpr); ok && unExpr.Op == token.ARROW {
				r.registerChannelConsumer(unExpr.X, info, enclosingFn)
			}
		}
		for i := 0; i < len(node.Lhs) && i < len(node.Rhs); i++ {
			lhsKey := r.getCarrierKey(r.extractCarrierObj(node.Lhs[i], info))
			if lhsKey != "" {
				r.registerRhsBinding(lhsKey, node.Rhs[i], unit)
			}
		}
	case *ast.ValueSpec:
		for i, ident := range node.Names {
			if i < len(node.Values) {
				lhsKey := r.getCarrierKey(info.Defs[ident])
				if lhsKey != "" {
					r.registerRhsBinding(lhsKey, node.Values[i], unit)
				}
			}
		}
	case *ast.RangeStmt:
		// `for pkt := range p.packetCh { ... }` -> register enclosingFn as consumer of `p.packetCh`!
		if tv, ok := info.Types[node.X]; ok && tv.Type != nil {
			if _, isChan := tv.Type.Underlying().(*types.Chan); isChan {
				r.registerChannelConsumer(node.X, info, enclosingFn)
			}
		}
	case *ast.UnaryExpr:
		// `<-p.packetCh` -> register enclosingFn as consumer of `p.packetCh`!
		if node.Op == token.ARROW {
			r.registerChannelConsumer(node.X, info, enclosingFn)
		}
	default:
		r.inspectExprBindings(n, unit, enclosingFn)
	}
}

func (r *SymbolResolver) inspectExprBindings(n ast.Node, unit *PackageUnit, _ *FuncEntry) {
	info := unit.TypesInfo
	switch node := n.(type) {
	case *ast.CallExpr:
		if len(node.Args) == 0 {
			return
		}
		fnObj := r.extractCalledFuncObj(node, info)
		if fnObj != nil {
			origFn := normalizeOriginFunc(fnObj)
			if fe, ok := r.ctx.FuncDeclMap[origFn]; ok && fe.FuncDecl.Type.Params != nil {
				paramObjs := r.collectParamVarObjects(fe.FuncDecl.Type.Params, fe.PkgUnit.TypesInfo)
				for i := 0; i < len(node.Args) && i < len(paramObjs); i++ {
					pKey := r.getCarrierKey(paramObjs[i])
					if pKey != "" {
						r.registerRhsBinding(pKey, node.Args[i], unit)
					}
				}
			}
		}
	case *ast.CompositeLit:
		// Struct composite literal: `&LoginPacketHandler{ sendFunc: sendFunc }` or `&LoginPacketHandler{ sendFunc }`
		tv, ok := info.Types[node]
		if !ok || tv.Type == nil {
			return
		}
		st, isStruct := tv.Type.Underlying().(*types.Struct)
		if !isStruct || len(node.Elts) == 0 {
			return
		}

		for idx, elt := range node.Elts {
			if kv, isKV := elt.(*ast.KeyValueExpr); isKV {
				if keyIdent, ok := kv.Key.(*ast.Ident); ok {
					fieldObj := info.Uses[keyIdent]
					if fieldObj == nil {
						fieldObj = findStructFieldByName(st, keyIdent.Name)
					}
					fKey := r.getCarrierKey(fieldObj)
					if fKey != "" {
						r.registerRhsBinding(fKey, kv.Value, unit)
					}
				}
			} else if idx < st.NumFields() {
				fKey := r.getCarrierKey(st.Field(idx))
				if fKey != "" {
					r.registerRhsBinding(fKey, elt, unit)
				}
			}
		}
	}
}

func findStructFieldByName(st *types.Struct, name string) *types.Var {
	for i := 0; i < st.NumFields(); i++ {
		f := st.Field(i)
		if f.Name() == name {
			return f
		}
	}
	return nil
}

func (r *SymbolResolver) collectParamVarObjects(fl *ast.FieldList, info *types.Info) []*types.Var {
	var out []*types.Var
	if fl == nil || info == nil {
		return out
	}
	for _, field := range fl.List {
		for _, nameIdent := range field.Names {
			if v, ok := info.Defs[nameIdent].(*types.Var); ok {
				out = append(out, v)
			}
		}
	}
	return out
}

func (r *SymbolResolver) registerChannelConsumer(chanExpr ast.Expr, info *types.Info, enclosingFn *FuncEntry) {
	if enclosingFn == nil {
		return
	}
	chKey := r.getCarrierKey(r.extractCarrierObj(chanExpr, info))
	if chKey == "" {
		return
	}
	set := r.channelConsumers[chKey]
	if set == nil {
		set = make(map[string]TargetItem)
		r.channelConsumers[chKey] = set
	}
	item := TargetItem{Kind: TargetFunc, Func: enclosingFn}
	symId := r.GetSymbolId(item)
	if symId != "" {
		set[symId] = item
	}
}

func (r *SymbolResolver) registerRhsBinding(lhsKey string, rawRhs ast.Expr, unit *PackageUnit) {
	if lhsKey == "" || rawRhs == nil {
		return
	}
	rhs := unwrapParens(rawRhs)
	info := unit.TypesInfo

	// 1. Anonymous closure `func(...) { ... }`
	if fnLit, ok := rhs.(*ast.FuncLit); ok {
		if forwarded := r.tryUnwrapForwardingFuncLit(fnLit, info); len(forwarded) > 0 {
			for _, t := range forwarded {
				r.addDirectDelegateTarget(lhsKey, t)
			}
			return
		}
		ct := &ClosureTarget{FuncLit: fnLit, PkgUnit: unit}
		r.registeredClosures[fnLit] = ct
		r.addDirectDelegateTarget(lhsKey, TargetItem{Kind: TargetClosure, Closure: ct})
		return
	}

	// 2. Function or Method Value reference (`s.SendData`, `SendPacket`)
	if fnObj := r.extractReferencedFuncObj(rhs, info); fnObj != nil {
		origFn := normalizeOriginFunc(fnObj)
		if fe, ok := r.ctx.FuncDeclMap[origFn]; ok {
			r.addDirectDelegateTarget(lhsKey, TargetItem{Kind: TargetFunc, Func: fe})
			return
		}
	}

	// 3. Carrier-to-carrier propagation
	rhsKey := r.getCarrierKey(r.extractCarrierObj(rhs, info))
	if rhsKey != "" && rhsKey != lhsKey {
		r.addCarrierLink(rhsKey, lhsKey)
	}
}

func (r *SymbolResolver) tryUnwrapForwardingFuncLit(fnLit *ast.FuncLit, info *types.Info) []TargetItem {
	if fnLit.Body == nil || len(fnLit.Body.List) != 1 {
		return nil
	}
	var callExpr *ast.CallExpr
	switch stmt := fnLit.Body.List[0].(type) {
	case *ast.ReturnStmt:
		if len(stmt.Results) == 1 {
			callExpr, _ = unwrapParens(stmt.Results[0]).(*ast.CallExpr)
		}
	case *ast.ExprStmt:
		callExpr, _ = unwrapParens(stmt.X).(*ast.CallExpr)
	}
	if callExpr == nil {
		return nil
	}
	if fnObj := r.extractCalledFuncObj(callExpr, info); fnObj != nil {
		orig := normalizeOriginFunc(fnObj)
		if fe, ok := r.ctx.FuncDeclMap[orig]; ok {
			return []TargetItem{{Kind: TargetFunc, Func: fe}}
		}
	}
	return nil
}

func (r *SymbolResolver) addDirectDelegateTarget(carrierKey string, item TargetItem) {
	symId := r.GetSymbolId(item)
	if symId == "" {
		return
	}
	set := r.delegateDirectTargets[carrierKey]
	if set == nil {
		set = make(map[string]TargetItem)
		r.delegateDirectTargets[carrierKey] = set
	}
	set[symId] = item
}

func (r *SymbolResolver) addCarrierLink(fromKey, toKey string) {
	if fromKey == "" || toKey == "" || fromKey == toKey {
		return
	}
	set := r.delegateFlowLinks[fromKey]
	if set == nil {
		set = make(map[string]bool)
		r.delegateFlowLinks[fromKey] = set
	}
	set[toKey] = true
}

// ============================================================================
// 2. Call, Implicit Interface & Channel Dispatch Resolution
// ============================================================================

func (r *SymbolResolver) extractCalledFuncObj(call *ast.CallExpr, info *types.Info) *types.Func {
	return r.extractReferencedFuncObj(call.Fun, info)
}

func (r *SymbolResolver) extractReferencedFuncObj(funExpr ast.Expr, info *types.Info) *types.Func {
	if info == nil || funExpr == nil {
		return nil
	}
	expr := unwrapParens(funExpr)

	// Unwrap Go generic instantiation `foo[T]` or `foo[T1, T2]`
	switch idx := expr.(type) {
	case *ast.IndexExpr:
		if fn := r.extractReferencedFuncObj(idx.X, info); fn != nil {
			return fn
		}
	case *ast.IndexListExpr:
		if fn := r.extractReferencedFuncObj(idx.X, info); fn != nil {
			return fn
		}
	}

	switch e := expr.(type) {
	case *ast.SelectorExpr:
		if sel, ok := info.Selections[e]; ok {
			if fn, ok := sel.Obj().(*types.Func); ok {
				return fn
			}
		}
		if u, ok := info.Uses[e.Sel].(*types.Func); ok {
			return u
		}
	case *ast.Ident:
		if u, ok := info.Uses[e].(*types.Func); ok {
			return u
		}
	}
	return nil
}

func (r *SymbolResolver) ResolveCall(call *ast.CallExpr, unit *PackageUnit, isGoStmt bool) *ResolvedTargets {
	info := unit.TypesInfo
	if info == nil {
		return nil
	}
	funExpr := unwrapParens(call.Fun)

	// Guard against type conversions `PacketID(val)` or `[]byte(str)` — `info.Types[funExpr].IsType()` is true!
	if tv, ok := info.Types[funExpr]; ok && tv.IsType() {
		return nil
	}

	edgeNote := ""
	if isGoStmt {
		edgeNote = "goroutine"
	}

	// 1. Check if calling a function-typed variable / struct field / map entry (`s.sendFunc(...)`, `RoomNetSendFunc(...)`)
	carrierObj := r.extractCarrierObj(funExpr, info)
	if carrierObj != nil {
		if _, isVar := carrierObj.(*types.Var); isVar {
			cKey := r.getCarrierKey(carrierObj)
			if targetsMap := r.delegateDirectTargets[cKey]; len(targetsMap) > 0 {
				ordered := r.sortTargetItems(mapValues(targetsMap))
				return &ResolvedTargets{
					LinkKind:              "call",
					DispatchKind:          "delegate",
					DeclaredSymbolDisplay: r.formatVarCarrierLabel(carrierObj, funExpr),
					Targets:               ordered,
					EdgeNote:              edgeNote,
				}
			}
		}
	}

	// 2. Resolve function or method symbol
	fnObj := r.extractCalledFuncObj(call, info)
	if fnObj == nil {
		return nil
	}
	origFn := normalizeOriginFunc(fnObj)

	// 2a. Check if this is an Interface Method invocation!
	var recvInterface *types.Interface
	var ifaceDisplayName string

	if selExpr, ok := unwrapIndexExpr(funExpr).(*ast.SelectorExpr); ok {
		if sel, hasSel := info.Selections[selExpr]; hasSel {
			recvType := sel.Recv()
			if ptr, isPtr := recvType.(*types.Pointer); isPtr {
				recvType = ptr.Elem()
			}
			if iface, isIface := recvType.Underlying().(*types.Interface); isIface {
				recvInterface = iface
				if tn := unwrapNamedTypeName(recvType); tn != nil {
					ifaceDisplayName = tn.Name() + "." + origFn.Name()
				} else {
					ifaceDisplayName = origFn.Name()
				}
			}
		}
	}
	if recvInterface == nil {
		if sig, ok := origFn.Type().(*types.Signature); ok && sig.Recv() != nil {
			rt := sig.Recv().Type()
			if iface, isIface := rt.Underlying().(*types.Interface); isIface {
				recvInterface = iface
				if tn := unwrapNamedTypeName(rt); tn != nil {
					ifaceDisplayName = tn.Name() + "." + origFn.Name()
				} else {
					ifaceDisplayName = origFn.Name()
				}
			}
		}
	}

	if recvInterface != nil {
		impls := r.FindInterfaceMethodImplementations(recvInterface, origFn.Name())
		if len(impls) == 0 {
			return nil
		}
		return &ResolvedTargets{
			LinkKind:              "call",
			DispatchKind:          "interface",
			DeclaredSymbolDisplay: ifaceDisplayName,
			Targets:               impls,
			EdgeNote:              edgeNote,
		}
	}

	// 2b. Concrete workspace function or struct receiver method (including embedded struct promoted methods!)
	if fe, ok := r.ctx.FuncDeclMap[origFn]; ok {
		item := TargetItem{Kind: TargetFunc, Func: fe}
		return &ResolvedTargets{
			LinkKind:              "call",
			DispatchKind:          "direct",
			DeclaredSymbolDisplay: r.GetQualifiedDisplayName(item),
			Targets:               []TargetItem{item},
			EdgeNote:              edgeNote,
		}
	}

	return nil
}

func (r *SymbolResolver) ResolveChannelSend(sendStmt *ast.SendStmt, unit *PackageUnit, currentEnclosingId string) *ResolvedTargets {
	info := unit.TypesInfo
	if info == nil {
		return nil
	}
	chObj := r.extractCarrierObj(sendStmt.Chan, info)
	chKey := r.getCarrierKey(chObj)
	if chKey == "" {
		return nil
	}
	consumersMap := r.channelConsumers[chKey]
	if len(consumersMap) == 0 {
		return nil
	}

	var filtered []TargetItem
	for symId, item := range consumersMap {
		if symId != currentEnclosingId {
			filtered = append(filtered, item)
		}
	}
	if len(filtered) == 0 {
		return nil
	}

	label := "chan"
	if chObj != nil {
		label = fmt.Sprintf("chan %s", chObj.Name())
	}

	return &ResolvedTargets{
		LinkKind:              "call",
		DispatchKind:          "indirect",
		DeclaredSymbolDisplay: label,
		Targets:               r.sortTargetItems(filtered),
		EdgeNote:              "채널 비동기 소비",
	}
}

func (r *SymbolResolver) FindInterfaceMethodImplementations(iface *types.Interface, methodName string) []TargetItem {
	if iface == nil || iface.NumMethods() == 0 {
		return nil
	}

	seen := make(map[string]bool)
	var results []TargetItem

	for _, entry := range r.ctx.AllNamedTypes {
		if entry.IsIface || entry.Named == nil {
			continue
		}

		ptrType := types.NewPointer(entry.Named)
		if !types.Implements(entry.Named, iface) && !types.Implements(ptrType, iface) {
			continue
		}

		obj, _, _ := types.LookupFieldOrMethod(ptrType, true, entry.PkgUnit.TypesPkg, methodName)
		fnObj, ok := obj.(*types.Func)
		if !ok {
			continue
		}
		origFn := normalizeOriginFunc(fnObj)
		fe, ok := r.ctx.FuncDeclMap[origFn]
		if !ok {
			continue
		}

		item := TargetItem{Kind: TargetFunc, Func: fe}
		symId := r.GetSymbolId(item)
		if symId != "" && !seen[symId] {
			seen[symId] = true
			results = append(results, item)
		}
	}

	return r.sortTargetItems(results)
}

func (r *SymbolResolver) FindConcreteTypesImplementingInterface(iface *types.Interface) []*NamedTypeEntry {
	if iface == nil || iface.NumMethods() == 0 {
		return nil
	}
	var out []*NamedTypeEntry
	for _, entry := range r.ctx.AllNamedTypes {
		if entry.IsIface || entry.Named == nil {
			continue
		}
		if types.Implements(entry.Named, iface) || types.Implements(types.NewPointer(entry.Named), iface) {
			out = append(out, entry)
		}
	}
	sort.Slice(out, func(i, j int) bool {
		return out[i].TypeName.Name() < out[j].TypeName.Name()
	})
	return out
}

// ============================================================================
// 3. Local Type, Struct Field & Constant Resolution (`type` & `member`)
// ============================================================================

func (r *SymbolResolver) ResolveTypeReference(rawType types.Type, excludeSelfId string) *ResolvedTargets {
	entries := r.unwrapToWorkspaceNamedTypes(rawType)
	if len(entries) == 0 {
		return nil
	}

	var targets []TargetItem
	seen := make(map[string]bool)
	anyInterface := false
	declaredLabel := entries[0].TypeName.Name()

	addTypeEntry := func(e *NamedTypeEntry) {
		item := TargetItem{Kind: TargetNamedType, NamedType: e}
		id := r.GetSymbolId(item)
		if id != "" && id != excludeSelfId && !seen[id] {
			seen[id] = true
			targets = append(targets, item)
		}
	}

	for _, e := range entries {
		if e.IsIface && e.IfaceType != nil {
			anyInterface = true
			impls := r.FindConcreteTypesImplementingInterface(e.IfaceType)
			if len(impls) > 0 {
				for _, impl := range impls {
					addTypeEntry(impl)
				}
			} else {
				addTypeEntry(e)
			}
		} else {
			addTypeEntry(e)
		}
	}

	if len(targets) == 0 {
		return nil
	}

	dispatchKind := "type"
	if anyInterface {
		dispatchKind = "interface"
	}

	return &ResolvedTargets{
		LinkKind:              "type",
		DispatchKind:          dispatchKind,
		DeclaredSymbolDisplay: declaredLabel,
		Targets:               targets,
	}
}

func (r *SymbolResolver) ResolveFieldOrConstReference(obj types.Object, excludeSelfId string) *ResolvedTargets {
	if obj == nil || !r.ctx.IsInWorkspaceObj(obj) {
		return nil
	}

	var targets []TargetItem
	seen := make(map[string]bool)
	lineHints := make(map[string]int)
	isPoly := false

	addTarget := func(item TargetItem, memberLine int) {
		id := r.GetSymbolId(item)
		if id == "" {
			return
		}
		if memberLine > 0 {
			lineHints[id] = memberLine
		}
		if id != excludeSelfId && !seen[id] {
			seen[id] = true
			targets = append(targets, item)
		}
	}

	// Case 1: Constant (`iota` / typed or untyped package constant)
	if cObj, ok := obj.(*types.Const); ok {
		// If constant has a local defined type (e.g. `type PacketID uint16`), include that type + const block!
		if typeRes := r.ResolveTypeReference(cObj.Type(), excludeSelfId); typeRes != nil {
			for _, t := range typeRes.Targets {
				addTarget(t, 0)
			}
		}
		if cb, exists := r.ctx.ConstDeclMap[cObj]; exists {
			ln := r.ctx.Fset.Position(cObj.Pos()).Line
			addTarget(TargetItem{Kind: TargetConstBlock, ConstBlock: cb}, ln)
		}
		if len(targets) == 0 {
			return nil
		}
		return &ResolvedTargets{
			LinkKind:              "member",
			DispatchKind:          "member",
			DeclaredSymbolDisplay: cObj.Name(),
			Targets:               targets,
			TargetMemberLines:     nonEmptyMap(lineHints),
		}
	}

	// Case 2: Struct Field (`*types.Var` with `IsField() == true`) or Package-level Variable
	if vObj, ok := obj.(*types.Var); ok {
		origVar := normalizeOriginVar(vObj)
		if typeRes := r.ResolveTypeReference(origVar.Type(), excludeSelfId); typeRes != nil {
			if typeRes.DispatchKind == "interface" {
				isPoly = true
			}
			for _, t := range typeRes.Targets {
				addTarget(t, 0)
			}
		}

		if origVar.IsField() {
			if enclosingStruct := r.findDeclaringNamedStructOfField(origVar); enclosingStruct != nil {
				ln := r.ctx.Fset.Position(origVar.Pos()).Line
				addTarget(TargetItem{Kind: TargetNamedType, NamedType: enclosingStruct}, ln)
			}
		}

		if len(targets) == 0 {
			return nil
		}

		dispatch := "member"
		if isPoly {
			dispatch = "interface"
		}
		return &ResolvedTargets{
			LinkKind:              "member",
			DispatchKind:          dispatch,
			DeclaredSymbolDisplay: origVar.Name(),
			Targets:               targets,
			TargetMemberLines:     nonEmptyMap(lineHints),
		}
	}

	return nil
}

func (r *SymbolResolver) findDeclaringNamedStructOfField(fieldVar *types.Var) *NamedTypeEntry {
	fieldPos := fieldVar.Pos()
	for _, entry := range r.ctx.AllNamedTypes {
		if entry.TypeSpec.Pos() <= fieldPos && fieldPos <= entry.TypeSpec.End() {
			return entry
		}
	}
	return nil
}

func (r *SymbolResolver) unwrapToWorkspaceNamedTypes(t types.Type) []*NamedTypeEntry {
	var out []*NamedTypeEntry
	seen := make(map[*NamedTypeEntry]bool)

	var walk func(cur types.Type, depth int)
	walk = func(cur types.Type, depth int) {
		if cur == nil || depth > 5 {
			return
		}
		switch u := cur.(type) {
		case *types.Pointer:
			walk(u.Elem(), depth+1)
		case *types.Slice:
			walk(u.Elem(), depth+1)
		case *types.Array:
			walk(u.Elem(), depth+1)
		case *types.Chan:
			walk(u.Elem(), depth+1)
		case *types.Map:
			walk(u.Key(), depth+1)
			walk(u.Elem(), depth+1)
		case *types.TypeParam:
			if c := u.Constraint(); c != nil {
				walk(c, depth+1)
			}
		case *types.Named:
			origObj := u.Obj()
			if entry, ok := r.ctx.TypeSpecMap[origObj]; ok && !seen[entry] {
				seen[entry] = true
				out = append(out, entry)
			}
			// Also inspect generic type arguments `GameAppServer[*ClientSession]`
			if tArgs := u.TypeArgs(); tArgs != nil {
				for i := 0; i < tArgs.Len(); i++ {
					walk(tArgs.At(i), depth+1)
				}
			}
		case *types.Alias:
			walk(types.Unalias(u), depth+1)
		}
	}

	walk(t, 0)
	return out
}

func (r *SymbolResolver) formatVarCarrierLabel(vObj types.Object, expr ast.Expr) string {
	if sel, ok := expr.(*ast.SelectorExpr); ok {
		if xIdent, ok := sel.X.(*ast.Ident); ok {
			return xIdent.Name + "." + sel.Sel.Name
		}
	}
	return vObj.Name()
}

func unwrapIndexExpr(expr ast.Expr) ast.Expr {
	expr = unwrapParens(expr)
	switch e := expr.(type) {
	case *ast.IndexExpr:
		return unwrapParens(e.X)
	case *ast.IndexListExpr:
		return unwrapParens(e.X)
	}
	return expr
}

func mapValues(m map[string]TargetItem) []TargetItem {
	out := make([]TargetItem, 0, len(m))
	for _, v := range m {
		out = append(out, v)
	}
	return out
}

func nonEmptyMap(m map[string]int) map[string]int {
	if len(m) == 0 {
		return nil
	}
	return m
}

func (r *SymbolResolver) sortTargetItems(items []TargetItem) []TargetItem {
	sorted := make([]TargetItem, len(items))
	copy(sorted, items)
	sort.Slice(sorted, func(i, j int) bool {
		return r.GetQualifiedDisplayName(sorted[i]) < r.GetQualifiedDisplayName(sorted[j])
	})
	return sorted
}
