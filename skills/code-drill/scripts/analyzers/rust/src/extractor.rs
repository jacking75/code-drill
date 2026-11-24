use crate::models::{
    CallSiteInfo, DrillGraph, DrillMetadata, DrillStats, SearchMatchItem, SearchResponse,
    SymbolDefinition, TreeNode,
};
use crate::resolver::{
    unwrap_parens_expr, ResolvedTargets, SymbolResolver, TargetUnit,
};
use crate::workspace::{to_forward_slashes, FnEntry, TypeEntry, TypeRef, WorkspaceContext};
use proc_macro2::{Span, TokenStream, TokenTree};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, Item, Type};

pub struct CallExtractor<'a> {
    pub ctx: &'a WorkspaceContext,
    pub resolver: &'a SymbolResolver<'a>,
}

impl<'a> CallExtractor<'a> {
    pub fn new(ctx: &'a WorkspaceContext, resolver: &'a SymbolResolver<'a>) -> Self {
        Self { ctx, resolver }
    }

    // ========================================================================
    // 1. Symbol Search (`search` command)
    // ========================================================================

    pub fn search_symbols(&self, query: &str, kind_filter: &str, limit: usize) -> SearchResponse {
        let q = query.trim();
        let mut matches = Vec::new();
        let include_types = matches!(kind_filter, "all" | "class" | "type");
        let include_methods = matches!(kind_filter, "all" | "method");

        if include_types {
            for t in &self.ctx.types {
                let full_name = format!("{}::{}", t.module_path, t.name);
                if !matches_query(&t.name, &t.name, &full_name, q) {
                    continue;
                }
                matches.push(SearchMatchItem {
                    symbol_id: t.symbol_id.clone(),
                    kind: t.kind.clone(),
                    name: t.name.clone(),
                    full_name: t.name.clone(),
                    signature: self.first_line_signature(&t.file_path, t.start_line, &t.name),
                    file_path: t.rel_file.clone(),
                    line: t.start_line,
                });
            }
        }

        if include_methods {
            for f in &self.ctx.funcs {
                let qual_short = if f.short_type.is_empty() {
                    f.name.clone()
                } else {
                    format!("{}.{}", f.short_type, f.name)
                };
                let full_name = format!("{}::{}", f.module_path, qual_short);
                if !matches_query(&f.name, &qual_short, &full_name, q) {
                    continue;
                }
                let kind = if f.short_type.is_empty() {
                    "Function"
                } else {
                    "Method"
                };
                matches.push(SearchMatchItem {
                    symbol_id: f.symbol_id.clone(),
                    kind: kind.to_string(),
                    name: f.name.clone(),
                    full_name: qual_short,
                    signature: self.first_line_signature(&f.file_path, f.start_line, &f.name),
                    file_path: f.rel_file.clone(),
                    line: f.start_line,
                });
            }
        }

        matches.sort_by(|a, b| {
            let sa = score_match(a, q);
            let sb = score_match(b, q);
            sa.cmp(&sb)
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
        });

        if limit > 0 && matches.len() > limit {
            matches.truncate(limit);
        }

        SearchResponse {
            project_root: to_forward_slashes(&self.ctx.root_path),
            query: query.to_string(),
            matches,
        }
    }

    // ========================================================================
    // 2. Flow Graph Extraction (`extract` command)
    // ========================================================================

