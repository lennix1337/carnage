use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;
use quote::ToTokens;
use serde::{Deserialize, Serialize};
use syn::visit::Visit;
use syn::{ExprCall, ExprMethodCall, Item, ItemFn, ItemImpl, ItemMod, UseTree, Visibility};

use crate::workspace::{CrateInfo, WorkspaceState};

/// Compute the Rust module prefix (e.g. `"sub"` or `"foo::bar"`) for `path` inside `cinfo`.
/// Returns `""` for crate roots (`src/lib.rs`, `src/main.rs`) or unknown paths.
pub fn file_mod_prefix(cinfo: Option<&CrateInfo>, path: &Path) -> String {
    let Some(cinfo) = cinfo else {
        return String::new();
    };
    let Some(src_dir) = cinfo.src_root.parent() else {
        return String::new();
    };
    let canon_src_dir = fs::canonicalize(src_dir).unwrap_or_else(|_| src_dir.to_path_buf());
    let Ok(rel) = path
        .strip_prefix(&canon_src_dir)
        .or_else(|_| path.strip_prefix(src_dir))
    else {
        return String::new();
    };
    if rel == Path::new("lib.rs") || rel == Path::new("main.rs") {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    let comps: Vec<_> = rel.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        let s = comp.as_os_str().to_string_lossy();
        if idx + 1 == comps.len() {
            let stem = s.strip_suffix(".rs").unwrap_or(&s);
            if stem != "mod" {
                parts.push(stem.to_string());
            }
        } else {
            parts.push(s.to_string());
        }
    }
    parts.join("::")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestEntry {
    pub crate_name: String,
    pub test_name: String,
    pub qualified: String,
    #[serde(default)]
    pub test_target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallGraph {
    /// callee bare name -> set of caller qualified names
    pub reverse_edges: BTreeMap<String, BTreeSet<String>>,
    /// All discovered `#[test]` functions across the workspace
    pub tests: Vec<TestEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactPlan {
    pub impacted_tests: Vec<TestEntry>,
    pub skipped_tests: Vec<TestEntry>,
}

struct CalleeCollector {
    callees: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for CalleeCollector {
    fn visit_expr_call(&mut self, node: &'ast ExprCall) {
        if let syn::Expr::Path(ep) = node.func.as_ref()
            && let Some(seg) = ep.path.segments.last() {
                self.callees.insert(seg.ident.to_string());
            }
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        self.callees.insert(node.method.to_string());
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if let Some(seg) = node.path.segments.last() {
            self.callees.insert(seg.ident.to_string());
        }
        syn::visit::visit_expr_path(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        collect_idents_from_tokens(node.tokens.clone(), &mut self.callees);
        syn::visit::visit_macro(self, node);
    }
}

fn collect_idents_from_tokens(stream: proc_macro2::TokenStream, out: &mut BTreeSet<String>) {
    for tt in stream {
        match tt {
            proc_macro2::TokenTree::Ident(id) => {
                out.insert(id.to_string());
            }
            proc_macro2::TokenTree::Group(g) => {
                collect_idents_from_tokens(g.stream(), out);
            }
            _ => {}
        }
    }
}

fn is_test_fn(f: &ItemFn) -> bool {
    f.attrs.iter().any(|a| {
        a.path().is_ident("test")
            || a.path()
                .segments
                .last()
                .map(|s| s.ident == "test")
                .unwrap_or(false)
    })
}

fn qualify_callgraph_item(
    crate_name: &str,
    test_target: Option<&str>,
    mod_prefix: &str,
    name: &str,
) -> String {
    match (test_target, mod_prefix.is_empty()) {
        (Some(target), true) => format!("{crate_name}::test::{target}::{name}"),
        (Some(target), false) => format!("{crate_name}::test::{target}::{mod_prefix}::{name}"),
        (None, true) => format!("{crate_name}::{name}"),
        (None, false) => format!("{crate_name}::{mod_prefix}::{name}"),
    }
}

fn collect_items(
    crate_name: &str,
    items: &[Item],
    mod_prefix: &str,
    test_target: Option<&str>,
    record_tests: bool,
    reverse_edges: &mut BTreeMap<String, BTreeSet<String>>,
    tests: &mut Vec<TestEntry>,
) {
    for item in items {
        match item {
            Item::Fn(f) => {
                let name = f.sig.ident.to_string();
                let qual = qualify_callgraph_item(crate_name, test_target, mod_prefix, &name);
                let mut col = CalleeCollector {
                    callees: BTreeSet::new(),
                };
                col.visit_block(&f.block);
                for callee in col.callees {
                    reverse_edges.entry(callee).or_default().insert(qual.clone());
                }
                if record_tests && is_test_fn(f) {
                    let test_name = if mod_prefix.is_empty() {
                        name
                    } else {
                        format!("{mod_prefix}::{name}")
                    };
                    tests.push(TestEntry {
                        crate_name: crate_name.to_string(),
                        test_name,
                        qualified: qual,
                        test_target: test_target.map(str::to_string),
                    });
                }
            }
            Item::Impl(ItemImpl { items: impl_items, .. }) => {
                for ii in impl_items {
                    if let syn::ImplItem::Fn(m) = ii {
                        let name = m.sig.ident.to_string();
                        let qual = qualify_callgraph_item(crate_name, test_target, "", &name);
                        let mut col = CalleeCollector {
                            callees: BTreeSet::new(),
                        };
                        col.visit_block(&m.block);
                        for callee in col.callees {
                            reverse_edges.entry(callee).or_default().insert(qual.clone());
                        }
                    }
                }
            }
            Item::Mod(ItemMod { ident, content: Some((_, sub)), .. }) => {
                let next = if mod_prefix.is_empty() {
                    ident.to_string()
                } else {
                    format!("{mod_prefix}::{ident}")
                };
                collect_items(
                    crate_name,
                    sub,
                    &next,
                    test_target,
                    record_tests,
                    reverse_edges,
                    tests,
                );
            }
            _ => {}
        }
    }
}

fn normalize_driver_caller(crate_name: &str, caller: &str) -> String {
    let trimmed = caller.trim().trim_start_matches("::");
    let stripped = if let Some(rest) = trimmed.strip_prefix("crate::") {
        rest
    } else if !crate_name.is_empty()
        && let Some(rest) = trimmed.strip_prefix(&format!("{crate_name}::"))
    {
        rest
    } else if !crate_name.is_empty() {
        let norm_crate = crate_name.replace('-', "_");
        if let Some(rest) = trimmed.strip_prefix(&format!("{norm_crate}::")) {
            rest
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    if crate_name.is_empty() {
        stripped.to_string()
    } else {
        format!("{crate_name}::{stripped}")
    }
}

impl CallGraph {
    pub fn build(state: &WorkspaceState) -> Self {
        let mut reverse_edges = BTreeMap::new();
        let mut tests = Vec::new();
        for (path, crate_name) in &state.file_to_crate {
            if let Ok(src) = fs::read_to_string(path)
                && let Ok(file) = syn::parse_file(&src)
            {
                let cinfo = state.crates.get(crate_name);
                if let Some(c) = cinfo
                    && c.is_integration_test_file(path)
                {
                    if let Some((target, mod_prefix)) = c.integration_test_target_and_prefix(path) {
                        collect_items(
                            crate_name,
                            &file.items,
                            &mod_prefix,
                            Some(&target),
                            true,
                            &mut reverse_edges,
                            &mut tests,
                        );
                    } else {
                        collect_items(
                            crate_name,
                            &file.items,
                            "test_helper",
                            None,
                            false,
                            &mut reverse_edges,
                            &mut tests,
                        );
                    }
                } else {
                    let mod_prefix = file_mod_prefix(cinfo, path);
                    collect_items(
                        crate_name,
                        &file.items,
                        &mod_prefix,
                        None,
                        true,
                        &mut reverse_edges,
                        &mut tests,
                    );
                }
            }
        }
        tests.sort_by(|a, b| a.qualified.cmp(&b.qualified));
        Self {
            reverse_edges,
            tests,
        }
    }

    /// Merge compiler-resolved `(caller, callee)` edges from `carnage-driver` into
    /// `reverse_edges`, normalizing `crate_name::` prefixes so `impacted_tests` picks up
    /// trait/method/re-export calls missed by `syn` token-tree heuristics.
    pub fn merge_driver_edges(&mut self, crate_name: &str, edges: &[(String, String)]) {
        for (caller, callee) in edges {
            let caller_trimmed = caller.trim();
            let callee_bare = callee.trim().rsplit("::").next().unwrap_or("").trim();
            if caller_trimmed.is_empty() || callee_bare.is_empty() {
                continue;
            }
            let norm_caller = normalize_driver_caller(crate_name, caller_trimmed);
            self.reverse_edges
                .entry(callee_bare.to_string())
                .or_default()
                .insert(norm_caller);
        }
    }

    /// Compute the exact set of tests reachable from `changed_fns` (bare or qualified names).
    pub fn impacted_tests(&self, changed_fns: &[String]) -> ImpactPlan {
        let mut reachable = BTreeSet::new();
        let mut queue = VecDeque::new();

        for f in changed_fns {
            let bare = f.rsplit("::").next().unwrap_or(f).to_string();
            if reachable.insert(bare.clone()) {
                queue.push_back(bare);
            }
            if reachable.insert(f.clone()) {
                queue.push_back(f.clone());
            }
        }

        while let Some(sym) = queue.pop_front() {
            let bare = sym.rsplit("::").next().unwrap_or(&sym);
            if let Some(callers) = self.reverse_edges.get(bare) {
                for caller in callers {
                    if reachable.insert(caller.clone()) {
                        queue.push_back(caller.clone());
                    }
                }
            }
        }

        let mut impacted_tests = Vec::new();
        let mut skipped_tests = Vec::new();
        for t in &self.tests {
            if reachable.contains(&t.qualified) {
                impacted_tests.push(t.clone());
            } else {
                skipped_tests.push(t.clone());
            }
        }
        ImpactPlan {
            impacted_tests,
            skipped_tests,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolIndex {
    /// Exported symbol key (`"<crate>::<symbol>"`) -> blake3 hex hash of its signature.
    pub exported_hashes: BTreeMap<String, String>,
    /// Exported symbol key (`"<crate>::<symbol>"`) -> downstream crate names referencing it.
    pub reverse_refs: BTreeMap<String, BTreeSet<String>>,
    /// Upstream crate -> downstream crates that re-export (`pub use <dep>`) or wildcard-import
    /// (`use <dep>::*` / `use <dep>;`) it, so any changed/removed symbol fails closed to them.
    pub conservative_rdeps: BTreeMap<String, BTreeSet<String>>,
}

fn hash_signature(tokens: proc_macro2::TokenStream) -> String {
    blake3::hash(tokens.to_string().as_bytes()).to_hex().to_string()
}

fn is_pub(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

fn qualify_symbol(crate_name: &str, mod_prefix: &str, name: &str) -> String {
    if mod_prefix.is_empty() {
        format!("{crate_name}::{name}")
    } else {
        format!("{crate_name}::{mod_prefix}::{name}")
    }
}

fn collect_exported_symbols(
    crate_name: &str,
    items: &[Item],
    mod_prefix: &str,
    out: &mut BTreeMap<String, String>,
) {
    for item in items {
        match item {
            Item::Fn(f) if is_pub(&f.vis) => {
                let mut tokens = proc_macro2::TokenStream::new();
                f.vis.to_tokens(&mut tokens);
                f.sig.to_tokens(&mut tokens);
                let key = qualify_symbol(crate_name, mod_prefix, &f.sig.ident.to_string());
                out.insert(key, hash_signature(tokens));
            }
            Item::Struct(s) if is_pub(&s.vis) => {
                let key = qualify_symbol(crate_name, mod_prefix, &s.ident.to_string());
                out.insert(key, hash_signature(s.to_token_stream()));
            }
            Item::Enum(e) if is_pub(&e.vis) => {
                let key = qualify_symbol(crate_name, mod_prefix, &e.ident.to_string());
                out.insert(key, hash_signature(e.to_token_stream()));
            }
            Item::Trait(t) if is_pub(&t.vis) => {
                let key = qualify_symbol(crate_name, mod_prefix, &t.ident.to_string());
                out.insert(key, hash_signature(t.to_token_stream()));
            }
            Item::Mod(ItemMod {
                vis,
                ident,
                content: Some((_, sub)),
                ..
            }) if is_pub(vis) => {
                let next = if mod_prefix.is_empty() {
                    ident.to_string()
                } else {
                    format!("{mod_prefix}::{ident}")
                };
                collect_exported_symbols(crate_name, sub, &next, out);
            }
            _ => {}
        }
    }
}

fn collect_use_refs(
    tree: &UseTree,
    prefix: &mut Vec<String>,
    norm_to_crate: &BTreeMap<String, String>,
    current_crate: &str,
    reverse_refs: &mut BTreeMap<String, BTreeSet<String>>,
    conservative_rdeps: &mut BTreeMap<String, BTreeSet<String>>,
) {
    match tree {
        UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            collect_use_refs(
                &p.tree,
                prefix,
                norm_to_crate,
                current_crate,
                reverse_refs,
                conservative_rdeps,
            );
            prefix.pop();
        }
        UseTree::Name(n) => {
            let ident = n.ident.to_string();
            if prefix.is_empty() {
                // `use label;` or `pub use label;` — whole-crate import/re-export: fail closed!
                if let Some(owner) = norm_to_crate.get(&ident)
                    && owner != current_crate
                {
                    conservative_rdeps
                        .entry(owner.clone())
                        .or_default()
                        .insert(current_crate.to_string());
                }
            } else {
                record_external_ref(prefix, &ident, norm_to_crate, current_crate, reverse_refs);
            }
        }
        UseTree::Rename(r) => {
            let ident = r.ident.to_string();
            if prefix.is_empty() {
                if let Some(owner) = norm_to_crate.get(&ident)
                    && owner != current_crate
                {
                    conservative_rdeps
                        .entry(owner.clone())
                        .or_default()
                        .insert(current_crate.to_string());
                }
            } else {
                record_external_ref(prefix, &ident, norm_to_crate, current_crate, reverse_refs);
            }
        }
        UseTree::Group(g) => {
            for item in &g.items {
                collect_use_refs(
                    item,
                    prefix,
                    norm_to_crate,
                    current_crate,
                    reverse_refs,
                    conservative_rdeps,
                );
            }
        }
        UseTree::Glob(_) => {
            // `use label::*;` — wildcard import: fail closed to this downstream crate!
            if let Some(first) = prefix.first()
                && let Some(owner) = norm_to_crate.get(first)
                && owner != current_crate
            {
                conservative_rdeps
                    .entry(owner.clone())
                    .or_default()
                    .insert(current_crate.to_string());
            }
        }
    }
}

fn record_external_ref(
    prefix: &[String],
    sym: &str,
    norm_to_crate: &BTreeMap<String, String>,
    current_crate: &str,
    reverse_refs: &mut BTreeMap<String, BTreeSet<String>>,
) {
    let Some(first) = prefix.first() else {
        return;
    };
    let Some(owner) = norm_to_crate.get(first) else {
        return;
    };
    if owner == current_crate {
        return;
    }
    let key = if prefix.len() > 1 {
        let mod_path = prefix[1..].join("::");
        format!("{owner}::{mod_path}::{sym}")
    } else {
        format!("{owner}::{sym}")
    };
    reverse_refs
        .entry(key)
        .or_default()
        .insert(current_crate.to_string());
}

struct ExternalPathCollector<'a> {
    norm_to_crate: &'a BTreeMap<String, String>,
    current_crate: &'a str,
    reverse_refs: &'a mut BTreeMap<String, BTreeSet<String>>,
    conservative_rdeps: &'a mut BTreeMap<String, BTreeSet<String>>,
}

impl<'ast> Visit<'ast> for ExternalPathCollector<'_> {
    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        let mut prefix = Vec::new();
        collect_use_refs(
            &node.tree,
            &mut prefix,
            self.norm_to_crate,
            self.current_crate,
            self.reverse_refs,
            self.conservative_rdeps,
        );
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        if node.segments.len() >= 2 {
            let segs: Vec<String> = node.segments.iter().map(|s| s.ident.to_string()).collect();
            let prefix = &segs[..segs.len() - 1];
            let sym = &segs[segs.len() - 1];
            record_external_ref(
                prefix,
                sym,
                self.norm_to_crate,
                self.current_crate,
                self.reverse_refs,
            );
        }
        syn::visit::visit_path(self, node);
    }
}

impl SymbolIndex {
    pub fn build(state: &WorkspaceState) -> Self {
        let mut exported_hashes = BTreeMap::new();
        let mut norm_to_crate = BTreeMap::new();
        let mut parsed_files = Vec::new();

        for (path, crate_name) in &state.file_to_crate {
            norm_to_crate.insert(crate_name.replace('-', "_"), crate_name.clone());
            if state
                .crates
                .get(crate_name)
                .is_some_and(|c| c.is_integration_test_file(path))
            {
                continue;
            }
            if let Ok(src) = fs::read_to_string(path)
                && let Ok(file) = syn::parse_file(&src) {
                    collect_exported_symbols(crate_name, &file.items, "", &mut exported_hashes);
                    parsed_files.push((crate_name.clone(), file));
                }
        }

        let mut reverse_refs = BTreeMap::new();
        let mut conservative_rdeps = BTreeMap::new();
        for (crate_name, file) in &parsed_files {
            let mut collector = ExternalPathCollector {
                norm_to_crate: &norm_to_crate,
                current_crate: crate_name,
                reverse_refs: &mut reverse_refs,
                conservative_rdeps: &mut conservative_rdeps,
            };
            collector.visit_file(file);
        }

        Self {
            exported_hashes,
            reverse_refs,
            conservative_rdeps,
        }
    }
}

/// Returns all crates that MUST be re-checked when exported symbols change between `old` and `new`:
/// - Always includes the defining crate of any added, changed, or removed symbol.
/// - For changed or removed symbols, includes direct referrers AND any downstream crate that
///   re-exports (`pub use <dep>`) or wildcard-imports (`use <dep>::*`) the defining crate.
pub fn impacted_crates_for_symbol_diff(old: &SymbolIndex, new: &SymbolIndex) -> BTreeSet<String> {
    let mut impacted = BTreeSet::new();

    // Added symbols: always re-check the defining crate itself.
    for sym in new.exported_hashes.keys() {
        if !old.exported_hashes.contains_key(sym)
            && let Some((defining_crate, _)) = sym.split_once("::")
        {
            impacted.insert(defining_crate.to_string());
        }
    }

    // Changed or removed symbols: defining crate + direct referrers + conservative re-exporters.
    for (sym, old_hash) in &old.exported_hashes {
        if new.exported_hashes.get(sym) != Some(old_hash) {
            if let Some((defining_crate, _)) = sym.split_once("::") {
                impacted.insert(defining_crate.to_string());
                for rdeps in [
                    old.conservative_rdeps.get(defining_crate),
                    new.conservative_rdeps.get(defining_crate),
                ]
                .into_iter()
                .flatten()
                {
                    impacted.extend(rdeps.iter().cloned());
                }
            }
            if let Some(crates) = old.reverse_refs.get(sym) {
                impacted.extend(crates.iter().cloned());
            }
            if let Some(crates) = new.reverse_refs.get(sym) {
                impacted.extend(crates.iter().cloned());
            }
        }
    }
    impacted
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn bench_ws_callgraph_scopes_compute_score_inner() {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bench-ws");
        if !ws.exists() {
            return;
        }
        let state = WorkspaceState::discover(&ws).unwrap();
        let cg = CallGraph::build(&state);
        let plan = cg.impacted_tests(&["bench-core::compute_score_inner".into()]);
        let imp_names: BTreeSet<&str> = plan.impacted_tests.iter().map(|t| t.test_name.as_str()).collect();
        let skip_names: BTreeSet<&str> = plan.skipped_tests.iter().map(|t| t.test_name.as_str()).collect();

        assert!(imp_names.contains("tests::test_compute_score_basic"));
        assert!(imp_names.contains("tests::test_engine_quick_score"));
        assert!(imp_names.contains("tests::test_handle_request"));
        assert!(imp_names.contains("tests::test_run_sample"));

        // Unrelated tests MUST be skipped!
        assert!(skip_names.contains("tests::test_format_label_unrelated"));
        assert!(skip_names.contains("tests::test_const_and_rpit"));
        assert!(skip_names.contains("tests::test_render_rows_unrelated"));
    }

    #[test]
    fn symbol_diff_unreferenced_pub_fn_impacts_only_defining_crate() {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bench-ws");
        if !ws.exists() {
            return;
        }
        let state = WorkspaceState::discover(&ws).unwrap();
        let old = SymbolIndex::build(&state);
        let mut new = old.clone();

        // `bench-core::iter_weights` is exported but unreferenced by downstream crates.
        assert!(old.exported_hashes.contains_key("bench-core::iter_weights"));
        assert!(!old.reverse_refs.contains_key("bench-core::iter_weights"));

        new.exported_hashes
            .insert("bench-core::iter_weights".into(), "changed-hash".into());
        let impacted = impacted_crates_for_symbol_diff(&old, &new);
        let expected: BTreeSet<String> = ["bench-core".to_string()].into_iter().collect();
        assert_eq!(impacted, expected, "expected only defining crate, got {impacted:?}");
    }

    #[test]
    fn symbol_diff_compute_score_impacts_only_referencing_crates() {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bench-ws");
        if !ws.exists() {
            return;
        }
        let state = WorkspaceState::discover(&ws).unwrap();
        let old = SymbolIndex::build(&state);
        let mut new = old.clone();

        assert!(old.exported_hashes.contains_key("bench-core::compute_score"));
        assert!(old.exported_hashes.contains_key("bench-core::Record"));
        assert!(old.exported_hashes.contains_key("bench-core::Scorer"));

        new.exported_hashes
            .insert("bench-core::compute_score".into(), "changed-hash".into());
        let impacted = impacted_crates_for_symbol_diff(&old, &new);
        let expected: BTreeSet<String> = ["bench-core".to_string(), "bench-engine".to_string()]
            .into_iter()
            .collect();
        assert_eq!(impacted, expected);

        // Removing a referenced symbol yields the same impacted crate set.
        let mut removed = old.clone();
        removed.exported_hashes.remove("bench-core::compute_score");
        assert_eq!(impacted_crates_for_symbol_diff(&old, &removed), expected);
    }

    #[test]
    fn symbol_diff_adding_unused_pub_fn_scopes_to_defining_crate_only() {
        let old = SymbolIndex::default();
        let mut new = SymbolIndex::default();
        new.exported_hashes
            .insert("label::brand_new_helper".into(), "hash_v1".into());
        let impacted = impacted_crates_for_symbol_diff(&old, &new);
        assert_eq!(impacted, BTreeSet::from(["label".to_string()]));
    }

    #[test]
    fn symbol_diff_reexport_and_wildcard_rdeps_never_false_green() {
        let mut old = SymbolIndex::default();
        old.exported_hashes
            .insert("label::check_target_name".into(), "hash_v1".into());
        old.conservative_rdeps
            .entry("label".into())
            .or_default()
            .insert("loading".into());
        let mut new = old.clone();
        new.exported_hashes
            .insert("label::check_target_name".into(), "hash_v2".into());
        let impacted = impacted_crates_for_symbol_diff(&old, &new);
        assert!(impacted.contains("label"), "defining crate must always be checked");
        assert!(
            impacted.contains("loading"),
            "downstream crate with `pub use label` must fail closed and be checked"
        );
    }
}
