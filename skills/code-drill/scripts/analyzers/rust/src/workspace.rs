use proc_macro2::Span;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use syn::spanned::Spanned;
use syn::{
    Attribute, Fields, FnArg, GenericArgument, GenericParam, Generics, Item, Pat, PathArguments,
    ReturnType, Type, TypeParamBound, UseTree, Visibility,
};

const EXCLUDED_DIRS: &[&str] = &[
    "target",
    ".git",
    "node_modules",
    ".code-drill",
    "bin",
    "obj",
    ".vs",
    ".idea",
    "dist",
    "build",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeRef {
    Named {
        name: String,
        args: Vec<TypeRef>,
    },
    DynTrait(String),
    ImplTrait(String),
    FnCallback,
    Tuple(Vec<TypeRef>),
    Unknown,
}

#[derive(Debug, Clone)]
pub struct FieldMeta {
    pub name: String,
    pub ty: TypeRef,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct VariantMeta {
    pub name: String,
    pub line: usize,
}

#[derive(Clone)]
pub struct TypeEntry {
    pub symbol_id: String,
    pub name: String,
    pub kind: String, // "Struct" | "Enum" | "Interface" (for Trait) | "TypeAlias"
    pub module_path: String,
    pub file_path: PathBuf,
    pub rel_file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub is_pub: bool,
    pub fields: Vec<FieldMeta>,
    pub variants: Vec<VariantMeta>,
    pub alias_target: Option<TypeRef>,
    pub is_fn_alias: bool,
    pub ast_item: Item,
}

#[derive(Debug, Clone)]
pub struct ParamMeta {
    pub name: String,
    pub ty: TypeRef,
}

#[derive(Clone)]
pub struct FnEntry {
    pub symbol_id: String,
    pub name: String,
    pub short_type: String,
    pub implemented_trait: Option<String>,
    pub module_path: String,
    pub file_path: PathBuf,
    pub rel_file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub is_pub: bool,
    pub is_async: bool,
    pub has_self: bool,
    pub params: Vec<ParamMeta>,
    pub return_type: Option<TypeRef>,
    pub generic_bounds: HashMap<String, String>, // TypeParam -> TraitName
    pub block: Option<syn::Block>,
}

#[derive(Clone)]
pub struct StaticOrConstEntry {
    pub name: String,
    pub module_path: String,
    pub rel_file: String,
    pub ty: TypeRef,
    pub init_expr: Option<syn::Expr>,
}

#[derive(Clone)]
pub struct ClosureEntry {
    pub symbol_id: String,
    pub name: String,
    pub module_path: String,
    pub file_path: PathBuf,
    pub rel_file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub enclosing_self_type: Option<String>,
    pub closure_expr: syn::ExprClosure,
}

pub struct WorkspaceContext {
    pub root_path: PathBuf,
    pub analyzed_files: Vec<PathBuf>,
    pub file_lines: HashMap<PathBuf, Vec<String>>,

    pub types: Vec<TypeEntry>,
    pub types_by_id: HashMap<String, usize>,
    pub types_by_name: HashMap<String, Vec<usize>>,

    pub funcs: Vec<FnEntry>,
    pub funcs_by_id: HashMap<String, usize>,
    // (short_type, fn_name) -> indices in `funcs`
    pub methods_by_type_and_name: HashMap<(String, String), Vec<usize>>,
    // trait_name -> Vec<(concrete_type_name, fn_idx)>
    pub trait_impl_methods: HashMap<(String, String), Vec<usize>>,
    // trait_name -> Vec<concrete_type_name>
    pub trait_implementors: HashMap<String, Vec<String>>,
    // top-level fn_name -> indices in `funcs`
    pub free_funcs_by_name: HashMap<String, Vec<usize>>,
    // SubStruct -> TargetBaseStruct (`impl Deref<Target = Base> for Sub`)
    pub deref_targets: HashMap<String, String>,

    pub statics_by_name: HashMap<String, Vec<StaticOrConstEntry>>,
    // rel_file -> (local_alias -> imported_symbol_name)
    pub file_use_aliases: HashMap<String, HashMap<String, String>>,
}

impl WorkspaceContext {
    pub fn load(target_path: &str, include_tests: bool) -> Result<Self, String> {
        let raw_path = PathBuf::from(target_path);
        let abs_target = fs::canonicalize(&raw_path).unwrap_or_else(|_| {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(&raw_path)
        });

        if !abs_target.exists() {
            return Err(format!("Target path not found: {}", target_path));
        }

        let root_dir = if abs_target.is_file() {
            let parent = abs_target.parent().unwrap_or(Path::new("."));
            find_enclosing_workspace_or_crate_root(parent).unwrap_or_else(|| parent.to_path_buf())
        } else {
            abs_target.clone()
        };

        let rs_files = collect_rs_files(&root_dir, include_tests);
        let mut ctx = WorkspaceContext {
            root_path: root_dir,
            analyzed_files: Vec::new(),
            file_lines: HashMap::new(),
            types: Vec::new(),
            types_by_id: HashMap::new(),
            types_by_name: HashMap::new(),
            funcs: Vec::new(),
            funcs_by_id: HashMap::new(),
            methods_by_type_and_name: HashMap::new(),
            trait_impl_methods: HashMap::new(),
            trait_implementors: HashMap::new(),
            free_funcs_by_name: HashMap::new(),
            deref_targets: HashMap::new(),
            statics_by_name: HashMap::new(),
            file_use_aliases: HashMap::new(),
        };

        for file_path in rs_files {
            let Ok(src) = fs::read_to_string(&file_path) else {
                continue;
            };
            let normalized_src = src.replace("\r\n", "\n");
            let lines: Vec<String> = normalized_src.split('\n').map(|s| s.to_string()).collect();

            let Ok(parsed_file) = syn::parse_file(&normalized_src) else {
                continue;
            };

            let rel_file = ctx.get_relative_path(&file_path);
            let mod_path = infer_module_path_from_rel(&rel_file);
            ctx.file_lines.insert(file_path.clone(), lines);
            ctx.analyzed_files.push(file_path.clone());

            let mut use_map = HashMap::new();
            collect_use_aliases(&parsed_file.items, "", &mut use_map);
            ctx.file_use_aliases.insert(rel_file.clone(), use_map);

            ctx.index_items(
                &parsed_file.items,
                &mod_path,
                &file_path,
                &rel_file,
                include_tests,
            );
        }

        // Normalize function-type aliases (`type NetSendFn = Box<dyn Fn(...)>;`)
        let fn_alias_names: HashSet<String> = ctx
            .types
            .iter()
            .filter(|t| t.is_fn_alias)
            .map(|t| t.name.clone())
            .collect();

        if !fn_alias_names.is_empty() {
            for t in &mut ctx.types {
                for f in &mut t.fields {
                    upgrade_fn_alias_type(&mut f.ty, &fn_alias_names);
                }
            }
            for func in &mut ctx.funcs {
                for p in &mut func.params {
                    upgrade_fn_alias_type(&mut p.ty, &fn_alias_names);
                }
            }
            for list in ctx.statics_by_name.values_mut() {
                for st in list {
                    upgrade_fn_alias_type(&mut st.ty, &fn_alias_names);
                }
            }
        }

        Ok(ctx)
    }

    pub fn get_relative_path(&self, full_path: &Path) -> String {
        match full_path.strip_prefix(&self.root_path) {
            Ok(rel) => to_forward_slashes(rel),
            Err(_) => to_forward_slashes(full_path),
        }
    }

    fn index_items(
        &mut self,
        items: &[Item],
        mod_path: &str,
        file_path: &Path,
        rel_file: &str,
        include_tests: bool,
    ) {
        for item in items {
            match item {
                Item::Mod(item_mod) => {
                    if !include_tests && has_cfg_test_attr(&item_mod.attrs) {
                        continue;
                    }
                    if let Some((_, sub_items)) = &item_mod.content {
                        let next_mod = if mod_path.is_empty() {
                            item_mod.ident.to_string()
                        } else {
                            format!("{}::{}", mod_path, item_mod.ident)
                        };
                        self.index_items(sub_items, &next_mod, file_path, rel_file, include_tests);
                    }
                }
                Item::Struct(st) => {
                    let name = st.ident.to_string();
                    let (start_line, end_line) = clean_item_lines(&st.attrs, st.span());
                    let symbol_id = format!("rs:{}#{}@L{}", rel_file, name, start_line);
                    let mut fields = Vec::new();
                    match &st.fields {
                        Fields::Named(named) => {
                            for f in &named.named {
                                if let Some(ident) = &f.ident {
                                    fields.push(FieldMeta {
                                        name: ident.to_string(),
                                        ty: parse_type_ref(&f.ty, &HashMap::new()),
                                        line: ident.span().start().line,
                                    });
                                }
                            }
                        }
                        Fields::Unnamed(unnamed) => {
                            for (idx, f) in unnamed.unnamed.iter().enumerate() {
                                fields.push(FieldMeta {
                                    name: idx.to_string(),
                                    ty: parse_type_ref(&f.ty, &HashMap::new()),
                                    line: f.ty.span().start().line,
                                });
                            }
                        }
                        Fields::Unit => {}
                    }
                    self.push_type(TypeEntry {
                        symbol_id,
                        name,
                        kind: "Struct".to_string(),
                        module_path: mod_path.to_string(),
                        file_path: file_path.to_path_buf(),
                        rel_file: rel_file.to_string(),
                        start_line,
                        end_line,
                        is_pub: is_pub_vis(&st.vis),
                        fields,
                        variants: Vec::new(),
                        alias_target: None,
                        is_fn_alias: false,
                        ast_item: item.clone(),
                    });
                }
                Item::Enum(en) => {
                    let name = en.ident.to_string();
                    let (start_line, end_line) = clean_item_lines(&en.attrs, en.span());
                    let symbol_id = format!("rs:{}#{}@L{}", rel_file, name, start_line);
                    let variants = en
                        .variants
                        .iter()
                        .map(|v| VariantMeta {
                            name: v.ident.to_string(),
                            line: v.ident.span().start().line,
                        })
                        .collect();
                    self.push_type(TypeEntry {
                        symbol_id,
                        name,
                        kind: "Enum".to_string(),
                        module_path: mod_path.to_string(),
                        file_path: file_path.to_path_buf(),
                        rel_file: rel_file.to_string(),
                        start_line,
                        end_line,
                        is_pub: is_pub_vis(&en.vis),
                        fields: Vec::new(),
                        variants,
                        alias_target: None,
                        is_fn_alias: false,
                        ast_item: item.clone(),
                    });
                }
                Item::Trait(tr) => {
                    let trait_name = tr.ident.to_string();
                    let (start_line, end_line) = clean_item_lines(&tr.attrs, tr.span());
                    let symbol_id = format!("rs:{}#{}@L{}", rel_file, trait_name, start_line);
                    self.push_type(TypeEntry {
                        symbol_id,
                        name: trait_name.clone(),
                        kind: "Interface".to_string(),
                        module_path: mod_path.to_string(),
                        file_path: file_path.to_path_buf(),
                        rel_file: rel_file.to_string(),
                        start_line,
                        end_line,
                        is_pub: is_pub_vis(&tr.vis),
                        fields: Vec::new(),
                        variants: Vec::new(),
                        alias_target: None,
                        is_fn_alias: false,
                        ast_item: item.clone(),
                    });

                    // Also index default trait methods that have a concrete body
                    for t_item in &tr.items {
                        if let syn::TraitItem::Fn(tfn) = t_item {
                            if let Some(block) = &tfn.default {
                                let fn_name = tfn.sig.ident.to_string();
                                let (f_start, f_end) = clean_item_lines(&tfn.attrs, tfn.span());
                                let fn_id = format!(
                                    "rs:{}#{}.{}@L{}",
                                    rel_file, trait_name, fn_name, f_start
                                );
                                let bounds = extract_generic_bounds(&tfn.sig.generics);
                                let (has_self, params) =
                                    extract_fn_params(&tfn.sig.inputs, Some(&trait_name), &bounds);
                                let ret = extract_return_type(
                                    &tfn.sig.output,
                                    Some(&trait_name),
                                    &bounds,
                                );
                                self.push_fn(FnEntry {
                                    symbol_id: fn_id,
                                    name: fn_name,
                                    short_type: trait_name.clone(),
                                    implemented_trait: None,
                                    module_path: mod_path.to_string(),
                                    file_path: file_path.to_path_buf(),
                                    rel_file: rel_file.to_string(),
                                    start_line: f_start,
                                    end_line: f_end,
                                    is_pub: true,
                                    is_async: tfn.sig.asyncness.is_some(),
                                    has_self,
                                    params,
                                    return_type: ret,
                                    generic_bounds: bounds,
                                    block: Some(block.clone()),
                                });
                            }
                        }
                    }
                }
                Item::Type(ta) => {
                    let name = ta.ident.to_string();
                    let (start_line, end_line) = clean_item_lines(&ta.attrs, ta.span());
                    let symbol_id = format!("rs:{}#{}@L{}", rel_file, name, start_line);
                    let target_ref = parse_type_ref(&ta.ty, &HashMap::new());
                    let is_fn_alias = matches!(target_ref, TypeRef::FnCallback);
                    self.push_type(TypeEntry {
                        symbol_id,
                        name,
                        kind: "TypeAlias".to_string(),
                        module_path: mod_path.to_string(),
                        file_path: file_path.to_path_buf(),
                        rel_file: rel_file.to_string(),
                        start_line,
                        end_line,
                        is_pub: is_pub_vis(&ta.vis),
                        fields: Vec::new(),
                        variants: Vec::new(),
                        alias_target: Some(target_ref),
                        is_fn_alias,
                        ast_item: item.clone(),
                    });
                }
                Item::Fn(item_fn) => {
                    if !include_tests && has_test_attr(&item_fn.attrs) {
                        continue;
                    }
                    let fn_name = item_fn.sig.ident.to_string();
                    let (start_line, end_line) = clean_item_lines(&item_fn.attrs, item_fn.span());
                    let symbol_id = format!("rs:{}#{}@L{}", rel_file, fn_name, start_line);
                    let bounds = extract_generic_bounds(&item_fn.sig.generics);
                    let (has_self, params) = extract_fn_params(&item_fn.sig.inputs, None, &bounds);
                    let ret = extract_return_type(&item_fn.sig.output, None, &bounds);

                    self.push_fn(FnEntry {
                        symbol_id,
                        name: fn_name,
                        short_type: String::new(),
                        implemented_trait: None,
                        module_path: mod_path.to_string(),
                        file_path: file_path.to_path_buf(),
                        rel_file: rel_file.to_string(),
                        start_line,
                        end_line,
                        is_pub: is_pub_vis(&item_fn.vis),
                        is_async: item_fn.sig.asyncness.is_some(),
                        has_self,
                        params,
                        return_type: ret,
                        generic_bounds: bounds,
                        block: Some((*item_fn.block).clone()),
                    });
                }
                Item::Impl(item_impl) => {
                    let Some(self_type_name) = extract_primary_type_name(&item_impl.self_ty) else {
                        continue;
                    };
                    let trait_name = item_impl
                        .trait_
                        .as_ref()
                        .and_then(|(_, path, _)| path.segments.last().map(|s| s.ident.to_string()));

                    // Detect `impl Deref for ClientSession { type Target = AppSessionBase; }`
                    if trait_name.as_deref() == Some("Deref") {
                        for impl_item in &item_impl.items {
                            if let syn::ImplItem::Type(assoc_ty) = impl_item {
                                if assoc_ty.ident == "Target" {
                                    if let Some(target_name) = extract_primary_type_name(&assoc_ty.ty)
                                    {
                                        self.deref_targets
                                            .insert(self_type_name.clone(), target_name);
                                    }
                                }
                            }
                        }
                    }

                    if let Some(ref tr_name) = trait_name {
                        let list = self
                            .trait_implementors
                            .entry(tr_name.clone())
                            .or_default();
                        if !list.contains(&self_type_name) {
                            list.push(self_type_name.clone());
                        }
                    }

                    let mut impl_bounds = extract_generic_bounds(&item_impl.generics);

                    for impl_item in &item_impl.items {
                        if let syn::ImplItem::Fn(mfn) = impl_item {
                            let fn_name = mfn.sig.ident.to_string();
                            let (f_start, f_end) = clean_item_lines(&mfn.attrs, mfn.span());
                            let fn_id = format!(
                                "rs:{}#{}.{}@L{}",
                                rel_file, self_type_name, fn_name, f_start
                            );

                            let mut merged_bounds = impl_bounds.clone();
                            for (k, v) in extract_generic_bounds(&mfn.sig.generics) {
                                merged_bounds.insert(k, v);
                            }

                            let (has_self, params) = extract_fn_params(
                                &mfn.sig.inputs,
                                Some(&self_type_name),
                                &merged_bounds,
                            );
                            let ret = extract_return_type(
                                &mfn.sig.output,
                                Some(&self_type_name),
                                &merged_bounds,
                            );

                            self.push_fn(FnEntry {
                                symbol_id: fn_id,
                                name: fn_name,
                                short_type: self_type_name.clone(),
                                implemented_trait: trait_name.clone(),
                                module_path: mod_path.to_string(),
                                file_path: file_path.to_path_buf(),
                                rel_file: rel_file.to_string(),
                                start_line: f_start,
                                end_line: f_end,
                                is_pub: trait_name.is_some() || is_pub_vis(&mfn.vis),
                                is_async: mfn.sig.asyncness.is_some(),
                                has_self,
                                params,
                                return_type: ret,
                                generic_bounds: merged_bounds,
                                block: Some(mfn.block.clone()),
                            });
                        }
                    }
                    let _ = &mut impl_bounds;
                }
                Item::Static(st_item) => {
                    let name = st_item.ident.to_string();
                    let entry = StaticOrConstEntry {
                        name: name.clone(),
                        module_path: mod_path.to_string(),
                        rel_file: rel_file.to_string(),
                        ty: parse_type_ref(&st_item.ty, &HashMap::new()),
                        init_expr: Some((*st_item.expr).clone()),
                    };
                    self.statics_by_name.entry(name).or_default().push(entry);
                }
                Item::Const(c_item) => {
                    let name = c_item.ident.to_string();
                    let entry = StaticOrConstEntry {
                        name: name.clone(),
                        module_path: mod_path.to_string(),
                        rel_file: rel_file.to_string(),
                        ty: parse_type_ref(&c_item.ty, &HashMap::new()),
                        init_expr: Some((*c_item.expr).clone()),
                    };
                    self.statics_by_name.entry(name).or_default().push(entry);
                }
                _ => {}
            }
        }
    }

    fn push_type(&mut self, entry: TypeEntry) {
        let idx = self.types.len();
        self.types_by_id.insert(entry.symbol_id.clone(), idx);
        self.types_by_name
            .entry(entry.name.clone())
            .or_default()
            .push(idx);
        self.types.push(entry);
    }

    fn push_fn(&mut self, entry: FnEntry) {
        let idx = self.funcs.len();
        self.funcs_by_id.insert(entry.symbol_id.clone(), idx);
        if entry.short_type.is_empty() {
            self.free_funcs_by_name
                .entry(entry.name.clone())
                .or_default()
                .push(idx);
        } else {
            self.methods_by_type_and_name
                .entry((entry.short_type.clone(), entry.name.clone()))
                .or_default()
                .push(idx);
            if let Some(ref tr_name) = entry.implemented_trait {
                self.trait_impl_methods
                    .entry((tr_name.clone(), entry.name.clone()))
                    .or_default()
                    .push(idx);
            }
        }
        self.funcs.push(entry);
    }
}

fn upgrade_fn_alias_type(ty: &mut TypeRef, fn_aliases: &HashSet<String>) {
    match ty {
        TypeRef::Named { name, args } => {
            if fn_aliases.contains(name) {
                *ty = TypeRef::FnCallback;
                return;
            }
            for a in args {
                upgrade_fn_alias_type(a, fn_aliases);
            }
        }
        TypeRef::Tuple(elems) => {
            for e in elems {
                upgrade_fn_alias_type(e, fn_aliases);
            }
        }
        _ => {}
    }
}

pub fn extract_generic_bounds(generics: &Generics) -> HashMap<String, String> {
    let mut bounds = HashMap::new();
    for gp in &generics.params {
        if let GenericParam::Type(tp) = gp {
            if let Some(tr) = first_non_marker_trait_bound(tp.bounds.iter()) {
                bounds.insert(tp.ident.to_string(), tr);
            }
        }
    }
    if let Some(where_clause) = &generics.where_clause {
        for pred in &where_clause.predicates {
            if let syn::WherePredicate::Type(pt) = pred {
                if let Some(tp_name) = extract_primary_type_name(&pt.bounded_ty) {
                    if let Some(tr) = first_non_marker_trait_bound(pt.bounds.iter()) {
                        bounds.insert(tp_name, tr);
                    }
                }
            }
        }
    }
    bounds
}

fn first_non_marker_trait_bound<'a, I>(iter: I) -> Option<String>
where
    I: Iterator<Item = &'a TypeParamBound>,
{
    let markers = [
        "Send", "Sync", "Sized", "Unpin", "Copy", "Clone", "Debug", "Default",
    ];
    for b in iter {
        if let TypeParamBound::Trait(tb) = b {
            if let Some(seg) = tb.path.segments.last() {
                let ident = seg.ident.to_string();
                if matches!(ident.as_str(), "Fn" | "FnMut" | "FnOnce") {
                    return Some("Fn".to_string());
                }
                if !markers.contains(&ident.as_str()) {
                    return Some(ident);
                }
            }
        }
    }
    None
}

fn extract_fn_params(
    inputs: &syn::punctuated::Punctuated<FnArg, syn::Token![,]>,
    self_type: Option<&str>,
    bounds: &HashMap<String, String>,
) -> (bool, Vec<ParamMeta>) {
    let mut has_self = false;
    let mut params = Vec::new();

    for arg in inputs {
        match arg {
            FnArg::Receiver(_) => {
                has_self = true;
            }
            FnArg::Typed(pat_ty) => {
                let mut ty_ref = parse_type_ref(&pat_ty.ty, bounds);
                if let Some(st) = self_type {
                    replace_self_type(&mut ty_ref, st);
                }
                collect_pat_ident_bindings(&pat_ty.pat, &ty_ref, &mut params);
            }
        }
    }
    (has_self, params)
}

fn collect_pat_ident_bindings(pat: &Pat, ty: &TypeRef, out: &mut Vec<ParamMeta>) {
    match pat {
        Pat::Ident(pi) => {
            out.push(ParamMeta {
                name: pi.ident.to_string(),
                ty: ty.clone(),
            });
        }
        Pat::Tuple(pt) => {
            if let TypeRef::Tuple(elems) = ty {
                for (i, sub_pat) in pt.elems.iter().enumerate() {
                    if let Some(sub_ty) = elems.get(i) {
                        collect_pat_ident_bindings(sub_pat, sub_ty, out);
                    }
                }
            }
        }
        Pat::Reference(pr) => collect_pat_ident_bindings(&pr.pat, ty, out),
        _ => {}
    }
}

fn extract_return_type(
    output: &ReturnType,
    self_type: Option<&str>,
    bounds: &HashMap<String, String>,
) -> Option<TypeRef> {
    match output {
        ReturnType::Default => None,
        ReturnType::Type(_, ty) => {
            let mut r = parse_type_ref(ty, bounds);
            if let Some(st) = self_type {
                replace_self_type(&mut r, st);
            }
            Some(r)
        }
    }
}

pub fn replace_self_type(ty: &mut TypeRef, concrete_self: &str) {
    match ty {
        TypeRef::Named { name, args } => {
            if name == "Self" {
                *name = concrete_self.to_string();
            }
            for a in args {
                replace_self_type(a, concrete_self);
            }
        }
        TypeRef::Tuple(elems) => {
            for e in elems {
                replace_self_type(e, concrete_self);
            }
        }
        _ => {}
    }
}

pub fn parse_type_ref(ty: &Type, bounds: &HashMap<String, String>) -> TypeRef {
    match ty {
        Type::Reference(tr) => parse_type_ref(&tr.elem, bounds),
        Type::Paren(tp) => parse_type_ref(&tp.elem, bounds),
        Type::Group(tg) => parse_type_ref(&tg.elem, bounds),
        Type::Slice(ts) => TypeRef::Named {
            name: "Slice".to_string(),
            args: vec![parse_type_ref(&ts.elem, bounds)],
        },
        Type::Array(ta) => TypeRef::Named {
            name: "Array".to_string(),
            args: vec![parse_type_ref(&ta.elem, bounds)],
        },
        Type::BareFn(_) => TypeRef::FnCallback,
        Type::Tuple(tt) => {
            if tt.elems.is_empty() {
                TypeRef::Unknown
            } else {
                TypeRef::Tuple(tt.elems.iter().map(|e| parse_type_ref(e, bounds)).collect())
            }
        }
        Type::TraitObject(tobj) => {
            if let Some(tr_name) = first_non_marker_trait_bound(tobj.bounds.iter()) {
                if tr_name == "Fn" {
                    TypeRef::FnCallback
                } else {
                    TypeRef::DynTrait(tr_name)
                }
            } else {
                TypeRef::Unknown
            }
        }
        Type::ImplTrait(it) => {
            if let Some(tr_name) = first_non_marker_trait_bound(it.bounds.iter()) {
                if tr_name == "Fn" {
                    TypeRef::FnCallback
                } else {
                    TypeRef::ImplTrait(tr_name)
                }
            } else {
                TypeRef::Unknown
            }
        }
        Type::Path(tp) => {
            let Some(last_seg) = tp.path.segments.last() else {
                return TypeRef::Unknown;
            };
            let ident = last_seg.ident.to_string();
            if matches!(ident.as_str(), "Fn" | "FnMut" | "FnOnce") {
                return TypeRef::FnCallback;
            }
            if let Some(bound_trait) = bounds.get(&ident) {
                if bound_trait == "Fn" {
                    return TypeRef::FnCallback;
                }
                return TypeRef::ImplTrait(bound_trait.clone());
            }

            let mut args = Vec::new();
            if let PathArguments::AngleBracketed(ab) = &last_seg.arguments {
                for ga in &ab.args {
                    if let GenericArgument::Type(inner_ty) = ga {
                        args.push(parse_type_ref(inner_ty, bounds));
                    }
                }
            }

            // Transparent smart-pointer / synchronization wrappers!
            if matches!(
                ident.as_str(),
                "Box"
                    | "Arc"
                    | "Rc"
                    | "Mutex"
                    | "RwLock"
                    | "RefCell"
                    | "Cell"
                    | "Pin"
                    | "Cow"
                    | "OnceLock"
                    | "LazyLock"
                    | "MutexGuard"
                    | "RwLockReadGuard"
                    | "RwLockWriteGuard"
            ) && args.len() == 1
            {
                return args.into_iter().next().unwrap();
            }

            TypeRef::Named { name: ident, args }
        }
        _ => TypeRef::Unknown,
    }
}

pub fn extract_primary_type_name(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()),
        Type::Reference(tr) => extract_primary_type_name(&tr.elem),
        Type::Paren(tp) => extract_primary_type_name(&tp.elem),
        _ => None,
    }
}

