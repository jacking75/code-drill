use crate::workspace::{
    extract_primary_type_name, parse_type_ref, replace_self_type, ClosureEntry, FnEntry, TypeRef,
    WorkspaceContext,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, Pat, Stmt};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TargetUnit {
    Func(usize),    // index into ctx.funcs
    Type(usize),    // index into ctx.types
    Closure(usize), // index into resolver.closures
}

#[derive(Debug, Clone)]
pub struct ResolvedTargets {
    pub link_kind: String,
    pub dispatch_kind: String,
    pub declared_symbol: String,
    pub targets: Vec<TargetUnit>,
    pub target_member_lines: Option<BTreeMap<String, usize>>,
    pub edge_note: String,
}

pub struct SymbolResolver<'a> {
    pub ctx: &'a WorkspaceContext,
    pub closures: Vec<ClosureEntry>,
    pub closures_by_id: HashMap<String, usize>,
    // (rel_file, start_line, start_col) -> closure_idx
    pub closure_by_span_key: HashMap<(String, usize, usize), usize>,

    // carrier_key ("Struct.field" | "fn_id#param" | "STATIC_NAME") -> Set of target symbolIds
    delegate_targets: HashMap<String, Vec<TargetUnit>>,
    delegate_links: HashMap<String, HashSet<String>>,

    // message_type_name (e.g. "ServerPacket") -> consumer worker Fn indices
    channel_consumers: HashMap<String, Vec<usize>>,
}

impl<'a> SymbolResolver<'a> {
    pub fn new(ctx: &'a WorkspaceContext) -> Self {
        let mut r = Self {
            ctx,
            closures: Vec::new(),
            closures_by_id: HashMap::new(),
            closure_by_span_key: HashMap::new(),
            delegate_targets: HashMap::new(),
            delegate_links: HashMap::new(),
            channel_consumers: HashMap::new(),
        };
        r.build_delegate_and_channel_index();
        r
    }

    pub fn get_symbol_id(&self, unit: &TargetUnit) -> String {
        match unit {
            TargetUnit::Func(idx) => self.ctx.funcs[*idx].symbol_id.clone(),
            TargetUnit::Type(idx) => self.ctx.types[*idx].symbol_id.clone(),
            TargetUnit::Closure(idx) => self.closures[*idx].symbol_id.clone(),
        }
    }

    pub fn get_qualified_display_name(&self, unit: &TargetUnit) -> String {
        match unit {
            TargetUnit::Func(idx) => {
                let f = &self.ctx.funcs[*idx];
                if f.short_type.is_empty() {
                    f.name.clone()
                } else {
                    format!("{}.{}", f.short_type, f.name)
                }
            }
            TargetUnit::Type(idx) => self.ctx.types[*idx].name.clone(),
            TargetUnit::Closure(idx) => self.closures[*idx].name.clone(),
        }
    }

    pub fn is_workspace_type_name(&self, name: &str) -> bool {
        self.ctx.types_by_name.contains_key(name)
    }

    pub fn resolve_local_alias<'b>(&'b self, rel_file: &str, ident: &'b str) -> &'b str {
        if let Some(map) = self.ctx.file_use_aliases.get(rel_file) {
            if let Some(orig) = map.get(ident) {
                return orig.as_str();
            }
        }
        ident
    }

    // ========================================================================
    // 1. Callback / Closure & mpsc Channel Consumer Indexing
    // ========================================================================

