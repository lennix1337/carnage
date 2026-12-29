//! Pure sans-IO tiered ratchet rules (`hot = true`, `tcb = true`, `escape`, `test_sleep`,
//! `unbounded_channel`) and `< 2 KB` agent dispatch card formatting.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use quote::ToTokens;
use serde::Serialize;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{
    Attribute, Block, Expr, ExprCall, ExprForLoop, ExprIndex, ExprLoop, ExprMacro, ExprMethodCall,
    ExprPath, ExprWhile, File, ItemFn, ItemImpl, ItemMod, ItemStruct, Type, TypePath,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WorkspaceTiers {
    pub explicit: bool,
    pub fast: bool,
    pub safe: bool,
    pub promises: bool,
    pub proven: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub enum CapabilityScope {
    #[default]
    None,
    All,
    Modules(Vec<String>),
}

impl CapabilityScope {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "true" => return Some(Self::All),
            "false" => return Some(Self::None),
            _ => {}
        }
        let mut rest = value.strip_prefix('[')?.strip_suffix(']')?;
        let mut modules = Vec::new();
        while !rest.trim().is_empty() {
            let (entry, next) = crate::toml_fields::split_outside_quotes(rest, ',');
            let module = crate::toml_fields::string_value(entry)?;
            if module
                .split("::")
                .any(|segment| syn::parse_str::<syn::Ident>(segment).is_err())
            {
                return None;
            }
            modules.push(module);
            rest = next.unwrap_or_default();
        }
        Some(if modules.is_empty() {
            Self::None
        } else {
            Self::Modules(modules)
        })
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    pub fn matches_file(&self, rel_file: &str) -> bool {
        let modules = match self {
            Self::None => return false,
            Self::All => return true,
            Self::Modules(modules) => modules,
        };
        let parts = rel_file.split(['/', '\\']);
        if parts.clone().any(|part| matches!(part, "" | "." | "..")) {
            return false;
        }
        // Anchor at the source root so a sibling's nested module cannot inherit a grant.
        let mut source = parts.clone();
        if !source.any(|part| part == "src") {
            source = parts;
        }
        modules.iter().any(|module| {
            let mut path = source.clone().peekable();
            for segment in module.split("::") {
                let Some(part) = path.next() else {
                    return false;
                };
                if segment.is_empty() || segment.contains('.') {
                    return false;
                }
                if path.peek().is_none() {
                    if part.strip_suffix(".rs") != Some(segment) {
                        return false;
                    }
                } else if part != segment {
                    return false;
                }
            }
            true
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CrateMeta {
    pub hot: bool,
    pub hot_modules: Vec<String>,
    pub tcb: bool,
    pub allowed_deps: Option<Vec<String>>,
    pub allow_io: CapabilityScope,
    pub allow_ffi: CapabilityScope,
    pub invalid_grant: bool,
}

impl CrateMeta {
    pub fn is_tcb_crate(&self, safe_tier: bool) -> bool {
        self.tcb || (safe_tier && self.allow_ffi.is_none())
    }

    pub fn file_requires_tcb(&self, safe_tier: bool, rel_file: &str) -> bool {
        self.tcb || (safe_tier && !self.allow_ffi.matches_file(rel_file))
    }

    pub fn file_allows_io(&self, rel_file: &str) -> bool {
        !self.tcb && self.allow_io.matches_file(rel_file)
    }

    pub fn file_requires_sans_io(&self, safe_tier: bool, rel_file: &str) -> bool {
        self.tcb || (safe_tier && !self.file_allows_io(rel_file))
    }

    pub fn config_conflicts(&self, crate_name: &str) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        if self.invalid_grant {
            keys.insert(format!("tcb {crate_name}::invalid_grant"));
        }
        if self.tcb && (!self.allow_io.is_none() || !self.allow_ffi.is_none()) {
            keys.insert(format!("tcb {crate_name}::conflicting_grants"));
        }
        keys
    }

    /// Returns true if `rel_file` falls under `hot = true` or a scoped `hot = ["mod"]` entry.
    pub fn file_is_hot(&self, rel_file: &str) -> bool {
        if self.hot {
            return true;
        }
        if self.hot_modules.is_empty() {
            return false;
        }
        let norm = rel_file.replace('\\', "/");
        self.hot_modules.iter().any(|m| {
            let m = m.trim_matches('/');
            norm.ends_with(&format!("/{m}.rs"))
                || norm.ends_with(&format!("/{m}/mod.rs"))
                || norm.contains(&format!("/src/{m}/"))
                || norm == format!("{m}.rs")
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HotFinding {
    pub crate_name: String,
    pub file: String,
    pub line: usize,
    pub item: String,
    pub rule: String,
    pub layer: u8,
    pub suggestion: String,
    pub verify_cmd: String,
}

impl HotFinding {
    pub fn ratchet_key(&self) -> String {
        let file = self.file.replace('\\', "/");
        format!("hot {file}::{}::{}", self.item, self.rule)
    }
}

/// Parses `[workspace.metadata.carnage]` from a root `Cargo.toml`.
pub fn parse_workspace_tiers(cargo_toml: &str) -> WorkspaceTiers {
    let mut out = WorkspaceTiers::default();
    for (key, value) in crate::toml_fields::fields(cargo_toml, "workspace.metadata.carnage") {
        match key.as_str() {
            "profile" if crate::toml_fields::string_value(&value).as_deref() == Some("narrow") => {
                return WorkspaceTiers {
                    explicit: true,
                    fast: true,
                    safe: true,
                    promises: true,
                    proven: true,
                };
            }
            "tiers" if value.starts_with('[') => {
                out.explicit = true;
                for tier in crate::toml_fields::strings(&value) {
                    match tier.as_str() {
                        "fast" => out.fast = true,
                        "safe" => out.safe = true,
                        "promises" => out.promises = true,
                        "proven" => out.proven = true,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub fn parse_crate_meta(cargo_toml: &str) -> CrateMeta {
    let mut meta = CrateMeta::default();
    for (key, value) in crate::toml_fields::fields(cargo_toml, "package.metadata.carnage") {
        match key.as_str() {
            "tcb" => meta.tcb = value == "true",
            "allow_io" | "allow_ffi" => {
                let scope = CapabilityScope::parse(&value);
                meta.invalid_grant |= scope.is_none();
                if key == "allow_io" {
                    meta.allow_io = scope.unwrap_or_default();
                } else {
                    meta.allow_ffi = scope.unwrap_or_default();
                }
            }
            "hot" if value == "true" => meta.hot = true,
            "hot" if value.starts_with('[') => {
                meta.hot_modules = crate::toml_fields::strings(&value)
            }
            "allowed_deps" => meta.allowed_deps = Some(crate::toml_fields::strings(&value)),
            _ => {}
        }
    }
    meta
}

fn is_test_attr(attrs: &[Attribute]) -> bool {
    for attr in attrs {
        if attr
            .path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "test")
        {
            return true;
        }
        if attr.path().is_ident("cfg") {
            let mut is_cfg_test = false;
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("test") {
                    is_cfg_test = true;
                }
                Ok(())
            });
            if is_cfg_test {
                return true;
            }
        }
    }
    false
}

fn has_align_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        if !a.path().is_ident("repr") {
            return false;
        }
        let s: String = a
            .meta
            .to_token_stream()
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        s.contains("align(128)") || s.contains("align(64)")
    })
}

fn type_contains_sync_primitive(ty: &Type) -> bool {
    let s = ty.to_token_stream().to_string();
    s.contains("Atomic") || s.contains("Mutex") || s.contains("RwLock")
}

fn type_is_boxed_collection(ty: &Type) -> Option<&'static str> {
    let compact: String = ty
        .to_token_stream()
        .to_string()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if compact.contains("Vec<Box<") {
        Some("Vec<Box<T>>")
    } else if compact.contains("Vec<Arc<") {
        Some("Vec<Arc<T>>")
    } else if compact.contains("LinkedList<") {
        Some("LinkedList<T>")
    } else {
        None
    }
}

fn path_tail(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

#[derive(Default, Clone, Copy)]
pub struct TieredOptions {
    pub hot: bool,
    pub safe: bool,
    pub tcb: bool,
    pub test: bool,
    pub root: bool,
    pub binary: bool,
    pub allow_io: bool,
    pub bytes: usize,
}

fn buffer_kind(expr: &Expr) -> Option<&'static str> {
    let Expr::Call(call) = expr else { return None };
    let Expr::Path(func) = call.func.as_ref() else {
        return None;
    };
    let mut parts = func.path.segments.iter().rev();
    let constructor = &parts.next()?.ident;
    if constructor != "new" && constructor != "with_capacity" {
        return None;
    }
    match parts.next()?.ident.to_string().as_str() {
        "BufWriter" => Some("write"),
        "BufReader" => Some("read"),
        _ => None,
    }
}

struct TieredVisitor<'a> {
    options: TieredOptions,
    in_test_scope: bool,
    keys: BTreeSet<String>,
    buffers: Vec<(String, Option<&'static str>)>,
    crate_name: &'a str,
    rel_file: &'a str,
    current_fn: Option<String>,
    loop_depth: usize,
    lock_seen: bool,
    findings: Vec<HotFinding>,
    seen: BTreeSet<(String, String)>,
}

impl<'a> TieredVisitor<'a> {
    fn push(&mut self, line: usize, item: &str, rule: &str, layer: u8, suggestion: &str) {
        let key = (item.to_string(), rule.to_string());
        if !self.seen.insert(key) {
            return;
        }
        self.findings.push(HotFinding {
            crate_name: self.crate_name.to_string(),
            file: self.rel_file.to_string(),
            line,
            item: item.to_string(),
            rule: rule.to_string(),
            layer,
            suggestion: suggestion.to_string(),
            verify_cmd: format!("cargo test -p {}", self.crate_name),
        });
    }

    fn fn_label(&self) -> String {
        self.current_fn
            .clone()
            .unwrap_or_else(|| "<module>".to_string())
    }

    fn hot(&self) -> bool {
        self.options.hot && !self.in_test_scope
    }

    fn safe(&self) -> bool {
        self.options.safe && !self.in_test_scope
    }

    fn work(&mut self, line: usize) {
        if self.hot() && self.lock_seen {
            self.push(line, &self.fn_label(), "work_under_lock", 5,
                "Compute or format outside the lock guard; hold lock only for the final state update");
        }
    }

    fn function(&mut self, attrs: &[Attribute], sig: &syn::Signature, block: &Block) {
        let prev_test = self.in_test_scope;
        let prev_fn = self.current_fn.replace(sig.ident.to_string());
        self.in_test_scope |= is_test_attr(attrs);
        self.check_allow_attrs(attrs);
        let prev_lock = std::mem::take(&mut self.lock_seen);
        let depth = std::mem::take(&mut self.loop_depth);
        let outer = std::mem::take(&mut self.buffers);
        syn::visit::visit_signature(self, sig);
        if self.hot() {
            for arg in &sig.inputs {
                if let syn::FnArg::Typed(arg) = arg {
                    self.binding(&arg.pat, Some(&arg.ty), None);
                }
            }
        }
        self.visit_block(block);
        self.buffers = outer;
        self.loop_depth = depth;
        self.lock_seen = prev_lock;
        self.current_fn = prev_fn;
        self.in_test_scope = prev_test;
    }

    fn binding(&mut self, pat: &syn::Pat, ty: Option<&Type>, init: Option<&Expr>) {
        let (pat, ty) = match pat {
            syn::Pat::Type(p) => (p.pat.as_ref(), Some(p.ty.as_ref())),
            _ => (pat, ty),
        };
        let syn::Pat::Ident(name) = pat else { return };
        let kind = init.and_then(buffer_kind).or_else(|| {
            let mut ty = ty?;
            while let Type::Reference(r) = ty {
                ty = &r.elem;
            }
            let Type::Path(t) = ty else { return None };
            match t.path.segments.last()?.ident.to_string().as_str() {
                "BufWriter" => Some("write"),
                "BufReader" => Some("read"),
                _ => None,
            }
        });
        self.buffers.push((name.ident.to_string(), kind));
    }

    fn buffered(&self, receiver: &Expr, kind: &str) -> bool {
        if let Expr::Path(p) = receiver
            && let Some(id) = p.path.get_ident()
        {
            return self
                .buffers
                .iter()
                .rev()
                .find(|(name, _)| id == name)
                .is_some_and(|(_, k)| *k == Some(kind));
        }
        buffer_kind(receiver) == Some(kind)
    }

    fn strict(&mut self, pattern: &str) {
        if self.options.allow_io {
            return;
        }
        self.keys.insert(format!(
            "sans_io_strict {}::{}::{pattern}",
            self.rel_file,
            self.fn_label()
        ));
    }

    fn loc(&self) -> String {
        match &self.current_fn {
            Some(f) => format!("{}::{f}", self.rel_file),
            None => self.rel_file.to_string(),
        }
    }

    fn check_allow_attrs(&mut self, attrs: &[Attribute]) {
        if !self.safe() {
            return;
        }
        for attr in attrs {
            if attr.path().is_ident("allow") {
                self.keys.insert(format!("escape {}::allow", self.loc()));
            }
        }
    }
}

impl<'ast> Visit<'ast> for TieredVisitor<'_> {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        let prev_test = self.in_test_scope;
        if is_test_attr(&node.attrs) {
            self.in_test_scope = true;
        } else {
            self.check_allow_attrs(&node.attrs);
        }
        syn::visit::visit_item_mod(self, node);
        self.in_test_scope = prev_test;
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        self.function(&node.attrs, &node.sig, &node.block);
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        let prev_test = self.in_test_scope;
        self.in_test_scope |= is_test_attr(&node.attrs);
        self.check_allow_attrs(&node.attrs);
        syn::visit::visit_item_impl(self, node);
        self.in_test_scope = prev_test;
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        self.function(&node.attrs, &node.sig, &node.block);
    }

    fn visit_trait_item_fn(&mut self, node: &'ast syn::TraitItemFn) {
        if let Some(block) = &node.default {
            self.function(&node.attrs, &node.sig, block);
        } else {
            syn::visit::visit_trait_item_fn(self, node);
        }
    }

    fn visit_item_struct(&mut self, node: &'ast ItemStruct) {
        if is_test_attr(&node.attrs) {
            return;
        }
        if !self.hot() {
            return syn::visit::visit_item_struct(self, node);
        }
        let name = node.ident.to_string();
        let sync_fields = node
            .fields
            .iter()
            .filter(|f| type_contains_sync_primitive(&f.ty))
            .count();
        if sync_fields >= 2 && !has_align_attr(&node.attrs) {
            self.push(
                node.span().start().line,
                &name,
                "unpadded_shared_atomic",
                5,
                "Pad shared Atomic/Mutex fields with `#[repr(align(128))]` to prevent Apple Silicon false sharing",
            );
        }
        for f in &node.fields {
            if let Some(kind) = type_is_boxed_collection(&f.ty) {
                self.push(
                    f.span().start().line,
                    &name,
                    "boxed_collection",
                    2,
                    &format!("Replace `{kind}` with contiguous `Vec<T>` or SoA columns to avoid pointer chasing"),
                );
            }
        }
        syn::visit::visit_item_struct(self, node);
    }

    fn visit_type_path(&mut self, node: &'ast TypePath) {
        if !self.hot() {
            return syn::visit::visit_type_path(self, node);
        }
        let ty = Type::Path(node.clone());
        if let Some(kind) = type_is_boxed_collection(&ty) {
            let item = self.fn_label();
            self.push(
                node.span().start().line,
                &item,
                "boxed_collection",
                2,
                &format!("Replace `{kind}` with contiguous `Vec<T>` or SoA columns"),
            );
        }
        syn::visit::visit_type_path(self, node);
    }

    fn visit_block(&mut self, node: &'ast Block) {
        if !self.hot() {
            return syn::visit::visit_block(self, node);
        }
        let mark = self.buffers.len();
        let outer_lock = self.lock_seen;
        syn::visit::visit_block(self, node);
        self.lock_seen = outer_lock;
        self.buffers.truncate(mark);
    }

    fn visit_expr_for_loop(&mut self, node: &'ast ExprForLoop) {
        self.work(node.span().start().line);
        self.loop_depth += 1;
        syn::visit::visit_expr_for_loop(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_while(&mut self, node: &'ast ExprWhile) {
        self.work(node.span().start().line);
        self.loop_depth += 1;
        syn::visit::visit_expr_while(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_loop(&mut self, node: &'ast ExprLoop) {
        self.loop_depth += 1;
        syn::visit::visit_expr_loop(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        if self.hot() && self.loop_depth > 0 {
            let m = node.method.to_string();
            if !node.args.is_empty()
                && matches!(m.as_str(), "write" | "write_all" | "read")
                && !self.buffered(&node.receiver, if m == "read" { "read" } else { "write" })
            {
                self.push(
                    node.span().start().line,
                    &self.fn_label(),
                    "hw::unbuffered_io_in_loop",
                    5,
                    "Wrap the stream in BufReader or BufWriter before the loop",
                );
            }
            if m == "to_string" || m == "to_owned" {
                let item = self.fn_label();
                self.push(
                    node.span().start().line,
                    &item,
                    "alloc_in_loop",
                    1,
                    "Hoist a reusable buffer (`String::clear()`) outside the loop instead of allocating per iteration",
                );
            }
        }
        if self.safe()
            && (node.method == "unwrap" || node.method == "expect")
            && let Expr::MethodCall(lock) = node.receiver.as_ref()
            && lock.args.is_empty()
            && matches!(lock.method.to_string().as_str(), "lock" | "read" | "write")
        {
            self.keys.insert(format!("lock_unwrap {}", self.loc()));
        }
        if self.hot() {
            if node.method == "to_string" {
                self.work(node.span().start().line);
            }
            if node.args.is_empty()
                && (node.method == "lock" || node.method == "read" || node.method == "write")
            {
                self.lock_seen = true;
            }
        }
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast ExprCall) {
        let Expr::Path(ExprPath { path, .. }) = node.func.as_ref() else {
            return syn::visit::visit_expr_call(self, node);
        };
        let in_hot_loop = self.hot() && self.loop_depth > 0;
        if !self.options.safe && !in_hot_loop {
            return syn::visit::visit_expr_call(self, node);
        }
        let tail = path_tail(path);
        if in_hot_loop {
            let item = self.fn_label();
            if tail.ends_with("Instant::now") || tail.ends_with("SystemTime::now") {
                self.push(
                    node.span().start().line,
                    &item,
                    "clock_in_loop",
                    1,
                    "Stride clock reads (`(i & 63) == 0`) instead of calling `Instant::now()` on every iteration",
                );
            } else if tail == "Vec::new"
                || tail == "String::new"
                || tail == "Box::new"
                || tail == "Arc::new"
            {
                self.push(
                    node.span().start().line,
                    &item,
                    "alloc_in_loop",
                    1,
                    "Hoist buffer allocation outside the loop and reuse with `.clear()`",
                );
            }
        }
        if self.options.safe {
            if self.in_test_scope {
                if tail.ends_with("thread::sleep") || tail.ends_with("time::sleep") {
                    self.keys.insert(format!("test_sleep {}", self.loc()));
                }
            } else if tail.ends_with("mpsc::channel")
                || tail.ends_with("unbounded_channel")
                || tail.ends_with("crossbeam::channel::unbounded")
            {
                self.keys
                    .insert(format!("unbounded_channel {}", self.loc()));
            }
        }
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        if self.safe() {
            let discarded = match stmt {
                syn::Stmt::Expr(expr, Some(_)) => Some(expr),
                syn::Stmt::Local(local) if matches!(local.pat, syn::Pat::Wild(_)) => {
                    local.init.as_ref().map(|init| init.expr.as_ref())
                }
                _ => None,
            };
            if let Some(Expr::Call(call)) = discarded
                && let Expr::Path(p) = call.func.as_ref()
                && matches!(
                    path_tail(&p.path).as_str(),
                    "tokio::spawn" | "thread::spawn" | "std::thread::spawn"
                )
            {
                self.keys.insert(format!("detached_spawn {}", self.loc()));
            }
        }
        syn::visit::visit_stmt(self, stmt);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        syn::visit::visit_local(self, local);
        if self.hot() {
            self.binding(
                &local.pat,
                None,
                local.init.as_ref().map(|init| init.expr.as_ref()),
            );
        }
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if self.hot()
            && self.lock_seen
            && path.segments.first().is_some_and(|s| s.ident == "std")
            && path.segments.iter().nth(1).is_some_and(|s| s.ident == "fs")
        {
            self.work(path.span().start().line);
        }
        if self.safe() {
            let first = path.segments.first().map(|s| &s.ident);
            if first.is_some_and(|id| id == "tokio" || id == "rand" || id == "std") {
                for pattern in [
                    "tokio::fs",
                    "tokio::net",
                    "tokio::process",
                    "tokio::time",
                    "std::time::Instant",
                    "rand::thread_rng",
                    "rand::random",
                ] {
                    if path.segments.len() >= pattern.split("::").count()
                        && pattern
                            .split("::")
                            .zip(&path.segments)
                            .all(|(name, seg)| seg.ident == name)
                    {
                        self.strict(pattern);
                    }
                }
            }
            for seg in &path.segments {
                if seg.ident == "OnceLock" || seg.ident == "LazyLock" {
                    self.strict(&seg.ident.to_string());
                }
            }
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_item_static(&mut self, node: &'ast syn::ItemStatic) {
        if is_test_attr(&node.attrs) {
            return;
        }
        if self.safe() && matches!(node.mutability, syn::StaticMutability::Mut(_)) {
            self.strict("static mut");
        }
        syn::visit::visit_item_static(self, node);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if self.hot()
            && mac
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "format")
        {
            self.work(mac.span().start().line);
        }
        if self.safe()
            && let Some(seg) = mac.path.segments.last()
        {
            match seg.ident.to_string().as_str() {
                "thread_local" => self.strict("thread_local!"),
                "println" | "eprintln" if !self.options.binary => {
                    self.strict(&format!("{}!", seg.ident))
                }
                _ => {}
            }
        }
        syn::visit::visit_macro(self, mac);
    }

    fn visit_expr_macro(&mut self, node: &'ast ExprMacro) {
        if self.hot()
            && self.loop_depth > 0
            && node
                .mac
                .path
                .segments
                .last()
                .is_some_and(|s| s.ident == "format")
        {
            let item = self.fn_label();
            self.push(
                node.span().start().line,
                &item,
                "alloc_in_loop",
                1,
                "Replace `format!` in loop with a hoisted `String` + `buf.clear()` + `write!(&mut buf, ...)`",
            );
        }
        syn::visit::visit_expr_macro(self, node);
    }

    fn visit_expr_index(&mut self, node: &'ast ExprIndex) {
        if self.hot() && self.loop_depth > 0 {
            let item = self.fn_label();
            self.push(
                node.span().start().line,
                &item,
                "index_in_hot_loop",
                3,
                "Use `.as_chunks::<16>()` or iterators inside hot loops to eliminate bounds checks and unlock SIMD",
            );
        }
        syn::visit::visit_expr_index(self, node);
    }
}

/// Checks whether a crate root contains `#![forbid(unsafe_code)]`.
pub fn has_forbid_unsafe_code(parsed: &File) -> bool {
    parsed.attrs.iter().any(|attr| {
        let compact: String = attr
            .meta
            .to_token_stream()
            .to_string()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        compact == "forbid(unsafe_code)" || compact == "cfg_attr(not(test),forbid(unsafe_code))"
    })
}

pub fn audit_tiered_file(
    crate_name: &str,
    rel_file: &str,
    parsed: &File,
    mut options: TieredOptions,
) -> (Vec<HotFinding>, BTreeSet<String>) {
    options.safe |= options.tcb;
    options.test |= is_test_attr(&parsed.attrs);
    if !options.safe && (!options.hot || options.test) {
        return Default::default();
    }
    let mut visitor = TieredVisitor {
        crate_name,
        rel_file,
        options,
        in_test_scope: options.test,
        current_fn: None,
        loop_depth: 0,
        lock_seen: false,
        buffers: Vec::new(),
        findings: Vec::new(),
        seen: BTreeSet::new(),
        keys: BTreeSet::new(),
    };
    if visitor.safe() {
        visitor.check_allow_attrs(&parsed.attrs);
        if options.tcb && options.root && !has_forbid_unsafe_code(parsed) {
            visitor
                .keys
                .insert(format!("tcb {rel_file}::missing_forbid_unsafe"));
        }
        for limit in [64, 128] {
            if options.bytes > limit * 1024 {
                visitor
                    .keys
                    .insert(format!("file_budget {rel_file}::{limit}KiB"));
            }
        }
    }
    visitor.visit_file(parsed);
    (visitor.findings, visitor.keys)
}

pub fn audit_hot_file(crate_name: &str, rel_file: &str, parsed: &File) -> Vec<HotFinding> {
    audit_tiered_file(
        crate_name,
        rel_file,
        parsed,
        TieredOptions {
            hot: true,
            ..Default::default()
        },
    )
    .0
}

pub fn audit_tiered_safe_file(
    rel_file: &str,
    test: bool,
    tcb: bool,
    root: bool,
    parsed: &File,
) -> BTreeSet<String> {
    audit_tiered_file(
        "",
        rel_file,
        parsed,
        TieredOptions {
            safe: true,
            test,
            tcb,
            root,
            binary: rel_file.ends_with("main.rs") || rel_file.contains("/bin/"),
            ..Default::default()
        },
    )
    .1
}

/// Formats a compact `< 2 KB` pointer-only swarm dispatch card (`carnage analyze --card`).
pub fn format_dispatch_card(
    workspace_crates: usize,
    hot_findings: &[HotFinding],
    top_velocity: &[(String, usize, String, usize, String)],
    tiered_safe: &BTreeSet<String>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "CARNAGE_CARD|crates:{workspace_crates}|hot:{}|vel:{}|safe:{}",
        hot_findings.len(),
        top_velocity.len(),
        tiered_safe.len()
    );
    for h in hot_findings.iter().take(8) {
        let _ = writeln!(
            out,
            "HOT|L{}|{}|{}:{}|{}|cmd:{}",
            h.layer, h.rule, h.file, h.line, h.item, h.verify_cmd
        );
    }
    for (file, line, fn_name, score, cmd) in top_velocity.iter().take(6) {
        let _ = writeln!(
            out,
            "VEL|L3|score:{score}|{file}:{line}|{fn_name}|cmd:{cmd}"
        );
    }
    for k in tiered_safe.iter().take(6) {
        let _ = writeln!(out, "SAFE|L0|{k}");
    }
    if out.len() > 1950 {
        out.truncate(1950);
        out.push_str("\n...[truncated <2KB]\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_scopes_match_complete_module_paths() {
        let none = CapabilityScope::default();
        assert!(none.is_none() && !none.is_all());
        assert!(!none.matches_file("engine.rs"));
        let all = CapabilityScope::All;
        assert!(all.is_all() && !all.is_none());
        assert!(all.matches_file("src/lib.rs"));

        let scope = CapabilityScope::Modules(vec!["engine".into(), "engine::dir_watch".into()]);
        assert!(!scope.is_none() && !scope.is_all());
        for file in [
            "engine.rs",
            "src/engine.rs",
            "crates/x/src/engine/mod.rs",
            "engine/a/b.rs",
        ] {
            assert!(scope.matches_file(file), "{file}");
        }
        for file in [
            "src/engines.rs",
            "src/other/engine.rs",
            "engine/../lib.rs",
            "engine.rs.bak",
        ] {
            assert!(!scope.matches_file(file), "{file}");
        }
        let nested = CapabilityScope::Modules(vec!["engine::dir_watch".into()]);
        for file in [
            "engine/dir_watch.rs",
            "x/src/engine/dir_watch/mod.rs",
            r"src\engine\dir_watch\os.rs",
        ] {
            assert!(nested.matches_file(file), "{file}");
        }
        for file in [
            "engine.rs",
            "src/dir_watch.rs",
            "src/engine/dir_watcher.rs",
            "engine/other.rs",
        ] {
            assert!(!nested.matches_file(file), "{file}");
        }
    }

    #[test]
    fn safe_tier_defaults_and_dotted_grants() {
        let meta = parse_crate_meta("[package.metadata.carnage]\nallow_io = false\nallow_ffi = []");
        assert_eq!(meta, CrateMeta::default());
        for safe in [false, true] {
            assert_eq!(meta.is_tcb_crate(safe), safe);
            assert_eq!(meta.file_requires_tcb(safe, "lib.rs"), safe);
            assert_eq!(meta.file_requires_sans_io(safe, "lib.rs"), safe);
        }
        let meta = parse_crate_meta(
            "[package]\nmetadata.carnage.allow_io = true\nmetadata.carnage.allow_ffi = false",
        );
        assert!(meta.allow_io.is_all());
        assert!(meta.is_tcb_crate(true));
        assert!(!meta.file_requires_sans_io(true, "lib.rs"));
        assert!(meta.config_conflicts("x").is_empty());
    }

    #[test]
    fn mixed_grants_reject_every_module() {
        for key in ["allow_io", "allow_ffi"] {
            for value in [
                "['native', false]",
                "[0, 'native']",
                "['native', ['nested']]",
            ] {
                let meta = parse_crate_meta(&format!("package.metadata.carnage.{key} = {value}"));
                assert!(meta.allow_io.is_none() && meta.allow_ffi.is_none());
                assert_eq!(
                    meta.config_conflicts("app"),
                    BTreeSet::from(["tcb app::invalid_grant".into()])
                );
            }
        }
    }

    #[test]
    fn invalid_ffi_scopes_preserve_crate_checks() {
        for value in ["'true'", "['']", "['engine::']", "['../native']", "['*']"] {
            let meta = parse_crate_meta(&format!("package.metadata.carnage.allow_ffi = {value}"));
            assert!(meta.is_tcb_crate(true), "{value}");
        }
    }

    #[test]
    fn module_grants_are_independent() {
        let meta = parse_crate_meta(
            r#"
            [package.metadata.carnage]
            allow_io = [
                "engine", # adapter
                'engine::dir_watch',
            ]
            allow_ffi = ["native"]
        "#,
        );
        assert_eq!(
            meta.allow_io,
            CapabilityScope::Modules(vec!["engine".into(), "engine::dir_watch".into()])
        );
        assert!(!meta.is_tcb_crate(true));
        assert!(meta.file_requires_tcb(true, "src/engine.rs"));
        assert!(!meta.file_requires_sans_io(true, "src/engine.rs"));
        assert!(!meta.file_requires_tcb(true, "src/native.rs"));
        assert!(meta.file_requires_sans_io(true, "src/native.rs"));
        assert!(meta.config_conflicts("x").is_empty());
    }

    #[test]
    fn explicit_tcb_overrides_either_grant() {
        for grant in [
            "allow_io = ['engine']",
            "allow_ffi = true",
            "allow_io = true\nallow_ffi = true",
        ] {
            let meta =
                parse_crate_meta(&format!("[package.metadata.carnage]\ntcb = true\n{grant}"));
            assert_eq!(
                meta.config_conflicts("x"),
                BTreeSet::from(["tcb x::conflicting_grants".into()])
            );
            for safe in [false, true] {
                assert!(meta.is_tcb_crate(safe));
                assert!(meta.file_requires_tcb(safe, "engine.rs"));
                assert!(meta.file_requires_sans_io(safe, "engine.rs"));
            }
        }
    }

    #[test]
    fn dotted_metadata_and_multiline_modules() {
        let raw = "[workspace]\nmetadata.carnage.tiers = ['safe']\n[package]\nmetadata.carnage.tcb = true\nmetadata.carnage.hot = [\n 'codec', # comment\n 'io',\n]";
        assert!(parse_workspace_tiers(raw).safe);
        let meta = parse_crate_meta(raw);
        assert!(meta.tcb);
        assert_eq!(meta.hot_modules, ["codec", "io"]);
    }

    #[test]
    fn io_requires_a_matching_buffer_in_scope() {
        let file = syn::parse_file(r#"
            fn raw() { loop { out.write(data); } }
            fn shadow() { let w = BufWriter::new(f); for b in bytes { let w = raw; w.write_all(b); } }
            fn mixed() { let r = BufReader::new(f); while ok { other.read(buf); } }
            fn clean(r: &mut BufReader<File>) {
                let w = std::io::BufWriter::with_capacity(64, f);
                loop { w.write_all(data); r.read(data); lock.read(); }
            }
            fn once() { out.write(data); }
            #[test] fn tests() { loop { f.read(buf); } }
        "#).unwrap();
        let hits = audit_hot_file("k", "src/lib.rs", &file);
        assert_eq!(
            hits.iter()
                .filter(|h| h.rule == "hw::unbuffered_io_in_loop")
                .map(|h| h.item.as_str())
                .collect::<Vec<_>>(),
            ["raw", "shadow", "mixed"]
        );
    }

    #[test]
    fn combined_rules_preserve_scopes_and_opt_in() {
        let file = syn::parse_file(r#"
            fn a() { m.lock().unwrap(); std::thread::spawn(task); }
            fn b() { m.read().expect("ok"); let _ = thread::spawn(task); }
            impl T { fn c() { m.write().unwrap(); tokio::spawn(task); loop { w.write(data); } } }
            fn clean() { m.lock()?; f.read(buf).unwrap(); let h = thread::spawn(task); h.join(); other::spawn(task); }
            #[cfg(test)] mod tests { fn ignored() { m.lock().unwrap(); thread::spawn(task); println!(); } }
        "#).unwrap();
        let (hot, keys) = audit_tiered_file(
            "k",
            "lib.rs",
            &file,
            TieredOptions {
                hot: true,
                tcb: true,
                ..Default::default()
            },
        );
        assert_eq!(hot, audit_hot_file("k", "lib.rs", &file));
        assert_eq!(keys.len(), 6, "{keys:?}");
        for name in ["a", "b", "c"] {
            for rule in ["lock_unwrap", "detached_spawn"] {
                assert!(keys.contains(&format!("{rule} lib.rs::{name}")));
            }
        }
        assert_eq!(
            audit_tiered_file("k", "lib.rs", &file, TieredOptions::default()),
            Default::default()
        );
    }

    #[test]
    fn strict_patterns_are_scoped_and_deduplicated() {
        let file = syn::parse_file(
            r#"
            fn f() {
                tokio::fs::read(p); tokio::net::TcpStream::connect(p);
                tokio::process::Command::new(p); tokio::time::sleep(d);
                std::time::Instant::now(); rand::thread_rng(); rand::random::<u8>();
                println!(); println!(); eprintln!();
                static mut VALUE: u8 = 0;
                OnceLock::new(); std::sync::LazyLock::new(f); thread_local! {}
            }
            fn clean() { rand::randomized(); tokio::timer(); let s = "OnceLock"; }
        "#,
        )
        .unwrap();
        let keys = audit_tiered_safe_file("lib.rs", false, false, true, &file);
        let patterns = [
            "tokio::fs",
            "tokio::net",
            "tokio::process",
            "tokio::time",
            "std::time::Instant",
            "rand::thread_rng",
            "rand::random",
            "println!",
            "eprintln!",
            "static mut",
            "OnceLock",
            "LazyLock",
            "thread_local!",
        ];
        assert_eq!(
            keys,
            patterns
                .map(|p| format!("sans_io_strict lib.rs::f::{p}"))
                .into_iter()
                .collect()
        );
        assert_eq!(
            audit_tiered_safe_file("tests/x.rs", true, false, false, &file),
            BTreeSet::from(["test_sleep tests/x.rs::f".into()])
        );
        let binary = syn::parse_file("fn main() { println!(); eprintln!(); }").unwrap();
        assert!(audit_tiered_safe_file("src/main.rs", false, false, true, &binary).is_empty());
    }

    #[test]
    fn file_budget_uses_strict_byte_thresholds() {
        let file = syn::parse_file("").unwrap();
        for (bytes, count) in [(65536, 0), (65537, 1), (131072, 1), (131073, 2)] {
            for test in [false, true] {
                let (_, keys) = audit_tiered_file(
                    "k",
                    "a.rs",
                    &file,
                    TieredOptions {
                        safe: true,
                        test,
                        bytes,
                        ..Default::default()
                    },
                );
                assert_eq!(keys.len(), if test { 0 } else { count });
            }
        }
    }

    #[test]
    fn parses_workspace_tiers_and_crate_meta() {
        let ws = r#"
[workspace]
members = ["a"]

[workspace.metadata.carnage]
tiers = ["fast", "safe", "promises"]
"#;
        let t = parse_workspace_tiers(ws);
        assert!(t.explicit && t.fast && t.safe && t.promises && !t.proven);

        assert!(
            parse_workspace_tiers("[workspace.metadata.carnage]\ntiers = [\n'fast', 'safe',\n]")
                .safe
        );
        assert!(
            !parse_workspace_tiers("[workspace.metadata.carnage]\ntiers = ['unsafe'] # 'safe'")
                .safe
        );

        let narrow = "[workspace.metadata.carnage]\nprofile = \"narrow\"\n";
        let tn = parse_workspace_tiers(narrow);
        assert!(tn.explicit && tn.fast && tn.safe && tn.promises && tn.proven);

        let pkg = "[package]\nname = \"k\"\n[package.metadata.carnage]\nhot = true\ntcb = true\n";
        let m = parse_crate_meta(pkg);
        assert!(m.hot && m.tcb && m.file_is_hot("crates/k/src/any.rs"));

        let scoped = "[package.metadata.carnage]\nhot = [\"analyze\", \"gate\"]\n";
        let ms = parse_crate_meta(scoped);
        assert!(!ms.hot && ms.hot_modules == vec!["analyze", "gate"]);
        assert!(ms.file_is_hot("crates/carnage/src/analyze.rs"));
        assert!(ms.file_is_hot("crates/carnage/src/gate/sub.rs"));
        assert!(!ms.file_is_hot("crates/carnage/src/bin/stress.rs"));
    }

    #[test]
    fn hot_audit_detects_all_hardware_floor_traps_and_ignores_clean_code() {
        let bad = r#"
use std::sync::atomic::AtomicU64;
use std::time::Instant;

struct BadCounters {
    rx: AtomicU64,
    tx: AtomicU64,
}

#[repr(align(128))]
struct GoodCounters {
    rx: AtomicU64,
    tx: AtomicU64,
}

struct BadCatalog(Vec<Box<u64>>);

pub fn hot_bad(items: &[u8], lock: &std::sync::Mutex<Vec<String>>) {
    for i in 0..items.len() {
        let b = items[i];
        let _ = Instant::now();
        let _ = format!("v={b}");
    }
    let mut g = lock.lock().unwrap();
    for x in items {
        g.push(x.to_string());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ignored_test_loop() {
        for i in 0..10 {
            let _ = format!("{i}");
        }
    }
}
"#;
        let parsed = syn::parse_file(bad).unwrap();
        let findings = audit_hot_file("demo_hot", "src/lib.rs", &parsed);
        let rules: BTreeSet<String> = findings
            .iter()
            .map(|f| format!("{}::{}", f.item, f.rule))
            .collect();

        assert!(rules.contains("BadCounters::unpadded_shared_atomic"));
        assert!(!rules.contains("GoodCounters::unpadded_shared_atomic"));
        assert!(rules.contains("BadCatalog::boxed_collection"));
        assert!(rules.contains("hot_bad::clock_in_loop"));
        assert!(rules.contains("hot_bad::alloc_in_loop"));
        assert!(rules.contains("hot_bad::index_in_hot_loop"));
        assert!(rules.contains("hot_bad::work_under_lock"));
        assert!(!rules.iter().any(|r| r.contains("ignored_test_loop")));
    }

    #[test]
    fn tiered_safe_catches_allow_escape_test_sleep_unbounded_channel_and_tcb_forbid() {
        let prod = r#"
#![allow(dead_code)]
use std::sync::mpsc;

#[allow(clippy::unwrap_used)]
pub fn run() {
    let (_tx, _rx) = mpsc::channel::<u32>();
}

#[cfg(test)]
mod tests {
    #[test]
    fn flaky() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
"#;
        let parsed = syn::parse_file(prod).unwrap();
        let keys = audit_tiered_safe_file("crates/core/src/lib.rs", false, true, true, &parsed);
        assert!(keys.contains("escape crates/core/src/lib.rs::allow"));
        assert!(keys.contains("escape crates/core/src/lib.rs::run::allow"));
        assert!(keys.contains("unbounded_channel crates/core/src/lib.rs::run"));
        assert!(keys.contains("test_sleep crates/core/src/lib.rs::flaky"));
        assert!(keys.contains("tcb crates/core/src/lib.rs::missing_forbid_unsafe"));

        let clean_tcb = "#![forbid(unsafe_code)]\npub fn ok() -> u32 { 1 }\n";
        let clean_parsed = syn::parse_file(clean_tcb).unwrap();
        let clean_keys =
            audit_tiered_safe_file("crates/core/src/lib.rs", false, true, true, &clean_parsed);
        assert!(
            clean_keys.is_empty(),
            "clean TCB must emit 0 keys: {clean_keys:?}"
        );
    }

    #[test]
    fn dispatch_card_stays_under_2kb() {
        let h = HotFinding {
            crate_name: "k".into(),
            file: "src/scan.rs".into(),
            line: 12,
            item: "scan".into(),
            rule: "alloc_in_loop".into(),
            layer: 1,
            suggestion: "hoist".into(),
            verify_cmd: "cargo test -p k".into(),
        };
        let card = format_dispatch_card(4, &[h], &[], &BTreeSet::new());
        assert!(card.len() < 2048);
        assert!(card.contains("HOT|L1|alloc_in_loop|src/scan.rs:12|scan|"));
    }
}