fn collect_use_aliases(items: &[Item], prefix: &str, out: &mut HashMap<String, String>) {
    for item in items {
        if let Item::Use(u) = item {
            walk_use_tree(&u.tree, prefix, out);
        }
    }
}

fn walk_use_tree(tree: &UseTree, prefix: &str, out: &mut HashMap<String, String>) {
    match tree {
        UseTree::Path(up) => {
            let next = if prefix.is_empty() {
                up.ident.to_string()
            } else {
                format!("{}::{}", prefix, up.ident)
            };
            walk_use_tree(&up.tree, &next, out);
        }
        UseTree::Name(un) => {
            let name = un.ident.to_string();
            out.insert(name.clone(), name);
        }
        UseTree::Rename(ur) => {
            out.insert(ur.rename.to_string(), ur.ident.to_string());
        }
        UseTree::Group(ug) => {
            for sub in &ug.items {
                walk_use_tree(sub, prefix, out);
            }
        }
        UseTree::Glob(_) => {}
    }
}

fn clean_item_lines(attrs: &[Attribute], full_span: Span) -> (usize, usize) {
    // Skip doc comments (`///` -> `#[doc = ...]`) so code window starts cleanly at `#[derive(...)]` or `pub fn`/`pub struct`!
    let mut start_line = full_span.start().line;
    let non_doc_attrs: Vec<&Attribute> = attrs
        .iter()
        .filter(|a| !a.path().is_ident("doc"))
        .collect();

    if let Some(first_attr) = non_doc_attrs.first() {
        start_line = first_attr.span().start().line;
    } else if !attrs.is_empty() {
        // Only doc comments existed -> advance past the last doc attribute!
        if let Some(last_doc) = attrs.last() {
            let after_doc = last_doc.span().end().line + 1;
            if after_doc <= full_span.end().line {
                start_line = after_doc;
            }
        }
    }

    let end_line = full_span.end().line.max(start_line);
    (start_line, end_line)
}