    fn build_delegate_and_channel_index(&mut self) {
        // 1a. Scan static/const initializers
        let statics_clone: Vec<_> = self
            .ctx
            .statics_by_name
            .values()
            .flatten()
            .cloned()
            .collect();
        for st in &statics_clone {
            if let Some(ref expr) = st.init_expr {
                let key = format!("static:{}", st.name);
                self.register_rhs_binding(&key, expr, &st.rel_file, &st.module_path, None, None);
            }
        }

        // 1b. Scan every function body for struct literals, assignments, call arguments, and channel `.recv()`
        for fn_idx in 0..self.ctx.funcs.len() {
            let func = self.ctx.funcs[fn_idx].clone();
            let Some(ref block) = func.block else {
                continue;
            };

            // Detect `Receiver<MsgType>` parameters on worker functions (e.g. `fn process_loop(mut rx: Receiver<ServerPacket>)`)
            for param in &func.params {
                if let Some(msg_ty) = extract_channel_receiver_msg_type(&param.ty) {
                    if self.is_workspace_type_name(&msg_ty) && body_calls_recv(block) {
                        let list = self.channel_consumers.entry(msg_ty).or_default();
                        if !list.contains(&fn_idx) {
                            list.push(fn_idx);
                        }
                    }
                }
            }

            // Also detect `self.packet_rx.recv()` when `Self` struct has a `Receiver<MsgType>` field!
            if !func.short_type.is_empty() && body_calls_recv(block) {
                if let Some(type_indices) = self.ctx.types_by_name.get(&func.short_type) {
                    for &t_idx in type_indices {
                        for field in &self.ctx.types[t_idx].fields {
                            if let Some(msg_ty) = extract_channel_receiver_msg_type(&field.ty) {
                                if self.is_workspace_type_name(&msg_ty) {
                                    let list = self.channel_consumers.entry(msg_ty).or_default();
                                    if !list.contains(&fn_idx) {
                                        list.push(fn_idx);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let scope = self.build_fn_local_scope(&func, block);
            let mut collector = BindingVisitor {
                resolver: self,
                func: &func,
                scope: &scope,
            };
            collector.visit_block(block);
        }

        // Fixed-point propagation across up to 6 hops
        for _hop in 0..6 {
            let mut changed = false;
            let links_snapshot: Vec<(String, Vec<String>)> = self
                .delegate_links
                .iter()
                .map(|(k, v)| (k.clone(), v.iter().cloned().collect()))
                .collect();

            for (src_key, dst_keys) in links_snapshot {
                let Some(src_targets) = self.delegate_targets.get(&src_key).cloned() else {
                    continue;
                };
                if src_targets.is_empty() {
                    continue;
                }
                for dst_key in dst_keys {
                    let dst_vec = self.delegate_targets.entry(dst_key).or_default();
                    for unit in &src_targets {
                        if !dst_vec.contains(unit) {
                            dst_vec.push(unit.clone());
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn register_rhs_binding(
        &mut self,
        lhs_key: &str,
        raw_expr: &Expr,
        rel_file: &str,
        mod_path: &str,
        enclosing_fn: Option<&FnEntry>,
        scope: Option<&HashMap<String, TypeRef>>,
    ) {
        let expr = unwrap_wrapper_calls(raw_expr);

        // 1. Closure expression `move |id, data| server.send_data(&id, data)`
        if let Expr::Closure(closure) = expr {
            if let Some(forwarded) = self.try_unwrap_forwarding_closure(closure, enclosing_fn, scope)
            {
                self.add_direct_delegate(lhs_key, forwarded);
                return;
            }
            let c_idx = self.register_closure(
                closure,
                rel_file,
                mod_path,
                enclosing_fn.and_then(|f| {
                    if f.short_type.is_empty() {
                        None
                    } else {
                        Some(f.short_type.clone())
                    }
                }),
            );
            self.add_direct_delegate(lhs_key, TargetUnit::Closure(c_idx));
            return;
        }

        // 2. Function / Associated method path (`MainServer::send_data`, `Self::send_data`, `send_packet`)
        if let Expr::Path(ep) = expr {
            let self_ty = enclosing_fn.map(|f| f.short_type.as_str()).unwrap_or("");
            if let Some(fn_idx) = self.resolve_path_to_fn(&ep.path, rel_file, self_ty) {
                self.add_direct_delegate(lhs_key, TargetUnit::Func(fn_idx));
                return;
            }
            // Parameter or local carrier link
            if ep.path.segments.len() == 1 {
                let ident = ep.path.segments[0].ident.to_string();
                if let Some(fn_ent) = enclosing_fn {
                    if fn_ent.params.iter().any(|p| p.name == ident) {
                        let rhs_key = format!("param:{}#{}", fn_ent.symbol_id, ident);
                        self.add_carrier_link(&rhs_key, lhs_key);
                        return;
                    }
                }
                if self.ctx.statics_by_name.contains_key(&ident) {
                    self.add_carrier_link(&format!("static:{}", ident), lhs_key);
                    return;
                }
            }
        }

        // 3. Field access carrier (`self.send_func`)
        if let Expr::Field(ef) = expr {
            if let syn::Member::Named(field_ident) = &ef.member {
                if let (Some(fn_ent), Some(sc)) = (enclosing_fn, scope) {
                    if let Some(owner_ty) = self.infer_expr_type(&ef.base, fn_ent, sc) {
                        if let Some(owner_name) = primary_name_of_typeref(&owner_ty) {
                            let rhs_key = format!("field:{}.{}", owner_name, field_ident);
                            self.add_carrier_link(&rhs_key, lhs_key);
                        }
                    }
                }
            }
        }
    }

    fn try_unwrap_forwarding_closure(
        &self,
        closure: &syn::ExprClosure,
        enclosing_fn: Option<&FnEntry>,
        scope: Option<&HashMap<String, TypeRef>>,
    ) -> Option<TargetUnit> {
        let inner = unwrap_block_single_expr(&closure.body);
        let inner = unwrap_await_and_try(inner);

        match inner {
            Expr::MethodCall(mc) => {
                if let (Some(fn_ent), Some(sc)) = (enclosing_fn, scope) {
                    let res = self.resolve_method_call(mc, fn_ent, sc)?;
                    if res.targets.len() == 1 {
                        return Some(res.targets[0].clone());
                    }
                }
                // Fallback: unique method name across workspace if receiver was captured
                let m_name = mc.method.to_string();
                let mut matched = Vec::new();
                for ((_, name), indices) in &self.ctx.methods_by_type_and_name {
                    if name == &m_name {
                        matched.extend(indices.iter().copied());
                    }
                }
                if matched.len() == 1 {
                    return Some(TargetUnit::Func(matched[0]));
                }
                None
            }
            Expr::Call(call) => {
                if let Expr::Path(ep) = &*call.func {
                    let rel = enclosing_fn.map(|f| f.rel_file.as_str()).unwrap_or("");
                    let self_ty = enclosing_fn.map(|f| f.short_type.as_str()).unwrap_or("");
                    let idx = self.resolve_path_to_fn(&ep.path, rel, self_ty)?;
                    return Some(TargetUnit::Func(idx));
                }
                None
            }
            _ => None,
        }
    }

    fn register_closure(
        &mut self,
        closure: &syn::ExprClosure,
        rel_file: &str,
        mod_path: &str,
        enclosing_self_type: Option<String>,
    ) -> usize {
        let start = closure.span().start();
        let end = closure.span().end();
        let span_key = (rel_file.to_string(), start.line, start.column);
        if let Some(&existing) = self.closure_by_span_key.get(&span_key) {
            return existing;
        }

        let symbol_id = format!("rs:{}#closure@L{}:{}", rel_file, start.line, start.column);
        let name = format!("closure@{}", start.line);
        let file_path = self.ctx.root_path.join(rel_file);
        let idx = self.closures.len();
        self.closures.push(ClosureEntry {
            symbol_id: symbol_id.clone(),
            name,
            module_path: mod_path.to_string(),
            file_path,
            rel_file: rel_file.to_string(),
            start_line: start.line,
            end_line: end.line.max(start.line),
            enclosing_self_type,
            closure_expr: closure.clone(),
        });
        self.closures_by_id.insert(symbol_id, idx);
        self.closure_by_span_key.insert(span_key, idx);
        idx
    }

    fn add_direct_delegate(&mut self, key: &str, target: TargetUnit) {
        let list = self.delegate_targets.entry(key.to_string()).or_default();
        if !list.contains(&target) {
            list.push(target);
        }
    }

    fn add_carrier_link(&mut self, from_key: &str, to_key: &str) {
        if from_key.is_empty() || to_key.is_empty() || from_key == to_key {
            return;
        }
        self.delegate_links
            .entry(from_key.to_string())
            .or_default()
            .insert(to_key.to_string());
    }

    // ========================================================================
    // 2. Local Variable & Expression Type Inference
    // ========================================================================

    pub fn build_fn_local_scope(&self, func: &FnEntry, block: &syn::Block) -> HashMap<String, TypeRef> {
        let mut scope = HashMap::new();
        if func.has_self && !func.short_type.is_empty() {
            scope.insert(
                "self".to_string(),
                TypeRef::Named {
                    name: func.short_type.clone(),
                    args: Vec::new(),
                },
            );
        }
        for p in &func.params {
            scope.insert(p.name.clone(), p.ty.clone());
        }

        // Iterative pass over statements & control-flow bindings (`let`, `if let`, `while let`, `for`, `match`)
        let mut collector = ScopeBuilderVisitor {
            resolver: self,
            func,
            scope: &mut scope,
        };
        collector.visit_block(block);
        scope
    }

    pub fn infer_expr_type(
        &self,
        expr: &Expr,
        func: &FnEntry,
        scope: &HashMap<String, TypeRef>,
    ) -> Option<TypeRef> {
        match expr {
            Expr::Paren(ep) => self.infer_expr_type(&ep.expr, func, scope),
            Expr::Group(eg) => self.infer_expr_type(&eg.expr, func, scope),
            Expr::Reference(er) => self.infer_expr_type(&er.expr, func, scope),
            Expr::Unary(eu) => self.infer_expr_type(&eu.expr, func, scope),
            Expr::Await(ea) => {
                let inner = self.infer_expr_type(&ea.base, func, scope)?;
                Some(unwrap_result_or_option_or_future(inner))
            }
            Expr::Try(et) => {
                let inner = self.infer_expr_type(&et.expr, func, scope)?;
                Some(unwrap_result_or_option_or_future(inner))
            }
            Expr::Path(ep) => {
                if ep.path.segments.len() == 1 {
                    let ident = ep.path.segments[0].ident.to_string();
                    if let Some(ty) = scope.get(&ident) {
                        return Some(self.resolve_type_alias(ty));
                    }
                    let resolved_ident = self.resolve_local_alias(&func.rel_file, &ident);
                    if let Some(statics) = self.ctx.statics_by_name.get(resolved_ident) {
                        if let Some(first) = statics.first() {
                            return Some(self.resolve_type_alias(&first.ty));
                        }
                    }
                    if self.is_workspace_type_name(resolved_ident) {
                        return Some(TypeRef::Named {
                            name: resolved_ident.to_string(),
                            args: Vec::new(),
                        });
                    }
                } else if ep.path.segments.len() >= 2 {
                    let last = ep.path.segments.last().unwrap().ident.to_string();
                    if let Some(statics) = self.ctx.statics_by_name.get(&last) {
                        if let Some(first) = statics.first() {
                            return Some(self.resolve_type_alias(&first.ty));
                        }
                    }
                }
                None
            }
            Expr::Field(ef) => {
                let base_ty = self.infer_expr_type(&ef.base, func, scope)?;
                let syn::Member::Named(field_ident) = &ef.member else {
                    return None;
                };
                self.lookup_struct_field_type(&base_ty, &field_ident.to_string())
            }
            Expr::Index(ei) => {
                let base_ty = self.infer_expr_type(&ei.expr, func, scope)?;
                unwrap_collection_elem_type(&base_ty)
            }
            Expr::Struct(es) => {
                let seg = es.path.segments.last()?;
                let raw_name = seg.ident.to_string();
                let name = if raw_name == "Self" && !func.short_type.is_empty() {
                    func.short_type.clone()
                } else {
                    self.resolve_local_alias(&func.rel_file, &raw_name).to_string()
                };
                Some(TypeRef::Named {
                    name,
                    args: Vec::new(),
                })
            }
            Expr::Call(call) => {
                if let Expr::Path(ep) = &*call.func {
                    let segs: Vec<String> =
                        ep.path.segments.iter().map(|s| s.ident.to_string()).collect();
                    // `mpsc::channel()` / `mpsc::unbounded_channel()` -> `(Sender<T>, Receiver<T>)`
                    if segs.last().map(|s| s.contains("channel")).unwrap_or(false) {
                        let msg_arg = ep
                            .path
                            .segments
                            .last()
                            .and_then(|ls| extract_turbofish_first_type(ls, &func.generic_bounds))
                            .unwrap_or(TypeRef::Unknown);
                        return Some(TypeRef::Tuple(vec![
                            TypeRef::Named {
                                name: "Sender".to_string(),
                                args: vec![msg_arg.clone()],
                            },
                            TypeRef::Named {
                                name: "Receiver".to_string(),
                                args: vec![msg_arg],
                            },
                        ]));
                    }
                    // Transparent smart-pointer constructors: `Box::new(x)`, `Arc::new(x)`, `Mutex::new(x)`, `RwLock::new(x)`, `Some(x)`, `Ok(x)`
                    if (segs.len() == 2
                        && matches!(
                            segs[0].as_str(),
                            "Box" | "Arc" | "Rc" | "Mutex" | "RwLock" | "RefCell"
                        )
                        && segs[1] == "new")
                        || (segs.len() == 1 && matches!(segs[0].as_str(), "Some" | "Ok"))
                    {
                        if let Some(first_arg) = call.args.first() {
                            return self.infer_expr_type(first_arg, func, scope);
                        }
                    }

                    if let Some(fn_idx) =
                        self.resolve_path_to_fn(&ep.path, &func.rel_file, &func.short_type)
                    {
                        let mut ret = self.ctx.funcs[fn_idx].return_type.clone()?;
                        // Substitute generic type argument if turbofish was supplied (e.g. `GameAppServer::<ClientSession>::new()`)
                        if ep.path.segments.len() >= 2 {
                            let type_seg = &ep.path.segments[ep.path.segments.len() - 2];
                            if let Some(tf_arg) =
                                extract_turbofish_first_type(type_seg, &func.generic_bounds)
                            {
                                if let TypeRef::Named { args, .. } = &mut ret {
                                    if args.is_empty() {
                                        args.push(tf_arg);
                                    }
                                }
                            }
                        }
                        return Some(self.resolve_type_alias(&ret));
                    }
                }
                None
            }
            Expr::MethodCall(mc) => {
                let recv_ty = self.infer_expr_type(&mc.receiver, func, scope)?;
                let m_name = mc.method.to_string();

                // Standard Rust transparent / collection unwrapping methods!
                if matches!(
                    m_name.as_str(),
                    "unwrap"
                        | "expect"
                        | "unwrap_or_default"
                        | "as_ref"
                        | "as_mut"
                        | "as_deref"
                        | "as_deref_mut"
                        | "clone"
                        | "cloned"
                        | "copied"
                        | "lock"
                        | "read"
                        | "write"
                        | "borrow"
                        | "borrow_mut"
                ) {
                    return Some(unwrap_result_or_option_or_future(recv_ty));
                }

                if matches!(m_name.as_str(), "get" | "get_mut" | "remove") {
                    if let Some(val_ty) = unwrap_map_or_slice_get_type(&recv_ty) {
                        return Some(TypeRef::Named {
                            name: "Option".to_string(),
                            args: vec![val_ty],
                        });
                    }
                }
                if matches!(m_name.as_str(), "first" | "last" | "pop") {
                    if let Some(elem_ty) = unwrap_collection_elem_type(&recv_ty) {
                        return Some(TypeRef::Named {
                            name: "Option".to_string(),
                            args: vec![elem_ty],
                        });
                    }
                }
                if matches!(m_name.as_str(), "recv" | "blocking_recv" | "try_recv") {
                    if let Some(msg_ty) = extract_channel_receiver_msg_type(&recv_ty) {
                        return Some(TypeRef::Named {
                            name: "Option".to_string(),
                            args: vec![TypeRef::Named {
                                name: msg_ty,
                                args: Vec::new(),
                            }],
                        });
                    }
                }

                // Workspace method return type (including generic type parameter substitution!)
                if let Some(res) = self.resolve_method_call(mc, func, scope) {
                    for unit in &res.targets {
                        if let TargetUnit::Func(f_idx) = unit {
                            if let Some(mut ret) = self.ctx.funcs[*f_idx].return_type.clone() {
                                substitute_first_type_arg_from_receiver(&mut ret, &recv_ty);
                                return Some(self.resolve_type_alias(&ret));
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub fn resolve_type_alias(&self, ty: &TypeRef) -> TypeRef {
        if let TypeRef::Named { name, args } = ty {
            if let Some(indices) = self.ctx.types_by_name.get(name) {
                for &idx in indices {
                    if self.ctx.types[idx].kind == "TypeAlias" {
                        if let Some(ref target) = self.ctx.types[idx].alias_target {
                            return target.clone();
                        }
                    }
                }
            }
            let _ = args;
        }
        ty.clone()
    }

    fn lookup_struct_field_type(&self, base_ty: &TypeRef, field_name: &str) -> Option<TypeRef> {
        let mut cur_name = primary_name_of_typeref(base_ty)?.to_string();
        let mut visited = HashSet::new();

        while visited.insert(cur_name.clone()) {
            let resolved_name = cur_name.clone();
            if let Some(indices) = self.ctx.types_by_name.get(&resolved_name) {
                for &t_idx in indices {
                    for f in &self.ctx.types[t_idx].fields {
                        if f.name == field_name {
                            let mut f_ty = self.resolve_type_alias(&f.ty);
                            substitute_first_type_arg_from_receiver(&mut f_ty, base_ty);
                            return Some(f_ty);
                        }
                    }
                }
            }
            if let Some(deref_target) = self.ctx.deref_targets.get(&cur_name) {
                cur_name = deref_target.clone();
            } else {
                break;
            }
        }
        None
    }

    // ========================================================================
    // 3. Call, Method, Trait Object, Delegate & Channel Send Resolution
    // ========================================================================

    pub fn resolve_call_expr(
        &self,
        call: &syn::ExprCall,
        enclosing_fn: &FnEntry,
        scope: &HashMap<String, TypeRef>,
    ) -> Option<ResolvedTargets> {
        let callee = unwrap_parens_expr(&call.func);

        // 1. Check delegate / closure call: `(self.send_func)(...)` or `send_fn(...)` or `NET_SEND_FUNC(...)`
        if let Some(del_res) = self.try_resolve_delegate_call(callee, enclosing_fn, scope) {
            return Some(del_res);
        }

        // 2. Path call: `TryParseFrame(...)`, `SendRetryPolicy::new(...)`, `Trait::method(...)`, `tokio::spawn(...)`
        if let Expr::Path(ep) = callee {
            let segs: Vec<String> = ep
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect();

            // Check if `Trait::method(...)` on a workspace trait!
            if segs.len() == 2 {
                let raw_type = &segs[0];
                let resolved_type = self.resolve_local_alias(&enclosing_fn.rel_file, raw_type);
                let method_name = &segs[1];
                if self.is_workspace_trait(resolved_type) {
                    let impls = self.find_trait_method_impls(resolved_type, method_name);
                    if !impls.is_empty() {
                        return Some(ResolvedTargets {
                            link_kind: "call".to_string(),
                            dispatch_kind: "interface".to_string(),
                            declared_symbol: format!("{}::{}", resolved_type, method_name),
                            targets: impls,
                            target_member_lines: None,
                            edge_note: String::new(),
                        });
                    }
                }
            }

            if let Some(fn_idx) =
                self.resolve_path_to_fn(&ep.path, &enclosing_fn.rel_file, &enclosing_fn.short_type)
            {
                let unit = TargetUnit::Func(fn_idx);
                return Some(ResolvedTargets {
                    link_kind: "call".to_string(),
                    dispatch_kind: "direct".to_string(),
                    declared_symbol: self.get_qualified_display_name(&unit),
                    targets: vec![unit],
                    target_member_lines: None,
                    edge_note: String::new(),
                });
            }
        }

        None
    }

    pub fn resolve_method_call(
        &self,
        mc: &syn::ExprMethodCall,
        enclosing_fn: &FnEntry,
        scope: &HashMap<String, TypeRef>,
    ) -> Option<ResolvedTargets> {
        let method_name = mc.method.to_string();
        let recv_ty = self.infer_expr_type(&mc.receiver, enclosing_fn, scope)?;

        // 1. Check `mpsc::Sender<MsgType>::send(...)` / `try_send(...)` -> channel consumer worker hop!
        if matches!(method_name.as_str(), "send" | "try_send" | "blocking_send") {
            if let Some(msg_ty) = extract_channel_sender_msg_type(&recv_ty) {
                if let Some(consumers) = self.channel_consumers.get(&msg_ty) {
                    let targets: Vec<TargetUnit> = consumers
                        .iter()
                        .copied()
                        .filter(|&idx| self.ctx.funcs[idx].symbol_id != enclosing_fn.symbol_id)
                        .map(TargetUnit::Func)
                        .collect();
                    if !targets.is_empty() {
                        return Some(ResolvedTargets {
                            link_kind: "call".to_string(),
                            dispatch_kind: "indirect".to_string(),
                            declared_symbol: format!("Sender<{}>::{}", msg_ty, method_name),
                            targets: self.sort_targets(targets),
                            target_member_lines: None,
                            edge_note: "mpsc 채널 소비".to_string(),
                        });
                    }
                }
            }
        }

        // 2. Check Trait Object (`dyn Trait`) or Generic Bound (`impl Trait` / `T: Trait`)!
        match &recv_ty {
            TypeRef::DynTrait(tr_name) | TypeRef::ImplTrait(tr_name) => {
                let resolved_tr = self.resolve_local_alias(&enclosing_fn.rel_file, tr_name);
                let impls = self.find_trait_method_impls(resolved_tr, &method_name);
                if !impls.is_empty() {
                    return Some(ResolvedTargets {
                        link_kind: "call".to_string(),
                        dispatch_kind: "interface".to_string(),
                        declared_symbol: format!("{}.{}", resolved_tr, method_name),
                        targets: impls,
                        target_member_lines: None,
                        edge_note: String::new(),
                    });
                }
            }
            TypeRef::Named { name, .. } => {
                let resolved_name = self.resolve_local_alias(&enclosing_fn.rel_file, name);
                // If `Named` itself refers to a workspace Trait (e.g. unsized `dyn` omitted or alias to trait)
                if self.is_workspace_trait(resolved_name) {
                    let impls = self.find_trait_method_impls(resolved_name, &method_name);
                    if !impls.is_empty() {
                        return Some(ResolvedTargets {
                            link_kind: "call".to_string(),
                            dispatch_kind: "interface".to_string(),
                            declared_symbol: format!("{}.{}", resolved_name, method_name),
                            targets: impls,
                            target_member_lines: None,
                            edge_note: String::new(),
                        });
                    }
                }

                // Concrete struct/enum inherent or trait method (walking `Deref<Target = Base>` chain as well!)
                if let Some(fn_idx) = self.find_inherent_or_deref_method(resolved_name, &method_name)
                {
                    let unit = TargetUnit::Func(fn_idx);
                    return Some(ResolvedTargets {
                        link_kind: "call".to_string(),
                        dispatch_kind: "direct".to_string(),
                        declared_symbol: self.get_qualified_display_name(&unit),
                        targets: vec![unit],
                        target_member_lines: None,
                        edge_note: String::new(),
                    });
                }
            }
            _ => {}
        }

        None
    }

    fn try_resolve_delegate_call(
        &self,
        callee: &Expr,
        enclosing_fn: &FnEntry,
        scope: &HashMap<String, TypeRef>,
    ) -> Option<ResolvedTargets> {
        let mut candidate_key: Option<(String, String)> = None; // (carrier_key, label)

        match callee {
            Expr::Field(ef) => {
                if let syn::Member::Named(field_ident) = &ef.member {
                    if let Some(owner_ty) = self.infer_expr_type(&ef.base, enclosing_fn, scope) {
                        if let Some(owner_name) = primary_name_of_typeref(&owner_ty) {
                            let f_name = field_ident.to_string();
                            candidate_key = Some((
                                format!("field:{}.{}", owner_name, f_name),
                                format!("{}.{}", owner_name, f_name),
                            ));
                        }
                    }
                }
            }
            Expr::Path(ep) => {
                if ep.path.segments.len() == 1 {
                    let ident = ep.path.segments[0].ident.to_string();
                    if enclosing_fn.params.iter().any(|p| p.name == ident) {
                        candidate_key = Some((
                            format!("param:{}#{}", enclosing_fn.symbol_id, ident),
                            ident,
                        ));
                    } else if let Some(var_ty) = scope.get(&ident) {
                        if matches!(var_ty, TypeRef::FnCallback) {
                            candidate_key = Some((format!("static:{}", ident), ident));
                        }
                    } else if self.ctx.statics_by_name.contains_key(&ident) {
                        candidate_key = Some((format!("static:{}", ident), ident));
                    }
                } else if let Some(last) = ep.path.segments.last() {
                    let ident = last.ident.to_string();
                    if self.ctx.statics_by_name.contains_key(&ident) {
                        candidate_key = Some((format!("static:{}", ident), ident));
                    }
                }
            }
            _ => {}
        }

        // Also handle `if let Some(send_fn) = ...` where local `send_fn` came from a static `OnceLock` / `Mutex`!
        if let Some((ref key, ref label)) = candidate_key {
            if let Some(targets) = self.delegate_targets.get(key) {
                if !targets.is_empty() {
                    return Some(ResolvedTargets {
                        link_kind: "call".to_string(),
                        dispatch_kind: "delegate".to_string(),
                        declared_symbol: label.clone(),
                        targets: self.sort_targets(targets.clone()),
                        target_member_lines: None,
                        edge_note: String::new(),
                    });
                }
            }
        }

        // Fallback: if local variable `f` has `TypeRef::FnCallback` and came from a single static callback in the same module
        if let Expr::Path(ep) = callee {
            if ep.path.segments.len() == 1 {
                let ident = ep.path.segments[0].ident.to_string();
                if matches!(scope.get(&ident), Some(TypeRef::FnCallback)) {
                    for (k, targets) in &self.delegate_targets {
                        if k.starts_with("static:") && !targets.is_empty() {
                            return Some(ResolvedTargets {
                                link_kind: "call".to_string(),
                                dispatch_kind: "delegate".to_string(),
                                declared_symbol: ident,
                                targets: self.sort_targets(targets.clone()),
                                target_member_lines: None,
                                edge_note: String::new(),
                            });
                        }
                    }
                }
            }
        }

        None
    }

    pub fn resolve_path_to_fn(
        &self,
        path: &syn::Path,
        rel_file: &str,
        self_type: &str,
    ) -> Option<usize> {
        let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        if segs.is_empty() {
            return None;
        }

        if segs.len() == 1 {
            let raw = &segs[0];
            let name = self.resolve_local_alias(rel_file, raw);
            let candidates = self.ctx.free_funcs_by_name.get(name)?;
            return candidates.first().copied();
        }

        // `Type::method` or `module::func` or `crate::packets::try_parse_frame`
        let fn_name = segs.last().unwrap();
        let prev = &segs[segs.len() - 2];
        let owner_type = if prev == "Self" && !self_type.is_empty() {
            self_type
        } else {
            self.resolve_local_alias(rel_file, prev)
        };

        if let Some(fn_idx) = self.find_inherent_or_deref_method(owner_type, fn_name) {
            return Some(fn_idx);
        }

        // Module-qualified free function (`packets::try_parse_frame`)
        if let Some(candidates) = self.ctx.free_funcs_by_name.get(fn_name) {
            for &idx in candidates {
                if self.ctx.funcs[idx].module_path.ends_with(prev) {
                    return Some(idx);
                }
            }
            return candidates.first().copied();
        }

        None
    }

    fn find_inherent_or_deref_method(&self, start_type: &str, method_name: &str) -> Option<usize> {
        let mut cur = start_type.to_string();
        let mut visited = HashSet::new();

        while visited.insert(cur.clone()) {
            if let Some(indices) = self
                .ctx
                .methods_by_type_and_name
                .get(&(cur.clone(), method_name.to_string()))
            {
                // Prefer inherent method (`implemented_trait.is_none()`), else trait impl method
                if let Some(&inherent) = indices
                    .iter()
                    .find(|&&i| self.ctx.funcs[i].implemented_trait.is_none())
                {
                    return Some(inherent);
                }
                if let Some(&first) = indices.first() {
                    return Some(first);
                }
            }
            if let Some(next) = self.ctx.deref_targets.get(&cur) {
                cur = next.clone();
            } else {
                break;
            }
        }
        None
    }

    pub fn find_trait_method_impls(&self, trait_name: &str, method_name: &str) -> Vec<TargetUnit> {
        let mut out = Vec::new();
        let mut covered_types = HashSet::new();

        if let Some(indices) = self
            .ctx
            .trait_impl_methods
            .get(&(trait_name.to_string(), method_name.to_string()))
        {
            for &idx in indices {
                covered_types.insert(self.ctx.funcs[idx].short_type.clone());
                out.push(TargetUnit::Func(idx));
            }
        }

        // Check default method on trait if some implementor relied on default body
        if let Some(implementors) = self.ctx.trait_implementors.get(trait_name) {
            if covered_types.len() < implementors.len() || out.is_empty() {
                if let Some(default_indices) = self
                    .ctx
                    .methods_by_type_and_name
                    .get(&(trait_name.to_string(), method_name.to_string()))
                {
                    for &d_idx in default_indices {
                        out.push(TargetUnit::Func(d_idx));
                    }
                }
            }
        }

        self.sort_targets(out)
    }

    pub fn is_workspace_trait(&self, name: &str) -> bool {
        if let Some(indices) = self.ctx.types_by_name.get(name) {
            return indices
                .iter()
                .any(|&i| self.ctx.types[i].kind == "Interface");
        }
        false
    }

    // ========================================================================
    // 4. Local Type, Struct Field & Enum Variant Resolution (`type` & `member`)
    // ========================================================================

    pub fn resolve_type_ref(
        &self,
        ty: &TypeRef,
        rel_file: &str,
        exclude_self_id: Option<&str>,
    ) -> Option<ResolvedTargets> {
        let mut names = Vec::new();
        collect_workspace_type_names_from_ref(ty, &mut names);
        if names.is_empty() {
            return None;
        }

        let mut targets = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut any_poly = false;
        let mut first_label = String::new();

        for (raw_name, is_trait_ref) in names {
            let name = self.resolve_local_alias(rel_file, &raw_name);
            if first_label.is_empty() && self.is_workspace_type_name(name) {
                first_label = name.to_string();
            }

            if is_trait_ref || self.is_workspace_trait(name) {
                any_poly = true;
                let mut added_impl = false;
                if let Some(impl_types) = self.ctx.trait_implementors.get(name) {
                    for impl_t in impl_types {
                        if let Some(indices) = self.ctx.types_by_name.get(impl_t) {
                            for &idx in indices {
                                let sym_id = &self.ctx.types[idx].symbol_id;
                                if Some(sym_id.as_str()) != exclude_self_id
                                    && seen_ids.insert(sym_id.clone())
                                {
                                    targets.push(TargetUnit::Type(idx));
                                    added_impl = true;
                                }
                            }
                        }
                    }
                }
                if !added_impl {
                    if let Some(indices) = self.ctx.types_by_name.get(name) {
                        for &idx in indices {
                            let sym_id = &self.ctx.types[idx].symbol_id;
                            if Some(sym_id.as_str()) != exclude_self_id
                                && seen_ids.insert(sym_id.clone())
                            {
                                targets.push(TargetUnit::Type(idx));
                            }
                        }
                    }
                }
            } else if let Some(indices) = self.ctx.types_by_name.get(name) {
                for &idx in indices {
                    let sym_id = &self.ctx.types[idx].symbol_id;
                    if Some(sym_id.as_str()) != exclude_self_id && seen_ids.insert(sym_id.clone()) {
                        targets.push(TargetUnit::Type(idx));
                    }
                }
            }
        }

        if targets.is_empty() {
            return None;
        }

        Some(ResolvedTargets {
            link_kind: "type".to_string(),
            dispatch_kind: if any_poly {
                "interface".to_string()
            } else {
                "type".to_string()
            },
            declared_symbol: first_label,
            targets: self.sort_targets(targets),
            target_member_lines: None,
            edge_note: String::new(),
        })
    }

    pub fn resolve_field_access(
        &self,
        ef: &syn::ExprField,
        func: &FnEntry,
        scope: &HashMap<String, TypeRef>,
        exclude_self_id: Option<&str>,
    ) -> Option<ResolvedTargets> {
        let syn::Member::Named(field_ident) = &ef.member else {
            return None;
        };
        let field_name = field_ident.to_string();
        let base_ty = self.infer_expr_type(&ef.base, func, scope)?;

        let mut targets = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut line_hints = BTreeMap::new();
        let mut is_poly = false;

        // 1. Include field's own workspace type (e.g. `self.config` -> `ServerConfig`, `self.transport` -> concrete `SessionTransport` structs!)
        if let Some(field_ty) = self.lookup_struct_field_type(&base_ty, &field_name) {
            if let Some(vt_res) = self.resolve_type_ref(&field_ty, &func.rel_file, exclude_self_id)
            {
                if vt_res.dispatch_kind == "interface" {
                    is_poly = true;
                }
                for t in vt_res.targets {
                    let id = self.get_symbol_id(&t);
                    if seen_ids.insert(id) {
                        targets.push(t);
                    }
                }
            }
        }

        // 2. Include declaring struct (with exact field line highlight!)
        let mut cur_owner = primary_name_of_typeref(&base_ty)?.to_string();
        let mut visited = HashSet::new();
        while visited.insert(cur_owner.clone()) {
            if let Some(indices) = self.ctx.types_by_name.get(&cur_owner) {
                for &t_idx in indices {
                    if let Some(fm) = self.ctx.types[t_idx]
                        .fields
                        .iter()
                        .find(|f| f.name == field_name)
                    {
                        let sym_id = self.ctx.types[t_idx].symbol_id.clone();
                        line_hints.insert(sym_id.clone(), fm.line);
                        if Some(sym_id.as_str()) != exclude_self_id && seen_ids.insert(sym_id) {
                            targets.push(TargetUnit::Type(t_idx));
                        }
                    }
                }
            }
            if let Some(next) = self.ctx.deref_targets.get(&cur_owner) {
                cur_owner = next.clone();
            } else {
                break;
            }
        }

        if targets.is_empty() {
            return None;
        }

        let owner_label = primary_name_of_typeref(&base_ty).unwrap_or("Struct");
        Some(ResolvedTargets {
            link_kind: "member".to_string(),
            dispatch_kind: if is_poly {
                "interface".to_string()
            } else {
                "member".to_string()
            },
            declared_symbol: format!("{}.{}", owner_label, field_name),
            targets,
            target_member_lines: if line_hints.is_empty() {
                None
            } else {
                Some(line_hints)
            },
            edge_note: String::new(),
        })
    }

    pub fn resolve_enum_variant_path(
        &self,
        path: &syn::Path,
        rel_file: &str,
        exclude_self_id: Option<&str>,
    ) -> Option<ResolvedTargets> {
        if path.segments.len() < 2 {
            return None;
        }
        let variant_name = path.segments.last()?.ident.to_string();
        let raw_enum = path.segments[path.segments.len() - 2].ident.to_string();
        let enum_name = self.resolve_local_alias(rel_file, &raw_enum);

        let indices = self.ctx.types_by_name.get(enum_name)?;
        let mut targets = Vec::new();
        let mut line_hints = BTreeMap::new();

        for &t_idx in indices {
            let t_ent = &self.ctx.types[t_idx];
            if t_ent.kind != "Enum" {
                continue;
            }
            if let Some(vm) = t_ent.variants.iter().find(|v| v.name == variant_name) {
                if Some(t_ent.symbol_id.as_str()) != exclude_self_id {
                    line_hints.insert(t_ent.symbol_id.clone(), vm.line);
                    targets.push(TargetUnit::Type(t_idx));
                }
            }
        }

        if targets.is_empty() {
            return None;
        }

        Some(ResolvedTargets {
            link_kind: "member".to_string(),
            dispatch_kind: "member".to_string(),
            declared_symbol: format!("{}::{}", enum_name, variant_name),
            targets,
            target_member_lines: Some(line_hints),
            edge_note: String::new(),
        })
    }

    pub fn sort_targets(&self, mut list: Vec<TargetUnit>) -> Vec<TargetUnit> {
        list.sort_by(|a, b| {
            self.get_qualified_display_name(a)
                .cmp(&self.get_qualified_display_name(b))
        });
        list
    }
}

// ============================================================================
// Visitors & Type Unwrapping Helpers
// ============================================================================

struct ScopeBuilderVisitor<'r, 'a> {
    resolver: &'r SymbolResolver<'a>,
    func: &'r FnEntry,
    scope: &'r mut HashMap<String, TypeRef>,
}

impl<'r, 'a, 'ast> Visit<'ast> for ScopeBuilderVisitor<'r, 'a> {
    fn visit_local(&mut self, local: &'ast syn::Local) {
        let explicit_ty = extract_pat_type_annotation(&local.pat, &self.func.generic_bounds);
        let init_ty = local
            .init
            .as_ref()
            .and_then(|init| self.resolver.infer_expr_type(&init.expr, self.func, self.scope));

        if let Some(mut ty) = explicit_ty.or(init_ty) {
            if !self.func.short_type.is_empty() {
                replace_self_type(&mut ty, &self.func.short_type);
            }
            bind_pattern_vars(&local.pat, &ty, self.scope);
        }

        visit::visit_local(self, local);
    }

    fn visit_expr_let(&mut self, expr_let: &'ast syn::ExprLet) {
        if let Some(rhs_ty) = self
            .resolver
            .infer_expr_type(&expr_let.expr, self.func, self.scope)
        {
            bind_pattern_vars(&expr_let.pat, &rhs_ty, self.scope);
        }
        visit::visit_expr_let(self, expr_let);
    }

    fn visit_expr_for_loop(&mut self, for_loop: &'ast syn::ExprForLoop) {
        if let Some(iter_ty) = self
            .resolver
            .infer_expr_type(&for_loop.expr, self.func, self.scope)
        {
            if let Some(elem_ty) = unwrap_collection_elem_type(&iter_ty) {
                bind_pattern_vars(&for_loop.pat, &elem_ty, self.scope);
            }
        }
        visit::visit_expr_for_loop(self, for_loop);
    }

    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        for input in &closure.inputs {
            if let Some(ty) = extract_pat_type_annotation(input, &self.func.generic_bounds) {
                bind_pattern_vars(input, &ty, self.scope);
            }
        }
        visit::visit_expr_closure(self, closure);
    }
}

struct BindingVisitor<'r, 'a> {
    resolver: &'r mut SymbolResolver<'a>,
    func: &'r FnEntry,
    scope: &'r HashMap<String, TypeRef>,
}

impl<'r, 'a, 'ast> Visit<'ast> for BindingVisitor<'r, 'a> {
    fn visit_expr_struct(&mut self, es: &'ast syn::ExprStruct) {
        if let Some(seg) = es.path.segments.last() {
            let raw_name = seg.ident.to_string();
            let struct_name = if raw_name == "Self" && !self.func.short_type.is_empty() {
                self.func.short_type.clone()
            } else {
                self.resolver
                    .resolve_local_alias(&self.func.rel_file, &raw_name)
                    .to_string()
            };

            for fv in &es.fields {
                if let syn::Member::Named(f_ident) = &fv.member {
                    let lhs_key = format!("field:{}.{}", struct_name, f_ident);
                    self.resolver.register_rhs_binding(
                        &lhs_key,
                        &fv.expr,
                        &self.func.rel_file,
                        &self.func.module_path,
                        Some(self.func),
                        Some(self.scope),
                    );
                }
            }
        }
        visit::visit_expr_struct(self, es);
    }

    fn visit_expr_assign(&mut self, assign: &'ast syn::ExprAssign) {
        if let Expr::Field(ef) = &*assign.left {
            if let syn::Member::Named(f_ident) = &ef.member {
                if let Some(owner_ty) =
                    self.resolver.infer_expr_type(&ef.base, self.func, self.scope)
                {
                    if let Some(owner_name) = primary_name_of_typeref(&owner_ty) {
                        let lhs_key = format!("field:{}.{}", owner_name, f_ident);
                        self.resolver.register_rhs_binding(
                            &lhs_key,
                            &assign.right,
                            &self.func.rel_file,
                            &self.func.module_path,
                            Some(self.func),
                            Some(self.scope),
                        );
                    }
                }
            }
        } else if let Expr::Path(ep) = &*assign.left {
            if let Some(last) = ep.path.segments.last() {
                let name = last.ident.to_string();
                if self.resolver.ctx.statics_by_name.contains_key(&name) {
                    let lhs_key = format!("static:{}", name);
                    self.resolver.register_rhs_binding(
                        &lhs_key,
                        &assign.right,
                        &self.func.rel_file,
                        &self.func.module_path,
                        Some(self.func),
                        Some(self.scope),
                    );
                }
            }
        }
        visit::visit_expr_assign(self, assign);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if !call.args.is_empty() {
            if let Expr::Path(ep) = &*call.func {
                if let Some(target_idx) = self.resolver.resolve_path_to_fn(
                    &ep.path,
                    &self.func.rel_file,
                    &self.func.short_type,
                ) {
                    let target_fn = self.resolver.ctx.funcs[target_idx].clone();
                    for (i, arg) in call.args.iter().enumerate() {
                        if let Some(param) = target_fn.params.get(i) {
                            let param_key =
                                format!("param:{}#{}", target_fn.symbol_id, param.name);
                            self.resolver.register_rhs_binding(
                                &param_key,
                                arg,
                                &self.func.rel_file,
                                &self.func.module_path,
                                Some(self.func),
                                Some(self.scope),
                            );
                        }
                    }
                }
            }
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, mc: &'ast syn::ExprMethodCall) {
        let m_name = mc.method.to_string();
        // Support `STATIC_CALLBACK.set(...)` (`OnceLock::set`) or `*STATIC_CALLBACK.lock().unwrap() = ...`
        if m_name == "set" && mc.args.len() == 1 {
            if let Some(static_name) = extract_root_static_ident(&mc.receiver) {
                if self.resolver.ctx.statics_by_name.contains_key(&static_name) {
                    let lhs_key = format!("static:{}", static_name);
                    self.resolver.register_rhs_binding(
                        &lhs_key,
                        &mc.args[0],
                        &self.func.rel_file,
                        &self.func.module_path,
                        Some(self.func),
                        Some(self.scope),
                    );
                }
            }
        } else if !mc.args.is_empty() {
            if let Some(res) = self.resolver.resolve_method_call(mc, self.func, self.scope) {
                for unit in res.targets {
                    if let TargetUnit::Func(target_idx) = unit {
                        let target_fn = self.resolver.ctx.funcs[target_idx].clone();
                        for (i, arg) in mc.args.iter().enumerate() {
                            if let Some(param) = target_fn.params.get(i) {
                                let param_key =
                                    format!("param:{}#{}", target_fn.symbol_id, param.name);
                                self.resolver.register_rhs_binding(
                                    &param_key,
                                    arg,
                                    &self.func.rel_file,
                                    &self.func.module_path,
                                    Some(self.func),
                                    Some(self.scope),
                                );
                            }
                        }
                    }
                }
            }
        }
        visit::visit_expr_method_call(self, mc);
    }
}

fn extract_root_static_ident(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Path(ep) => ep.path.segments.last().map(|s| s.ident.to_string()),
        Expr::MethodCall(mc) => extract_root_static_ident(&mc.receiver),
        Expr::Reference(er) => extract_root_static_ident(&er.expr),
        Expr::Unary(eu) => extract_root_static_ident(&eu.expr),
        Expr::Paren(ep) => extract_root_static_ident(&ep.expr),
        _ => None,
    }
}

fn bind_pattern_vars(pat: &Pat, ty: &TypeRef, scope: &mut HashMap<String, TypeRef>) {
    match pat {
        Pat::Ident(pi) => {
            let name = pi.ident.to_string();
            if !matches!(name.as_str(), "None" | "_") {
                scope.insert(name, ty.clone());
            }
        }
        Pat::Reference(pr) => bind_pattern_vars(&pr.pat, ty, scope),
        Pat::Type(pt) => bind_pattern_vars(&pt.pat, ty, scope),
        Pat::Tuple(ptuple) => {
            if let TypeRef::Tuple(elems) = ty {
                for (i, sub) in ptuple.elems.iter().enumerate() {
                    if let Some(sub_ty) = elems.get(i) {
                        bind_pattern_vars(sub, sub_ty, scope);
                    }
                }
            }
        }
        Pat::TupleStruct(pts) => {
            let pat_name = pts
                .path
                .segments
                .last()
                .map(|s| s.ident.to_string())
                .unwrap_or_default();
            if matches!(pat_name.as_str(), "Some" | "Ok") && pts.elems.len() == 1 {
                let unwrapped = unwrap_result_or_option_or_future(ty.clone());
                bind_pattern_vars(&pts.elems[0], &unwrapped, scope);
            }
        }
        _ => {}
    }
}

fn extract_pat_type_annotation(pat: &Pat, bounds: &HashMap<String, String>) -> Option<TypeRef> {
    if let Pat::Type(pt) = pat {
        return Some(parse_type_ref(&pt.ty, bounds));
    }
    None
}

fn unwrap_result_or_option_or_future(ty: TypeRef) -> TypeRef {
    if let TypeRef::Named { ref name, ref args } = ty {
        if matches!(name.as_str(), "Option" | "Result" | "Poll") && !args.is_empty() {
            return args[0].clone();
        }
    }
    ty
}

fn unwrap_map_or_slice_get_type(ty: &TypeRef) -> Option<TypeRef> {
    if let TypeRef::Named { name, args } = ty {
        if matches!(name.as_str(), "HashMap" | "BTreeMap" | "DashMap" | "IndexMap")
            && args.len() >= 2
        {
            return Some(args[1].clone());
        }
        if matches!(name.as_str(), "Vec" | "VecDeque" | "Slice" | "Array") && !args.is_empty() {
            return Some(args[0].clone());
        }
    }
    None
}

fn unwrap_collection_elem_type(ty: &TypeRef) -> Option<TypeRef> {
    if let TypeRef::Named { name, args } = ty {
        if matches!(
            name.as_str(),
            "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "Slice" | "Array" | "Receiver" | "UnboundedReceiver"
        ) && !args.is_empty()
        {
            return Some(args[0].clone());
        }
    }
    None
}

fn extract_channel_sender_msg_type(ty: &TypeRef) -> Option<String> {
    if let TypeRef::Named { name, args } = ty {
        if matches!(
            name.as_str(),
            "Sender" | "UnboundedSender" | "SyncSender"
        ) && !args.is_empty()
        {
            return primary_name_of_typeref(&args[0]).map(|s| s.to_string());
        }
    }
    None
}

fn extract_channel_receiver_msg_type(ty: &TypeRef) -> Option<String> {
    if let TypeRef::Named { name, args } = ty {
        if matches!(name.as_str(), "Receiver" | "UnboundedReceiver") && !args.is_empty() {
            return primary_name_of_typeref(&args[0]).map(|s| s.to_string());
        }
    }
    None
}

fn body_calls_recv(block: &syn::Block) -> bool {
    struct RecvChecker {
        found: bool,
    }
    impl<'ast> Visit<'ast> for RecvChecker {
        fn visit_expr_method_call(&mut self, mc: &'ast syn::ExprMethodCall) {
            if matches!(
                mc.method.to_string().as_str(),
                "recv" | "blocking_recv" | "try_recv"
            ) {
                self.found = true;
            }
            visit::visit_expr_method_call(self, mc);
        }
    }
    let mut checker = RecvChecker { found: false };
    checker.visit_block(block);
    checker.found
}

fn substitute_first_type_arg_from_receiver(ret_ty: &mut TypeRef, recv_ty: &TypeRef) {
    let recv_first_arg = match recv_ty {
        TypeRef::Named { args, .. } if !args.is_empty() => Some(args[0].clone()),
        _ => None,
    };
    let Some(concrete_arg) = recv_first_arg else {
        return;
    };

    fn walk_sub(cur: &mut TypeRef, replacement: &TypeRef) {
        match cur {
            TypeRef::Named { name, args } => {
                // Single-letter or `T*` generic type parameter (e.g. `TSession`, `TAppSession`, `T`)
                if name == "T"
                    || (name.starts_with('T')
                        && name.len() >= 2
                        && name.chars().nth(1).map(|c| c.is_uppercase()).unwrap_or(false))
                {
                    *cur = replacement.clone();
                    return;
                }
                for a in args {
                    walk_sub(a, replacement);
                }
            }
            TypeRef::ImplTrait(_) => {
                *cur = replacement.clone();
            }
            TypeRef::Tuple(elems) => {
                for e in elems {
                    walk_sub(e, replacement);
                }
            }
            _ => {}
        }
    }

    walk_sub(ret_ty, &concrete_arg);
}

fn extract_turbofish_first_type(
    seg: &syn::PathSegment,
    bounds: &HashMap<String, String>,
) -> Option<TypeRef> {
    if let syn::PathArguments::AngleBracketed(ab) = &seg.arguments {
        for ga in &ab.args {
            if let syn::GenericArgument::Type(t) = ga {
                return Some(parse_type_ref(t, bounds));
            }
        }
    }
    None
}

pub fn primary_name_of_typeref(ty: &TypeRef) -> Option<&str> {
    match ty {
        TypeRef::Named { name, .. } => Some(name.as_str()),
        TypeRef::DynTrait(tr) | TypeRef::ImplTrait(tr) => Some(tr.as_str()),
        _ => None,
    }
}

fn collect_workspace_type_names_from_ref(ty: &TypeRef, out: &mut Vec<(String, bool)>) {
    match ty {
        TypeRef::DynTrait(tr) | TypeRef::ImplTrait(tr) => {
            out.push((tr.clone(), true));
        }
        TypeRef::Named { name, args } => {
            if !matches!(
                name.as_str(),
                "Option"
                    | "Result"
                    | "Vec"
                    | "VecDeque"
                    | "HashMap"
                    | "BTreeMap"
                    | "HashSet"
                    | "BTreeSet"
                    | "String"
                    | "str"
                    | "Slice"
                    | "Array"
                    | "Sender"
                    | "Receiver"
                    | "UnboundedSender"
                    | "UnboundedReceiver"
                    | "SyncSender"
            ) {
                out.push((name.clone(), false));
            }
            for a in args {
                collect_workspace_type_names_from_ref(a, out);
            }
        }
        TypeRef::Tuple(elems) => {
            for e in elems {
                collect_workspace_type_names_from_ref(e, out);
            }
        }
        _ => {}
    }
}

pub fn unwrap_parens_expr(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Paren(ep) => expr = &ep.expr,
            Expr::Group(eg) => expr = &eg.expr,
            _ => return expr,
        }
    }
}

fn unwrap_wrapper_calls(mut expr: &Expr) -> &Expr {
    loop {
        expr = unwrap_parens_expr(expr);
        if let Expr::Call(call) = expr {
            if let Expr::Path(ep) = &*call.func {
                let segs: Vec<String> =
                    ep.path.segments.iter().map(|s| s.ident.to_string()).collect();
                if ((segs.len() == 2
                    && matches!(segs[0].as_str(), "Box" | "Arc" | "Rc" | "Mutex" | "RwLock")
                    && segs[1] == "new")
                    || (segs.len() == 1 && segs[0] == "Some"))
                    && call.args.len() == 1
                {
                    expr = &call.args[0];
                    continue;
                }
            }
        }
        return expr;
    }
}

fn unwrap_block_single_expr(mut expr: &Expr) -> &Expr {
    if let Expr::Block(eb) = expr {
        if eb.block.stmts.len() == 1 {
            match &eb.block.stmts[0] {
                Stmt::Expr(inner, _) => expr = inner,
                _ => {}
            }
        }
    }
    expr
}

fn unwrap_await_and_try(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Await(ea) => expr = &ea.base,
            Expr::Try(et) => expr = &et.expr,
            Expr::Paren(ep) => expr = &ep.expr,
            _ => return expr,
        }
    }
}

#[allow(dead_code)]
fn _keep_type_name_helper() {
    let _ = extract_primary_type_name;
}