    pub fn extract_flow_graph(
        &self,
        entry_specs: &[String],
        title: Option<&str>,
        user_query: Option<&str>,
    ) -> Result<DrillGraph, String> {
        let mut root_units = Vec::new();
        let mut seen_roots = HashSet::new();

        for spec in entry_specs {
            for resolved in self.resolve_entry_spec(spec) {
                let id = self.resolver.get_symbol_id(&resolved);
                if !id.is_empty() && seen_roots.insert(id) {
                    root_units.push(resolved);
                }
            }
        }

        if root_units.is_empty() {
            return Err(format!(
                "No matching Rust entry symbol found for: {}. Run 'search --lang rust' first to inspect symbol names.",
                entry_specs.join(", ")
            ));
        }

        let mut definitions: BTreeMap<String, SymbolDefinition> = BTreeMap::new();
        let mut queue: VecDeque<TargetUnit> = VecDeque::new();
        let mut enqueued: HashSet<String> = HashSet::new();

        for ru in &root_units {
            let id = self.resolver.get_symbol_id(ru);
            if enqueued.insert(id) {
                queue.push_back(ru.clone());
            }
        }

        while let Some(unit) = queue.pop_front() {
            let sym_id = self.resolver.get_symbol_id(&unit);
            if definitions.contains_key(&sym_id) {
                continue;
            }

            let (maybe_def, discovered) = match &unit {
                TargetUnit::Func(idx) => self.build_fn_definition(&self.ctx.funcs[*idx]),
                TargetUnit::Type(idx) => self.build_type_definition(&self.ctx.types[*idx]),
                TargetUnit::Closure(idx) => {
                    self.build_closure_definition(&self.resolver.closures[*idx])
                }
            };

            if let Some(def) = maybe_def {
                definitions.insert(sym_id, def);
                for next in discovered {
                    let nid = self.resolver.get_symbol_id(&next);
                    if !nid.is_empty() && enqueued.insert(nid) {
                        queue.push_back(next);
                    }
                }
            }
        }

        // Expand initial call-flow TreeNodes
        let mut next_seq: usize = 1;
        let mut primary_by_sym: HashMap<String, String> = HashMap::new();
        let mut nodes_list: Vec<TreeNode> = Vec::new();
        let mut root_node_ids: Vec<String> = Vec::new();

        #[allow(clippy::too_many_arguments)]
        fn expand_tree(
            sym_id: &str,
            parent_node_id: Option<String>,
            via_cs: Option<&CallSiteInfo>,
            impl_idx: usize,
            impl_count: usize,
            depth: usize,
            ancestors: &HashSet<String>,
            definitions: &BTreeMap<String, SymbolDefinition>,
            next_seq: &mut usize,
            primary_by_sym: &mut HashMap<String, String>,
            nodes_list: &mut Vec<TreeNode>,
            root_node_ids: &mut Vec<String>,
        ) {
            let Some(def) = definitions.get(sym_id) else {
                return;
            };

            let node_id = format!("node_{}", *next_seq);
            *next_seq += 1;

            let is_cycle = ancestors.contains(sym_id);
            let first_id = primary_by_sym.get(sym_id).cloned();
            let already_seen = first_id.is_some();
            let is_dup = already_seen || is_cycle;

            if !already_seen {
                primary_by_sym.insert(sym_id.to_string(), node_id.clone());
            }

            let hl_line = via_cs
                .and_then(|cs| cs.target_member_lines.as_ref())
                .and_then(|m| m.get(sym_id).copied());

            let tree_node = TreeNode {
                node_id: node_id.clone(),
                symbol_id: sym_id.to_string(),
                parent_node_id: parent_node_id.clone(),
                via_call_site_id: via_cs.map(|c| c.call_site_id.clone()),
                link_kind: via_cs
                    .map(|c| c.link_kind.clone())
                    .unwrap_or_else(|| "root".to_string()),
                via_line: via_cs.map(|c| c.line),
                via_callee_text: via_cs.map(|c| c.callee_text.clone()),
                highlight_line: hl_line,
                dispatch_kind: via_cs
                    .map(|c| c.dispatch_kind.clone())
                    .unwrap_or_else(|| "root".to_string()),
                declared_symbol: via_cs.map(|c| c.declared_symbol.clone()),
                implementation_index: impl_idx,
                implementation_count: impl_count,
                depth,
                is_duplicate: is_dup,
                is_cycle,
                primary_node_id: if is_dup { first_id } else { None },
                initially_collapsed: is_dup,
                edge_note: via_cs
                    .map(|c| c.edge_note.clone())
                    .unwrap_or_default(),
                child_node_ids: Vec::new(),
            };
            nodes_list.push(tree_node);

            if let Some(ref pid) = parent_node_id {
                if let Some(parent_obj) = nodes_list.iter_mut().find(|n| &n.node_id == pid) {
                    parent_obj.child_node_ids.push(node_id.clone());
                }
            } else {
                root_node_ids.push(node_id.clone());
            }

            if is_dup {
                return;
            }

            if is_type_kind(&def.kind) && depth > 0 {
                return;
            }

            let mut next_anc = ancestors.clone();
            next_anc.insert(sym_id.to_string());

            for cs in &def.call_sites {
                if cs.link_kind != "call" && depth > 0 {
                    continue;
                }
                if cs.link_kind != "call" && !matches!(def.kind.as_str(), "Struct" | "Class" | "Enum") {
                    continue;
                }

                let valid_targets: Vec<&String> = cs
                    .target_symbol_ids
                    .iter()
                    .filter(|tid| definitions.contains_key(*tid))
                    .collect();
                let total = valid_targets.len();
                for (i, tid) in valid_targets.into_iter().enumerate() {
                    expand_tree(
                        tid,
                        Some(node_id.clone()),
                        Some(cs),
                        i + 1,
                        total,
                        depth + 1,
                        &next_anc,
                        definitions,
                        next_seq,
                        primary_by_sym,
                        nodes_list,
                        root_node_ids,
                    );
                }
            }
        }

        for ru in &root_units {
            let rid = self.resolver.get_symbol_id(ru);
            expand_tree(
                &rid,
                None,
                None,
                1,
                1,
                0,
                &HashSet::new(),
                &definitions,
                &mut next_seq,
                &mut primary_by_sym,
                &mut nodes_list,
                &mut root_node_ids,
            );
        }

        let final_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| self.build_default_title(&root_units, &definitions));