fn is_pub_vis(vis: &Visibility) -> bool {
    !matches!(vis, Visibility::Inherited)
}

fn has_cfg_test_attr(attrs: &[Attribute]) -> bool {
    for attr in attrs {
        if attr.path().is_ident("cfg") {
            if let Ok(ident) = attr.parse_args::<syn::Ident>() {
                if ident == "test" {
                    return true;
                }
            }
        }
    }
    false
}

fn has_test_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path()
            .segments
            .last()
            .map(|s| s.ident == "test")
            .unwrap_or(false)
    })
}

fn find_enclosing_workspace_or_crate_root(start_dir: &Path) -> Option<PathBuf> {
    let mut cur = Some(start_dir);
    let mut nearest_cargo: Option<PathBuf> = None;

    while let Some(dir) = cur {
        let cargo_toml = dir.join("Cargo.toml");
        if cargo_toml.is_file() {
            if let Ok(text) = fs::read_to_string(&cargo_toml) {
                if text.contains("[workspace]") {
                    return Some(dir.to_path_buf());
                }
            }
            if nearest_cargo.is_none() {
                nearest_cargo = Some(dir.to_path_buf());
            }
        }
        cur = dir.parent();
    }
    nearest_cargo
}

fn collect_rs_files(root_dir: &Path, include_tests: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root_dir.to_path_buf()];

    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                if EXCLUDED_DIRS.contains(&name.as_str()) || name.starts_with('.') {
                    continue;
                }
                if !include_tests && (name == "tests" || name == "benches") && cur == root_dir {
                    continue;
                }
                stack.push(p);
            } else if p.is_file() && name.ends_with(".rs") {
                if name == "build.rs" {
                    continue;
                }
                out.push(p);
            }
        }
    }

    out.sort();
    out
}

fn infer_module_path_from_rel(rel_file: &str) -> String {
    let trimmed = rel_file.trim_end_matches(".rs");
    let parts: Vec<&str> = trimmed
        .split('/')
        .filter(|seg| !matches!(*seg, "src" | "lib" | "main" | "mod"))
        .collect();
    if parts.is_empty() {
        "crate".to_string()
    } else {
        format!("crate::{}", parts.join("::"))
    }
}

pub fn to_forward_slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}