        let final_query = user_query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| entry_specs.join(", "));

        Ok(DrillGraph {
            schema_version: "1.0".to_string(),
            metadata: DrillMetadata {
                title: final_title,
                query: final_query,
                language: "rust".to_string(),
                project_root: to_forward_slashes(&self.ctx.root_path),
                generated_at: iso_timestamp_now(),
                summary: String::new(),
                root_node_ids,
                stats: DrillStats {
                    definition_count: definitions.len(),
                    node_count: nodes_list.len(),
                    analyzed_file_count: self.ctx.analyzed_files.len(),
                },
            },
            definitions,
            nodes: nodes_list,
        })
    }

    // ========================================================================
    // 3. Entry Point Resolution (`Type::method`, `Type.method`, `file.rs:line`)
    // ========================================================================

    fn resolve_entry_spec(&self, spec: &str) -> Vec<TargetUnit> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        // 1. Exact symbolId match
        if let Some(&idx) = self.ctx.funcs_by_id.get(trimmed) {
            return vec![TargetUnit::Func(idx)];
        }
        if let Some(&idx) = self.ctx.types_by_id.get(trimmed) {
            return vec![TargetUnit::Type(idx)];
        }

        // 2. `file.rs:line` syntax (watch out for `Type::method` double colons!)
        if let Some(colon_idx) = trimmed.rfind(':') {
            let before = &trimmed[..colon_idx];
            let after = &trimmed[colon_idx + 1..];
            if !before.ends_with(':') {
                if let Ok(target_line) = after.parse::<usize>() {
                    let file_part = before.replace('\\', "/").to_lowercase();
                    for (idx, f) in self.ctx.funcs.iter().enumerate() {
                        if f.rel_file.to_lowercase().ends_with(&file_part)
                            && target_line >= f.start_line
                            && target_line <= f.end_line
                        {
                            return vec![TargetUnit::Func(idx)];
                        }
                    }
                    for (idx, t) in self.ctx.types.iter().enumerate() {
                        if t.rel_file.to_lowercase().ends_with(&file_part)
                            && target_line >= t.start_line
                            && target_line <= t.end_line
                        {
                            return vec![TargetUnit::Type(idx)];
                        }
                    }
                }
            }
        }

        // Normalize `MainServer::send_data` or `MainServer.SendData` (also support camelCase/PascalCase -> snake_case fuzzy match!)
        let mut clean = trimmed.to_string();
        if let Some(p_idx) = clean.find('(') {
            clean.truncate(p_idx);
        }
        let clean = clean.trim().replace("::", ".");
        let clean_lower = clean.to_lowercase();
        let clean_norm = normalize_ident_key(&clean); // strips `_` and lowercases so `SendData` matches `send_data`!

        // Check `TraitName.method_name` entry -> expand to all concrete implementations!
        if let Some(dot_idx) = clean.rfind('.') {
            let left = &clean[..dot_idx];
            let right = &clean[dot_idx + 1..];
            let right_norm = normalize_ident_key(right);
            for t in &self.ctx.types {
                if t.kind == "Interface" && normalize_ident_key(&t.name) == normalize_ident_key(left)
                {
                    if let Item::Trait(ref tr_ast) = t.ast_item {
                        for ti in &tr_ast.items {
                            if let syn::TraitItem::Fn(tfn) = ti {
                                let m_name = tfn.sig.ident.to_string();
                                if normalize_ident_key(&m_name) == right_norm {
                                    let impls =
                                        self.resolver.find_trait_method_impls(&t.name, &m_name);
                                    if !impls.is_empty() {
                                        return impls;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut exact_funcs = Vec::new();
        let mut norm_qual_funcs = Vec::new();
        let mut norm_short_funcs = Vec::new();

        for (idx, f) in self.ctx.funcs.iter().enumerate() {
            let qual = if f.short_type.is_empty() {
                f.name.clone()
            } else {
                format!("{}.{}", f.short_type, f.name)
            };
            let mod_qual = format!(
                "{}.{}",
                f.module_path.replace("::", "."),
                qual
            );

            if qual == clean || mod_qual == clean {
                exact_funcs.push(TargetUnit::Func(idx));
            } else if qual.to_lowercase() == clean_lower
                || normalize_ident_key(&qual) == clean_norm
                || mod_qual.to_lowercase().ends_with(&format!(".{}", clean_lower))
            {
                norm_qual_funcs.push(TargetUnit::Func(idx));
            } else if f.name == clean {
                norm_short_funcs.insert(0, TargetUnit::Func(idx));
            } else if normalize_ident_key(&f.name) == clean_norm {
                norm_short_funcs.push(TargetUnit::Func(idx));
            }
        }

        if !exact_funcs.is_empty() {
            return exact_funcs;
        }
        if !norm_qual_funcs.is_empty() {
            return norm_qual_funcs;
        }
        if !norm_short_funcs.is_empty() {
            return norm_short_funcs;
        }

        // Struct / Enum / Trait type entry
        for (idx, t) in self.ctx.types.iter().enumerate() {
            if normalize_ident_key(&t.name) == clean_norm {
                if t.kind == "Interface" {
                    if let Some(impls) = self.ctx.trait_implementors.get(&t.name) {
                        let mut expanded = Vec::new();
                        for imp in impls {
                            if let Some(t_indices) = self.ctx.types_by_name.get(imp) {
                                for &ti in t_indices {
                                    expanded.push(TargetUnit::Type(ti));
                                }
                            }
                        }
                        if !expanded.is_empty() {
                            return expanded;
                        }
                    }
                }
                return vec![TargetUnit::Type(idx)];
            }
        }

        Vec::new()
    }

    // ========================================================================
    // 4. SymbolDefinition & CallSite Builders
    // ========================================================================

    fn build_fn_definition(&self, func: &FnEntry) -> (Option<SymbolDefinition>, Vec<TargetUnit>) {
        let (clean_lines, dedent_spaces) =
            self.extract_dedented_lines(&func.file_path, func.start_line, func.end_line);
        if clean_lines.is_empty() {
            return (None, Vec::new());
        }

        let mut discovered = Vec::new();
        let mut containing_type_sym_id = None;

        if !func.short_type.is_empty() {
            if let Some(indices) = self.ctx.types_by_name.get(&func.short_type) {
                if let Some(&t_idx) = indices.first() {
                    containing_type_sym_id = Some(self.ctx.types[t_idx].symbol_id.clone());
                    discovered.push(TargetUnit::Type(t_idx));
                }
            }
        }

        let mut raw_cands = Vec::new();

        // Collect type links in signature parameters & return type
        for p in &func.params {
            // Note: parameter & return type AST spans are visited via block/signature helper below
            let _ = p;
        }

        if let Some(ref block) = func.block {
            let scope = self.resolver.build_fn_local_scope(func, block);
            let mut visitor = LinkCollectorVisitor {
                extractor: self,
                func,
                scope: &scope,
                exclude_self_type_id: None,
                candidates: &mut raw_cands,
            };
            visitor.visit_block(block);
        }

        let (call_sites, inner_disc) = self.finalize_call_sites(
            raw_cands,
            &func.file_path,
            func.start_line,
            func.end_line,
            dedent_spaces,
        );
        discovered.extend(inner_disc);

        let kind = if func.short_type.is_empty() {
            "Function"
        } else {
            "Method"
        };
        let mut modifiers = Vec::new();
        if func.is_pub {
            modifiers.push("pub".to_string());
        }
        if func.is_async {
            modifiers.push("async".to_string());
        }

        let impl_ifaces = func
            .implemented_trait
            .as_ref()
            .map(|tr| vec![format!("{}.{}", tr, func.name)])
            .unwrap_or_default();

        let def = SymbolDefinition {
            symbol_id: func.symbol_id.clone(),
            name: func.name.clone(),
            containing_type: func.module_path.clone(),
            short_type: func.short_type.clone(),
            containing_type_symbol_id: containing_type_sym_id,
            signature: first_clean_sig(&clean_lines, &func.name),
            kind: kind.to_string(),
            modifiers,
            implemented_interfaces: impl_ifaces,
            overrides_symbol: None,
            language: "rust".to_string(),
            file_path: func.rel_file.clone(),
            start_line: func.start_line,
            end_line: func.end_line,
            code: clean_lines.join("\n"),
            summary: String::new(),
            category: classify_rust_category(&func.short_type, &func.name, &func.module_path),
            call_sites,
        };

        (Some(def), discovered)
    }

    fn build_closure_definition(
        &self,
        cl: &crate::workspace::ClosureEntry,
    ) -> (Option<SymbolDefinition>, Vec<TargetUnit>) {
        let (clean_lines, dedent_spaces) =
            self.extract_dedented_lines(&cl.file_path, cl.start_line, cl.end_line);
        if clean_lines.is_empty() {
            return (None, Vec::new());
        }

        let synthetic_fn = FnEntry {
            symbol_id: cl.symbol_id.clone(),
            name: cl.name.clone(),
            short_type: cl.enclosing_self_type.clone().unwrap_or_default(),
            implemented_trait: None,
            module_path: cl.module_path.clone(),
            file_path: cl.file_path.clone(),
            rel_file: cl.rel_file.clone(),
            start_line: cl.start_line,
            end_line: cl.end_line,
            is_pub: false,
            is_async: false,
            has_self: cl.enclosing_self_type.is_some(),
            params: Vec::new(),
            return_type: None,
            generic_bounds: HashMap::new(),
            block: None,
        };

        let mut scope = HashMap::new();
        if let Some(ref st) = cl.enclosing_self_type {
            scope.insert(
                "self".to_string(),
                TypeRef::Named {
                    name: st.clone(),
                    args: Vec::new(),
                },
            );
        }

        let mut raw_cands = Vec::new();
        let mut visitor = LinkCollectorVisitor {
            extractor: self,
            func: &synthetic_fn,
            scope: &scope,
            exclude_self_type_id: None,
            candidates: &mut raw_cands,
        };
        visitor.visit_expr(&cl.closure_expr.body);

        let (call_sites, discovered) = self.finalize_call_sites(
            raw_cands,
            &cl.file_path,
            cl.start_line,
            cl.end_line,
            dedent_spaces,
        );

        let def = SymbolDefinition {
            symbol_id: cl.symbol_id.clone(),
            name: cl.name.clone(),
            containing_type: cl.module_path.clone(),
            short_type: String::new(),
            containing_type_symbol_id: None,
            signature: first_clean_sig(&clean_lines, &cl.name),
            kind: "Lambda".to_string(),
            modifiers: Vec::new(),
            implemented_interfaces: Vec::new(),
            overrides_symbol: None,
            language: "rust".to_string(),
            file_path: cl.rel_file.clone(),
            start_line: cl.start_line,
            end_line: cl.end_line,
            code: clean_lines.join("\n"),
            summary: String::new(),
            category: "core".to_string(),
            call_sites,
        };

        (Some(def), discovered)
    }

    fn build_type_definition(&self, ty_ent: &TypeEntry) -> (Option<SymbolDefinition>, Vec<TargetUnit>) {
        let (clean_lines, dedent_spaces) =
            self.extract_dedented_lines(&ty_ent.file_path, ty_ent.start_line, ty_ent.end_line);
        if clean_lines.is_empty() {
            return (None, Vec::new());
        }

        let dummy_fn = FnEntry {
            symbol_id: ty_ent.symbol_id.clone(),
            name: ty_ent.name.clone(),
            short_type: ty_ent.name.clone(),
            implemented_trait: None,
            module_path: ty_ent.module_path.clone(),
            file_path: ty_ent.file_path.clone(),
            rel_file: ty_ent.rel_file.clone(),
            start_line: ty_ent.start_line,
            end_line: ty_ent.end_line,
            is_pub: ty_ent.is_pub,
            is_async: false,
            has_self: false,
            params: Vec::new(),
            return_type: None,
            generic_bounds: HashMap::new(),
            block: None,
        };

        let empty_scope = HashMap::new();
        let mut raw_cands = Vec::new();
        let mut visitor = LinkCollectorVisitor {
            extractor: self,
            func: &dummy_fn,
            scope: &empty_scope,
            exclude_self_type_id: Some(&ty_ent.symbol_id),
            candidates: &mut raw_cands,
        };
        visitor.visit_item(&ty_ent.ast_item);

        let (call_sites, discovered) = self.finalize_call_sites(
            raw_cands,
            &ty_ent.file_path,
            ty_ent.start_line,
            ty_ent.end_line,
            dedent_spaces,
        );

        let mut impl_ifaces = Vec::new();
        for (tr_name, impl_list) in &self.ctx.trait_implementors {
            if impl_list.contains(&ty_ent.name) {
                impl_ifaces.push(tr_name.clone());
            }
        }
        impl_ifaces.sort();

        let def = SymbolDefinition {
            symbol_id: ty_ent.symbol_id.clone(),
            name: ty_ent.name.clone(),
            containing_type: ty_ent.module_path.clone(),
            short_type: String::new(),
            containing_type_symbol_id: None,
            signature: first_clean_sig(&clean_lines, &ty_ent.name),
            kind: ty_ent.kind.clone(),
            modifiers: if ty_ent.is_pub {
                vec!["pub".to_string()]
            } else {
                Vec::new()
            },
            implemented_interfaces: impl_ifaces,
            overrides_symbol: self.ctx.deref_targets.get(&ty_ent.name).cloned(),
            language: "rust".to_string(),
            file_path: ty_ent.rel_file.clone(),
            start_line: ty_ent.start_line,
            end_line: ty_ent.end_line,
            code: clean_lines.join("\n"),
            summary: String::new(),
            category: classify_rust_category(&ty_ent.name, "", &ty_ent.module_path),
            call_sites,
        };

        (Some(def), discovered)
    }

    fn finalize_call_sites(
        &self,
        mut candidates: Vec<RawSpanCandidate>,
        file_path: &Path,
        start_line: usize,
        end_line: usize,
        dedent_spaces: usize,
    ) -> (Vec<CallSiteInfo>, Vec<TargetUnit>) {
        // Priority 1=call > 2=member > 3=type, then earliest line/col, then widest span
        candidates.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.start_char_col.cmp(&b.start_char_col))
                .then_with(|| b.end_char_col.cmp(&a.end_char_col))
        });

        let mut accepted: Vec<RawSpanCandidate> = Vec::new();
        for cand in candidates {
            if cand.end_char_col <= cand.start_char_col {
                continue;
            }
            let overlaps = accepted.iter().any(|ex| {
                ex.line == cand.line
                    && cand.start_char_col < ex.end_char_col
                    && ex.start_char_col < cand.end_char_col
            });
            if !overlaps {
                accepted.push(cand);
            }
        }

        accepted.sort_by(|a, b| {
            a.line
                .cmp(&b.line)
                .then_with(|| a.start_char_col.cmp(&b.start_char_col))
        });

        let Some(file_lines) = self.ctx.file_lines.get(file_path) else {
            return (Vec::new(), Vec::new());
        };

        let mut call_sites = Vec::new();
        let mut discovered = Vec::new();
        let mut seen_disc = HashSet::new();
        let mut cs_seq = 1;

        for hit in accepted {
            if hit.line < start_line || hit.line > end_line || hit.line - 1 >= file_lines.len() {
                continue;
            }
            let raw_line = &file_lines[hit.line - 1];
            let callee_text = slice_chars(raw_line, hit.start_char_col, hit.end_char_col);
            let callee_trimmed = callee_text.trim().to_string();
            if callee_trimmed.is_empty() {
                continue;
            }

            let exp_start_col0 = utf16_visual_col_from_char_idx(raw_line, hit.start_char_col);
            let exp_end_col0 = utf16_visual_col_from_char_idx(raw_line, hit.end_char_col);

            let rel_col1 = exp_start_col0.saturating_sub(dedent_spaces) + 1;
            let rel_end_col1 = (exp_end_col0.saturating_sub(dedent_spaces) + 1).max(rel_col1 + 1);

            let mut target_ids = Vec::new();
            for unit in &hit.resolved.targets {
                let tid = self.resolver.get_symbol_id(unit);
                if tid.is_empty() {
                    continue;
                }
                if !target_ids.contains(&tid) {
                    target_ids.push(tid.clone());
                }
                if seen_disc.insert(tid) {
                    discovered.push(unit.clone());
                }
            }

            if target_ids.is_empty() {
                continue;
            }

            call_sites.push(CallSiteInfo {
                call_site_id: format!("cs_{}", cs_seq),
                link_kind: hit.resolved.link_kind,
                line: hit.line,
                relative_line: hit.line - start_line,
                column: rel_col1,
                end_column: rel_end_col1,
                callee_text: callee_trimmed,
                expression_text: hit.expr_text,
                declared_symbol: hit.resolved.declared_symbol,
                dispatch_kind: hit.resolved.dispatch_kind,
                target_symbol_ids: target_ids,
                target_member_lines: hit.resolved.target_member_lines,
                edge_note: hit.resolved.edge_note,
            });
            cs_seq += 1;
        }

        (call_sites, discovered)
    }

    // ========================================================================
    // 5. Line & Column Helpers
    // ========================================================================

    fn extract_dedented_lines(
        &self,
        file_path: &Path,
        start_line: usize,
        end_line: usize,
    ) -> (Vec<String>, usize) {
        let Some(all_lines) = self.ctx.file_lines.get(file_path) else {
            return (Vec::new(), 0);
        };
        if all_lines.is_empty() || start_line == 0 {
            return (Vec::new(), 0);
        }
        let s_idx = (start_line - 1).min(all_lines.len() - 1);
        let e_idx = (end_line - 1).min(all_lines.len() - 1);
        if e_idx < s_idx {
            return (Vec::new(), 0);
        }

        let raw_slice = &all_lines[s_idx..=e_idx];
        let mut min_indent = usize::MAX;

        for line in raw_slice {
            let expanded = line.replace('\t', "    ");
            if expanded.trim().is_empty() {
                continue;
            }
            let spaces = expanded.chars().take_while(|&c| c == ' ').count();
            if spaces < min_indent {
                min_indent = spaces;
            }
        }
        if min_indent == usize::MAX {
            min_indent = 0;
        }

        let clean = raw_slice
            .iter()
            .map(|line| {
                let expanded = line.replace('\t', "    ");
                if expanded.trim().is_empty() {
                    String::new()
                } else {
                    expanded.chars().skip(min_indent).collect()
                }
            })
            .collect();

        (clean, min_indent)
    }

    fn first_line_signature(&self, file_path: &Path, start_line: usize, fallback: &str) -> String {
        if let Some(lines) = self.ctx.file_lines.get(file_path) {
            for idx in (start_line.saturating_sub(1))..lines.len().min(start_line + 3) {
                let trimmed = lines[idx].trim();
                if trimmed.starts_with("#[") || trimmed.is_empty() {
                    continue;
                }
                return trimmed.trim_end_matches('{').trim().to_string();
            }
        }
        fallback.to_string()
    }

    fn build_default_title(
        &self,
        roots: &[TargetUnit],
        defs: &BTreeMap<String, SymbolDefinition>,
    ) -> String {
        let names: Vec<String> = roots
            .iter()
            .map(|r| {
                let id = self.resolver.get_symbol_id(r);
                if let Some(d) = defs.get(&id) {
                    if d.short_type.is_empty() {
                        d.name.clone()
                    } else {
                        format!("{}.{}", d.short_type, d.name)
                    }
                } else {
                    self.resolver.get_qualified_display_name(r)
                }
            })
            .collect();
        format!("{} 호출 흐름", names.join(", "))
    }
}

struct RawSpanCandidate {
    priority: u8, // 1=call, 2=member, 3=type
    line: usize,
    start_char_col: usize,
    end_char_col: usize,
    expr_text: String,
    resolved: ResolvedTargets,
}

struct LinkCollectorVisitor<'r, 'a> {
    extractor: &'r CallExtractor<'a>,
    func: &'r FnEntry,
    scope: &'r HashMap<String, TypeRef>,
    exclude_self_type_id: Option<&'r str>,
    candidates: &'r mut Vec<RawSpanCandidate>,
}

impl<'r, 'a> LinkCollectorVisitor<'r, 'a> {
    fn push_span(&mut self, priority: u8, span: Span, expr_text: String, resolved: ResolvedTargets) {
        let s = span.start();
        let e = span.end();
        if s.line == 0 || s.line != e.line || e.column <= s.column {
            return;
        }
        self.candidates.push(RawSpanCandidate {
            priority,
            line: s.line,
            start_char_col: s.column,
            end_char_col: e.column,
            expr_text,
            resolved,
        });
    }
}

impl<'r, 'a, 'ast> Visit<'ast> for LinkCollectorVisitor<'r, 'a> {
    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        let start = closure.span().start();
        let span_key = (self.func.rel_file.clone(), start.line, start.column);
        // Skip descending into deferred callback closures that have their own standalone ClosureEntry card!
        // Inline closures (`iter().for_each(|x| ...)`, `thread::spawn(move || ...)`) remain transparent!
        if self.extractor.resolver.closure_by_span_key.contains_key(&span_key)
            && !self.func.symbol_id.contains("#closure@")
        {
            return;
        }
        visit::visit_expr_closure(self, closure);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        // Link `let` keyword when variable type is inferred (no explicit `: Type`) and resolves to a workspace type!
        if !matches!(local.pat, syn::Pat::Type(_)) {
            if let syn::Pat::Ident(ref pi) = local.pat {
                if let Some(inferred) = self.scope.get(&pi.ident.to_string()) {
                    if let Some(type_res) = self.extractor.resolver.resolve_type_ref(
                        inferred,
                        &self.func.rel_file,
                        self.exclude_self_type_id,
                    ) {
                        let label = format!("let ({})", type_res.declared_symbol);
                        self.push_span(3, local.let_token.span, label, type_res);
                    }
                }
            }
        }
        visit::visit_local(self, local);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Some(res) = self
            .extractor
            .resolver
            .resolve_call_expr(call, self.func, self.scope)
        {
            let hl_span = highlight_span_of_callee(&call.func);
            self.push_span(1, hl_span, String::new(), res);
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, mc: &'ast syn::ExprMethodCall) {
        if let Some(res) = self
            .extractor
            .resolver
            .resolve_method_call(mc, self.func, self.scope)
        {
            self.push_span(1, mc.method.span(), mc.method.to_string(), res);
        }
        visit::visit_expr_method_call(self, mc);
    }

    fn visit_expr_field(&mut self, ef: &'ast syn::ExprField) {
        if let syn::Member::Named(ref field_ident) = ef.member {
            if let Some(res) = self.extractor.resolver.resolve_field_access(
                ef,
                self.func,
                self.scope,
                self.exclude_self_type_id,
            ) {
                self.push_span(2, field_ident.span(), field_ident.to_string(), res);
            }
        }
        visit::visit_expr_field(self, ef);
    }

    fn visit_expr_struct(&mut self, es: &'ast syn::ExprStruct) {
        if let Some(seg) = es.path.segments.last() {
            let raw_name = seg.ident.to_string();
            let name = if raw_name == "Self" && !self.func.short_type.is_empty() {
                self.func.short_type.clone()
            } else {
                self.extractor
                    .resolver
                    .resolve_local_alias(&self.func.rel_file, &raw_name)
                    .to_string()
            };
            let ty_ref = TypeRef::Named {
                name,
                args: Vec::new(),
            };
            if let Some(res) = self.extractor.resolver.resolve_type_ref(
                &ty_ref,
                &self.func.rel_file,
                self.exclude_self_type_id,
            ) {
                self.push_span(3, seg.ident.span(), seg.ident.to_string(), res);
            }
        }
        visit::visit_expr_struct(self, es);
    }

    fn visit_expr_path(&mut self, ep: &'ast syn::ExprPath) {
        // 1. Enum variant access (`PacketId::ReqLogin`, `ErrorCode::None`)
        if let Some(enum_res) = self.extractor.resolver.resolve_enum_variant_path(
            &ep.path,
            &self.func.rel_file,
            self.exclude_self_type_id,
        ) {
            if let Some(last) = ep.path.segments.last() {
                self.push_span(2, last.ident.span(), last.ident.to_string(), enum_res);
            }
        }
        // 2. Function reference passed as value (`MainServer::send_data` - direct calls already take priority 1!)
        else if let Some(fn_idx) = self.extractor.resolver.resolve_path_to_fn(
            &ep.path,
            &self.func.rel_file,
            &self.func.short_type,
        ) {
            if let Some(last) = ep.path.segments.last() {
                let unit = TargetUnit::Func(fn_idx);
                let res = ResolvedTargets {
                    link_kind: "member".to_string(),
                    dispatch_kind: "member".to_string(),
                    declared_symbol: self.extractor.resolver.get_qualified_display_name(&unit),
                    targets: vec![unit],
                    target_member_lines: None,
                    edge_note: String::new(),
                };
                self.push_span(2, last.ident.span(), last.ident.to_string(), res);
            }
        }
        // 3. Static / Const workspace item whose type is a workspace type (`MAIN_LOGGER.error(...)`)
        else if let Some(last) = ep.path.segments.last() {
            let ident = last.ident.to_string();
            let resolved_ident = self
                .extractor
                .resolver
                .resolve_local_alias(&self.func.rel_file, &ident);
            if let Some(statics) = self.extractor.ctx.statics_by_name.get(resolved_ident) {
                if let Some(first_st) = statics.first() {
                    if let Some(mut res) = self.extractor.resolver.resolve_type_ref(
                        &first_st.ty,
                        &self.func.rel_file,
                        self.exclude_self_type_id,
                    ) {
                        res.link_kind = "member".to_string();
                        if res.dispatch_kind == "type" {
                            res.dispatch_kind = "member".to_string();
                        }
                        self.push_span(2, last.ident.span(), ident, res);
                    }
                }
            } else if ep.path.segments.len() >= 2 {
                // Also link type qualifier `ClientSession` in `ClientSession::create_index_pool(...)`!
                let owner_seg = &ep.path.segments[ep.path.segments.len() - 2];
                let owner_name = owner_seg.ident.to_string();
                let ty_ref = TypeRef::Named {
                    name: owner_name.clone(),
                    args: Vec::new(),
                };
                if let Some(type_res) = self.extractor.resolver.resolve_type_ref(
                    &ty_ref,
                    &self.func.rel_file,
                    self.exclude_self_type_id,
                ) {
                    self.push_span(3, owner_seg.ident.span(), owner_name, type_res);
                }
            }
        }

        visit::visit_expr_path(self, ep);
    }

    fn visit_type(&mut self, ty: &'ast Type) {
        match ty {
            Type::Path(tp) => {
                if let Some(last_seg) = tp.path.segments.last() {
                    let ty_ref = crate::workspace::parse_type_ref(ty, &self.func.generic_bounds);
                    // Only highlight the direct segment if it is itself a workspace type (not `Box`/`Vec`/`Option` wrapper)
                    let seg_name = last_seg.ident.to_string();
                    let resolved_seg = self
                        .extractor
                        .resolver
                        .resolve_local_alias(&self.func.rel_file, &seg_name);
                    if self.extractor.resolver.is_workspace_type_name(resolved_seg)
                        || self.func.generic_bounds.contains_key(&seg_name)
                    {
                        if let Some(res) = self.extractor.resolver.resolve_type_ref(
                            &ty_ref,
                            &self.func.rel_file,
                            self.exclude_self_type_id,
                        ) {
                            self.push_span(3, last_seg.ident.span(), seg_name, res);
                        }
                    }
                }
            }
            Type::TraitObject(tobj) => {
                for b in &tobj.bounds {
                    if let syn::TypeParamBound::Trait(tb) = b {
                        if let Some(seg) = tb.path.segments.last() {
                            let tr_name = seg.ident.to_string();
                            let ty_ref = TypeRef::DynTrait(tr_name.clone());
                            if let Some(res) = self.extractor.resolver.resolve_type_ref(
                                &ty_ref,
                                &self.func.rel_file,
                                self.exclude_self_type_id,
                            ) {
                                self.push_span(3, seg.ident.span(), tr_name, res);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        visit::visit_type(self, ty);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // Scan macro token streams (e.g. `tracing::error!(...)`, `println!(...)`, `tokio::select! { ... }`)
        // for embedded method calls `.foo(...)` or `Type::bar(...)`!
        self.scan_macro_tokens(&mac.tokens);
        visit::visit_macro(self, mac);
    }
}

impl<'r, 'a> LinkCollectorVisitor<'r, 'a> {
    fn scan_macro_tokens(&mut self, ts: &TokenStream) {
        // Try parsing comma-separated expressions first (covers `println!("{}", self.fmt_msg())`, `error!("{}", err)`)
        if let Ok(exprs) =
            syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated_str_fallback(ts)
        {
            for expr in &exprs {
                self.visit_expr(expr);
            }
            return;
        }
        // Recursively inspect nested groups (`{ ... }`, `( ... )`) inside `tokio::select!` etc.
        for tt in ts.clone() {
            if let TokenTree::Group(g) = tt {
                if let Ok(block_expr) = syn::parse2::<Expr>(g.stream()) {
                    self.visit_expr(&block_expr);
                } else {
                    self.scan_macro_tokens(&g.stream());
                }
            }
        }
    }
}

trait ParseTerminatedHelper: Sized {
    fn parse_terminated_str_fallback(ts: &TokenStream) -> syn::Result<Self>;
}

impl ParseTerminatedHelper for syn::punctuated::Punctuated<Expr, syn::Token![,]> {
    fn parse_terminated_str_fallback(ts: &TokenStream) -> syn::Result<Self> {
        use syn::parse::Parser;
        Self::parse_terminated.parse2(ts.clone())
    }
}

fn highlight_span_of_callee(func_expr: &Expr) -> Span {
    let clean = unwrap_parens_expr(func_expr);
    match clean {
        Expr::Path(ep) => ep
            .path
            .segments
            .last()
            .map(|s| s.ident.span())
            .unwrap_or_else(|| ep.span()),
        Expr::Field(ef) => match &ef.member {
            syn::Member::Named(id) => id.span(),
            syn::Member::Unnamed(idx) => idx.span,
        },
        _ => clean.span(),
    }
}

fn slice_chars(s: &str, start_char: usize, end_char: usize) -> String {
    s.chars()
        .skip(start_char)
        .take(end_char.saturating_sub(start_char))
        .collect()
}

fn utf16_visual_col_from_char_idx(raw_line: &str, char_idx: usize) -> usize {
    let mut col = 0;
    for ch in raw_line.chars().take(char_idx) {
        if ch == '\t' {
            col += 4;
        } else {
            col += ch.len_utf16();
        }
    }
    col
}

fn first_clean_sig(lines: &[String], fallback: &str) -> String {
    for line in lines {
        let t = line.trim();
        if t.is_empty() || t.starts_with("#[") {
            continue;
        }
        return t.trim_end_matches('{').trim().to_string();
    }
    fallback.to_string()
}

fn is_type_kind(kind: &str) -> bool {
    matches!(
        kind,
        "Class" | "Struct" | "Enum" | "Interface" | "Record" | "TypeAlias" | "Namespace"
    )
}

fn classify_rust_category(short_type: &str, fn_name: &str, mod_path: &str) -> String {
    let combined = format!("{}.{}.{}", short_type, fn_name, mod_path).to_lowercase();
    if combined.contains("log") || combined.contains("trace") {
        return "logger".to_string();
    }
    if short_type.to_lowercase().ends_with("handler")
        || fn_name.to_lowercase().ends_with("handler")
    {
        return "handler".to_string();
    }
    if mod_path.to_lowercase().contains("util") || short_type.to_lowercase().ends_with("helper") {
        return "utility".to_string();
    }
    "core".to_string()
}

fn normalize_ident_key(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '_')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn matches_query(short_name: &str, qual_short: &str, full_name: &str, query: &str) -> bool {
    if query.is_empty() || query == "*" {
        return true;
    }
    let s_norm = normalize_ident_key(short_name);
    let q_norm = normalize_ident_key(qual_short);
    let f_norm = normalize_ident_key(full_name);

    query
        .split(|c: char| c.is_whitespace() || c == '.' || c == ':')
        .filter(|t| !t.is_empty())
        .all(|tok| {
            let t_norm = normalize_ident_key(tok);
            s_norm.contains(&t_norm) || q_norm.contains(&t_norm) || f_norm.contains(&t_norm)
        })
}

fn score_match(item: &SearchMatchItem, query: &str) -> u8 {
    let q_norm = normalize_ident_key(query.trim());
    let n_norm = normalize_ident_key(&item.name);
    let f_norm = normalize_ident_key(&item.full_name);
    if n_norm == q_norm || f_norm == q_norm {
        0
    } else if f_norm.ends_with(&format!(".{}", q_norm)) {
        1
    } else if n_norm.starts_with(&q_norm) {
        2
    } else {
        3
    }
}

fn iso_timestamp_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{}Z", secs)
}
