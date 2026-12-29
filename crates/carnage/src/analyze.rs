//! Static workspace analyzer (`carnage analyze -w <ws> [--json]`) and structural
//! ratchet (`carnage ratchet -w <ws>`) using AST inspection + `cargo metadata`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use quote::ToTokens;
use serde::Serialize;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{
    Attribute, Block, Expr, ExprMethodCall, ExprPath, ImplItem, Item, ItemFn, ItemImpl, ItemMod,
    ItemUse, Signature, UseTree, Visibility,
};

use crate::gate::check_sig_and_body_eligibility;
use crate::workspace::WorkspaceState;

#[derive(Debug, Clone, Serialize)]
pub struct VelocityHotspot {
    pub crate_name: String,
    pub file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub fn_name: String,
    pub blast_radius: String,
    pub reason: String,
    pub rdeps: usize,
    pub body_lines: usize,
    pub score: usize,
    pub verify_cmd: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SansIoHotspot {
    pub crate_name: String,
    pub file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub pattern: String,
    pub count: usize,
    pub suggestion: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildConfigGap {
    pub build_system: String,
    pub check: String,
    pub file: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnalyzeReport {
    pub workspace_crates: usize,
    pub isolated_fns: usize,
    pub dep_count: usize,
    pub proc_macro_deps: usize,
    pub unsafe_blocks: usize,
    pub panic_sites: usize,
    pub velocity_hotspots: Vec<VelocityHotspot>,
    pub sans_io_hotspots: Vec<SansIoHotspot>,
    pub build_config_gaps: Vec<BuildConfigGap>,
    #[serde(skip)]
    pub dep_names: BTreeSet<String>,
    #[serde(skip)]
    pub proc_macro_names: BTreeSet<String>,
    #[serde(skip)]
    pub unsafe_sites: BTreeSet<String>,
    #[serde(skip)]
    pub todo_locations: BTreeSet<String>,
    #[serde(skip)]
    pub panic_locations: BTreeSet<String>,
    #[serde(skip)]
    pub monolith_files: BTreeSet<String>,
    #[serde(skip)]
    pub correctness_sites: BTreeSet<String>,
    #[serde(skip)]
    pub perf_sites: BTreeSet<String>,
}

impl AnalyzeReport {
    pub fn ratchet_keys(&self) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for h in &self.velocity_hotspots {
            if h.blast_radius == "pub-fanout" {
                keys.insert(format!("pub_fanout {}", h.crate_name));
            } else {
                let file = h.file.replace('\\', "/");
                keys.insert(format!("velocity {file}::{}", h.fn_name));
            }
        }
        for h in &self.sans_io_hotspots {
            let file = h.file.replace('\\', "/");
            keys.insert(format!("sans_io {file}::{}", h.pattern));
        }
        for g in &self.build_config_gaps {
            keys.insert(format!("build_config {}::{}", g.build_system, g.check));
        }
        for dep in &self.dep_names {
            keys.insert(format!("dep {dep}"));
        }
        for pm in &self.proc_macro_names {
            keys.insert(format!("proc_macro {pm}"));
        }
        for loc in &self.unsafe_sites {
            let loc = loc.replace('\\', "/");
            keys.insert(format!("unsafe {loc}"));
        }
        for loc in &self.panic_locations {
            let loc = loc.replace('\\', "/");
            keys.insert(format!("panic {loc}"));
        }
        for loc in &self.todo_locations {
            let loc = loc.replace('\\', "/");
            keys.insert(format!("todo {loc}"));
        }
        for path in &self.monolith_files {
            let path = path.replace('\\', "/");
            keys.insert(format!("monolith {path}"));
        }
        for loc in &self.correctness_sites {
            let loc = loc.replace('\\', "/");
            keys.insert(format!("correctness {loc}"));
        }
        for loc in &self.perf_sites {
            let loc = loc.replace('\\', "/");
            keys.insert(format!("perf {loc}"));
        }
        keys
    }
}

pub fn audit_build_config(workspace: &Path) -> Vec<BuildConfigGap> {
    let mut gaps = Vec::new();

    if workspace.join("Cargo.toml").exists() {
        let cfg_path = workspace.join(".cargo/config.toml");
        let cfg = fs::read_to_string(&cfg_path).unwrap_or_default();
        let active_lines: String = cfg
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        if !active_lines.contains("lld") && !active_lines.contains("mold") {
            gaps.push(BuildConfigGap {
                build_system: "cargo".to_string(),
                check: "fast_linker".to_string(),
                file: ".cargo/config.toml".to_string(),
                suggestion: "Enable `lld` or `mold` in `.cargo/config.toml` for sub-second dev linking".to_string(),
            });
        }
        if !active_lines.contains("prefer-dynamic") {
            gaps.push(BuildConfigGap {
                build_system: "cargo".to_string(),
                check: "dynamic_linking".to_string(),
                file: ".cargo/config.toml".to_string(),
                suggestion: "Enable `-C prefer-dynamic` in dev `.cargo/config.toml` to avoid static relinking".to_string(),
            });
        }
        if !active_lines.contains("cranelift") {
            gaps.push(BuildConfigGap {
                build_system: "cargo".to_string(),
                check: "cranelift".to_string(),
                file: ".cargo/config.toml".to_string(),
                suggestion: "Install nightly `rustc-codegen-cranelift-preview` and set `codegen-backend = \"cranelift\"` for 2x-4x faster dev codegen".to_string(),
            });
        }
    }

    let is_bazel = workspace.join("MODULE.bazel").exists()
        || workspace.join("WORKSPACE").exists()
        || workspace.join("WORKSPACE.bazel").exists();
    if is_bazel {
        let bazelrc = fs::read_to_string(workspace.join(".bazelrc")).unwrap_or_default();
        let active_rc: String = bazelrc
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        if !active_rc.contains("lld") && !active_rc.contains("mold") {
            gaps.push(BuildConfigGap {
                build_system: "bazel".to_string(),
                check: "fast_linker".to_string(),
                file: ".bazelrc".to_string(),
                suggestion: "Enable `lld` or `mold` in `.bazelrc` for faster fastbuild/test linking".to_string(),
            });
        }
        if !active_rc.contains("pipelined_compilation") {
            gaps.push(BuildConfigGap {
                build_system: "bazel".to_string(),
                check: "pipelined_compilation".to_string(),
                file: ".bazelrc".to_string(),
                suggestion: "Enable `--@rules_rust//rust/settings:pipelined_compilation=true` in `.bazelrc`".to_string(),
            });
        }
        if !active_rc.contains("carnage_header") {
            gaps.push(BuildConfigGap {
                build_system: "bazel".to_string(),
                check: "carnage_header".to_string(),
                file: ".bazelrc".to_string(),
                suggestion: "Wire `@carnage//crates/carnage:carnage_header` for Bazel Turbine early cutoff".to_string(),
            });
        }
    }

    gaps
}

fn is_test_attr(attrs: &[Attribute]) -> bool {
    for attr in attrs {
        if attr.path().is_ident("test") {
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

fn classify_io_path(segments: &[String]) -> Option<(&'static str, &'static str)> {
    let joined = segments.join("::");
    if segments.first().map(String::as_str) == Some("std") {
        match segments.get(1).map(String::as_str) {
            Some("fs") => {
                return Some((
                    "std::fs",
                    "Pass a narrow `Fs` trait and enforce with `clippy.toml` (`disallowed-types`)",
                ));
            }
            Some("net") => {
                return Some((
                    "std::net",
                    "Pass a narrow `Net` trait for deterministic sans-IO testing",
                ));
            }
            Some("process") => {
                return Some((
                    "std::process",
                    "Pass a narrow `Process` capability trait instead of spawning directly",
                ));
            }
            Some("env") => {
                return Some((
                    "std::env",
                    "Pass explicit config/env values instead of reading global environment state",
                ));
            }
            Some("time") if joined.contains("SystemTime") => {
                return Some((
                    "std::time::SystemTime",
                    "Pass a `Clock` trait instead of reading wall-clock time",
                ));
            }
            Some("thread") if joined.contains("sleep") => {
                return Some((
                    "std::thread::sleep",
                    "Replace wall-clock sleeps with readiness handshakes or virtual clocks",
                ));
            }
            _ => {}
        }
    }
    if joined == "SystemTime::now" || joined.ends_with("::SystemTime::now") {
        return Some((
            "std::time::SystemTime",
            "Pass a `Clock` trait instead of reading wall-clock time",
        ));
    }
    if joined == "thread::sleep" || joined.ends_with("::thread::sleep") {
        return Some((
            "std::thread::sleep",
            "Replace wall-clock sleeps with readiness handshakes or virtual clocks",
        ));
    }
    None
}

fn is_test_source_path(rel_path: &str) -> bool {
    let norm = rel_path.replace('\\', "/");
    let file_name = norm.rsplit('/').next().unwrap_or(&norm);
    norm.starts_with("tests/")
        || norm.contains("/tests/")
        || norm.starts_with("benches/")
        || norm.contains("/benches/")
        || file_name == "tests.rs"
        || file_name.ends_with("_tests.rs")
        || file_name.ends_with("_test.rs")
        || (file_name.starts_with("test_") && file_name.ends_with(".rs"))
}

fn has_workspace_dep_glob(
    tree: &UseTree,
    leading: Option<&str>,
    workspace_dep_lib_names: &BTreeSet<String>,
) -> bool {
    match tree {
        UseTree::Glob(_) => leading.is_some_and(|seg| workspace_dep_lib_names.contains(seg)),
        UseTree::Path(p) => {
            let ident = p.ident.to_string();
            let next_leading = leading.unwrap_or(&ident);
            has_workspace_dep_glob(&p.tree, Some(next_leading), workspace_dep_lib_names)
        }
        UseTree::Group(g) => g
            .items
            .iter()
            .any(|sub| has_workspace_dep_glob(sub, leading, workspace_dep_lib_names)),
        _ => false,
    }
}

fn has_parent_relative_path_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        if !a.path().is_ident("path") {
            return false;
        }
        let s = quote::ToTokens::to_token_stream(a).to_string();
        s.contains("\"../") || s.contains("\"\\\\..")
    })
}

fn collect_use_paths(tree: &UseTree, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    match tree {
        UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            collect_use_paths(&p.tree, prefix, out);
            prefix.pop();
        }
        UseTree::Name(n) => {
            prefix.push(n.ident.to_string());
            out.push(prefix.clone());
            prefix.pop();
        }
        UseTree::Rename(r) => {
            prefix.push(r.ident.to_string());
            out.push(prefix.clone());
            prefix.pop();
        }
        UseTree::Glob(_) => {
            out.push(prefix.clone());
        }
        UseTree::Group(g) => {
            for item in &g.items {
                collect_use_paths(item, prefix, out);
            }
        }
    }
}

const MONOLITH_LINE_LIMIT: usize = 1500;
const LARGE_INLINE_ALWAYS_STMTS: usize = 25;

fn has_inline_always_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("inline") {
            return false;
        }
        let tokens = attr.meta.to_token_stream().to_string();
        let compact: String = tokens.chars().filter(|c| !c.is_whitespace()).collect();
        compact == "inline(always)"
    })
}

struct AstAuditVisitor<'a> {
    crate_name: &'a str,
    rel_file: &'a str,
    rdeps: usize,
    skip_sans_io: bool,
    workspace_dep_lib_names: &'a BTreeSet<String>,
    current_fn: Option<String>,
    isolated_fns: usize,
    unsafe_blocks: usize,
    panic_sites: usize,
    unsafe_sites: BTreeSet<String>,
    in_loop: bool,
    todo_locations: BTreeSet<String>,
    panic_locations: BTreeSet<String>,
    correctness_sites: BTreeSet<String>,
    perf_sites: BTreeSet<String>,
    velocity_hotspots: Vec<VelocityHotspot>,
    /// pattern -> (count, first_start_line, first_end_line, suggestion)
    io_hits: BTreeMap<&'static str, (usize, usize, usize, &'static str)>,
}

impl<'a> AstAuditVisitor<'a> {
    fn location_key(&self) -> String {
        match &self.current_fn {
            Some(name) => format!("{}::{name}", self.rel_file),
            None => self.rel_file.to_string(),
        }
    }

    fn record_unsafe(&mut self) {
        self.unsafe_blocks += 1;
        self.unsafe_sites.insert(self.location_key());
    }

    fn visit_function_body(&mut self, block: &Block) {
        let outer = std::mem::take(&mut self.in_loop);
        self.visit_block(block);
        self.in_loop = outer;
    }

    fn record_panic(&mut self) {
        self.panic_sites += 1;
        self.panic_locations.insert(self.location_key());
    }

    fn record_dbg(&mut self) {
        if let Some(fn_name) = &self.current_fn {
            self.correctness_sites
                .insert(format!("{}::{fn_name}::dbg", self.rel_file));
        }
    }

    fn check_large_inline_always(&mut self, attrs: &[Attribute], sig: &Signature, block: &Block) {
        if has_inline_always_attr(attrs) && block.stmts.len() > LARGE_INLINE_ALWAYS_STMTS {
            self.perf_sites.insert(format!(
                "{}::{}::large_inline_always",
                self.rel_file, sig.ident
            ));
        }
    }

    fn record_io(&mut self, pat: &'static str, suggestion: &'static str, span: proc_macro2::Span) {
        if self.skip_sans_io {
            return;
        }
        let start = span.start().line;
        let end = span.end().line;
        self.io_hits
            .entry(pat)
            .and_modify(|entry| entry.0 += 1)
            .or_insert((1, start, end, suggestion));
    }

    fn inspect_fn(
        &mut self,
        vis: &Visibility,
        attrs: &[Attribute],
        sig: &Signature,
        block: &Block,
        span: proc_macro2::Span,
    ) {
        if is_test_attr(attrs) {
            return;
        }
        if sig.unsafety.is_some() {
            self.record_unsafe();
        }
        self.check_large_inline_always(attrs, sig, block);
        match check_sig_and_body_eligibility(vis, attrs, sig, block) {
            Ok(()) => self.isolated_fns += 1,
            Err(reason) => {
                let body_lines = block.stmts.len();
                if body_lines >= 4 {
                    let score = body_lines * (self.rdeps + 1);
                    let blast_radius = if matches!(vis, Visibility::Inherited) {
                        "private-body"
                    } else {
                        "pub-interface"
                    };
                    self.velocity_hotspots.push(VelocityHotspot {
                        crate_name: self.crate_name.to_string(),
                        file: self.rel_file.to_string(),
                        start_line: span.start().line,
                        end_line: span.end().line,
                        fn_name: sig.ident.to_string(),
                        blast_radius: blast_radius.to_string(),
                        reason: reason.to_string(),
                        rdeps: self.rdeps,
                        body_lines,
                        score,
                        verify_cmd: format!("carnage test -w . -p {}", self.crate_name),
                        suggestion: format!(
                            "Extract body into concrete `fn {}_inner(...)` so edits hit the 12-15 ms fast path",
                            sig.ident
                        ),
                    });
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for AstAuditVisitor<'_> {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if is_test_attr(&node.attrs) {
            return;
        }
        if has_parent_relative_path_attr(&node.attrs) {
            let line = node.span().start().line;
            self.velocity_hotspots.push(VelocityHotspot {
                crate_name: self.crate_name.to_string(),
                file: self.rel_file.to_string(),
                start_line: line,
                end_line: line,
                fn_name: format!("mod {}", node.ident),
                blast_radius: "parent-relative-include".to_string(),
                reason: "#[path = \"../...\"] forces carnage_header to fail closed".to_string(),
                rdeps: self.rdeps,
                body_lines: 1,
                score: (self.rdeps + 1) * 5,
                verify_cmd: format!("carnage check -w . -p {}", self.crate_name),
                suggestion: "Keep module files inside the crate's `src/` tree instead of `#[path = \"../...\"]`".to_string(),
            });
        }
        syn::visit::visit_item_mod(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if is_test_attr(&node.attrs) {
            return;
        }
        let prev_fn = self.current_fn.replace(node.sig.ident.to_string());
        self.inspect_fn(&node.vis, &node.attrs, &node.sig, &node.block, node.span());
        self.visit_function_body(&node.block);
        self.current_fn = prev_fn;
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if is_test_attr(&node.attrs) {
            return;
        }
        if node.unsafety.is_some() {
            self.record_unsafe();
        }
        let is_inherent = node.trait_.is_none();
        for item in &node.items {
            if let ImplItem::Fn(method) = item {
                if is_test_attr(&method.attrs) {
                    continue;
                }
                let prev_fn = self.current_fn.replace(method.sig.ident.to_string());
                if is_inherent {
                    self.inspect_fn(
                        &method.vis,
                        &method.attrs,
                        &method.sig,
                        &method.block,
                        method.span(),
                    );
                } else {
                    if method.sig.unsafety.is_some() {
                        self.record_unsafe();
                    }
                    self.check_large_inline_always(&method.attrs, &method.sig, &method.block);
                }
                self.visit_function_body(&method.block);
                self.current_fn = prev_fn;
            }
        }
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        if is_test_attr(&node.attrs) {
            return;
        }
        if has_workspace_dep_glob(&node.tree, None, self.workspace_dep_lib_names) {
            let line = node.span().start().line;
            self.velocity_hotspots.push(VelocityHotspot {
                crate_name: self.crate_name.to_string(),
                file: self.rel_file.to_string(),
                start_line: line,
                end_line: line,
                fn_name: "<glob-import>".to_string(),
                blast_radius: "glob-import".to_string(),
                reason: "wildcard `use ...::*;` forces pub-pruning to fail closed".to_string(),
                rdeps: self.rdeps,
                body_lines: 1,
                score: (self.rdeps + 1) * 5,
                verify_cmd: format!("carnage check -w . -p {}", self.crate_name),
                suggestion: "Replace `use dep::*;` with explicit imports so per-symbol pub pruning stays active".to_string(),
            });
        }
        let mut prefix = Vec::new();
        let mut paths = Vec::new();
        collect_use_paths(&node.tree, &mut prefix, &mut paths);
        for segs in paths {
            if let Some((pat, suggestion)) = classify_io_path(&segs) {
                self.record_io(pat, suggestion, node.span());
            }
        }
    }

    fn visit_expr_path(&mut self, node: &'ast ExprPath) {
        let segs: Vec<String> = node
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        if let Some((pat, suggestion)) = classify_io_path(&segs) {
            self.record_io(pat, suggestion, node.span());
        }
        syn::visit::visit_expr_path(self, node);
    }

    fn visit_expr(&mut self, node: &'ast Expr) {
        if matches!(node, Expr::Unsafe(_)) {
            self.record_unsafe();
        }
        let body = match node {
            Expr::ForLoop(expr) => {
                self.visit_expr(&expr.expr);
                &expr.body
            }
            Expr::While(expr) => {
                self.visit_expr(&expr.cond);
                &expr.body
            }
            Expr::Loop(expr) => &expr.body,
            _ => return syn::visit::visit_expr(self, node),
        };
        let outer = std::mem::replace(&mut self.in_loop, true);
        self.visit_block(body);
        self.in_loop = outer;
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        let m = node.method.to_string();
        if m == "unwrap" || m == "expect" {
            self.record_panic();
        }
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        if let Some(ident) = node.path.segments.last().map(|s| s.ident.to_string()) {
            if ident.as_str() == "dbg" {
                self.record_dbg();
            } else if matches!(ident.as_str(), "todo" | "unimplemented") {
                self.todo_locations.insert(self.location_key());
            } else if ident == "format" && self.in_loop && self.current_fn.is_some() {
                self.perf_sites
                    .insert(format!("{}::alloc_in_loop", self.location_key()));
            } else if ident == "panic" {
                self.record_panic();
            } else if matches!(ident.as_str(), "include_str" | "include_bytes" | "include")
                && node.tokens.to_string().contains("\"../")
            {
                let line = node.span().start().line;
                self.velocity_hotspots.push(VelocityHotspot {
                    crate_name: self.crate_name.to_string(),
                    file: self.rel_file.to_string(),
                    start_line: line,
                    end_line: line,
                    fn_name: format!("{ident}!"),
                    blast_radius: "parent-relative-include".to_string(),
                    reason: format!("{ident}!(\"../...\") forces carnage_header to fail closed"),
                    rdeps: self.rdeps,
                    body_lines: 1,
                    score: (self.rdeps + 1) * 5,
                    verify_cmd: format!("carnage check -w . -p {}", self.crate_name),
                    suggestion: "Move included assets inside the crate directory or load via workspace data".to_string(),
                });
            }
        }
        syn::visit::visit_macro(self, node);
    }
}

fn count_pub_items(items: &[Item]) -> usize {
    items
        .iter()
        .filter(|item| match item {
            Item::Fn(i) => matches!(i.vis, Visibility::Public(_)),
            Item::Struct(i) => matches!(i.vis, Visibility::Public(_)),
            Item::Enum(i) => matches!(i.vis, Visibility::Public(_)),
            Item::Trait(i) => matches!(i.vis, Visibility::Public(_)),
            Item::Type(i) => matches!(i.vis, Visibility::Public(_)),
            Item::Const(i) => matches!(i.vis, Visibility::Public(_)),
            Item::Static(i) => matches!(i.vis, Visibility::Public(_)),
            Item::Mod(i) => !is_test_attr(&i.attrs) && matches!(i.vis, Visibility::Public(_)),
            _ => false,
        })
        .count()
}

fn check_pub_fanout_hotspot(
    crate_name: &str,
    root_rel: &str,
    pub_items: usize,
    rdeps: usize,
) -> Option<VelocityHotspot> {
    if rdeps == 0 || pub_items * rdeps < 100 {
        return None;
    }
    Some(VelocityHotspot {
        crate_name: crate_name.to_string(),
        file: root_rel.to_string(),
        start_line: 1,
        end_line: 1,
        fn_name: format!("<pub-fanout:{pub_items}-items>"),
        blast_radius: "pub-fanout".to_string(),
        reason: format!("fat shared crate ({pub_items} pub items, {rdeps} rdeps)"),
        rdeps,
        body_lines: pub_items,
        score: pub_items * rdeps,
        verify_cmd: format!("carnage check -w . -p {crate_name}"),
        suggestion: format!(
            "Split unrelated pub modules out of `{crate_name}` ({pub_items} pub items x {rdeps} rdeps) so pub signature edits do not rebuild all {rdeps} downstream crates"
        ),
    })
}

struct DependencyAudit {
    dep_count: usize,
    proc_macro_deps: usize,
    dep_names: BTreeSet<String>,
    proc_macro_names: BTreeSet<String>,
}

fn host_target_triple() -> Option<String> {
    let out = Command::new("rustc").arg("-vV").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("host:"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_cargo_metadata(stdout: &[u8]) -> Option<DependencyAudit> {
    let val = serde_json::from_slice::<serde_json::Value>(stdout).ok()?;
    let member_ids: BTreeSet<String> = val
        .get("workspace_members")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut dep_count = 0usize;
    let mut proc_macro_deps = 0usize;
    let mut dep_names = BTreeSet::new();
    let mut proc_macro_names = BTreeSet::new();
    if let Some(pkgs) = val.get("packages").and_then(|v| v.as_array()) {
        for pkg in pkgs {
            let Some(id) = pkg.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if member_ids.contains(id) {
                continue;
            }
            dep_count += 1;
            let name = pkg.get("name").and_then(|v| v.as_str());
            if let Some(n) = name {
                dep_names.insert(n.to_string());
            }
            let is_proc_macro = pkg
                .get("targets")
                .and_then(|v| v.as_array())
                .is_some_and(|targets| {
                    targets.iter().any(|t| {
                        t.get("kind")
                            .and_then(|k| k.as_array())
                            .is_some_and(|kinds| kinds.iter().any(|k| k == "proc-macro"))
                    })
                });
            if is_proc_macro {
                proc_macro_deps += 1;
                if let Some(n) = name {
                    proc_macro_names.insert(n.to_string());
                }
            }
        }
    }
    Some(DependencyAudit {
        dep_count,
        proc_macro_deps,
        dep_names,
        proc_macro_names,
    })
}

fn run_cargo_metadata(workspace: &Path, extra_args: &[&str]) -> Option<DependencyAudit> {
    let mut cmd = Command::new("cargo");
    cmd.args(["metadata", "--format-version", "1"])
        .args(extra_args)
        .current_dir(workspace);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_cargo_metadata(&out.stdout)
}

fn is_dep_table_header(header: &str) -> bool {
    matches!(
        header,
        "[dependencies]"
            | "[dev-dependencies]"
            | "[build-dependencies]"
            | "[workspace.dependencies]"
    ) || (header.starts_with("[target.")
        && (header.ends_with(".dependencies]")
            || header.ends_with(".dev-dependencies]")
            || header.ends_with(".build-dependencies]")))
}

fn parse_cargo_toml_dep_names(raw: &str, out: &mut BTreeSet<String>) {
    let mut in_dep_section = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_dep_section = is_dep_table_header(trimmed);
            for prefix in [
                "[dependencies.",
                "[dev-dependencies.",
                "[build-dependencies.",
                "[workspace.dependencies.",
            ] {
                if let Some(rest) = trimmed
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(']'))
                {
                    let name = rest.trim().trim_matches('"').trim_matches('\'');
                    if !name.is_empty() {
                        out.insert(name.to_string());
                    }
                }
            }
            continue;
        }
        if in_dep_section
            && let Some((k, _)) = trimmed.split_once('=')
        {
            let name = k.trim().trim_matches('"').trim_matches('\'');
            if !name.is_empty() {
                out.insert(name.to_string());
            }
        }
    }
}

fn parse_cargo_lock_dep_names(raw: &str, member_names: &BTreeSet<String>) -> (usize, BTreeSet<String>) {
    let mut count = 0usize;
    let mut names = BTreeSet::new();
    let mut in_pkg = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed == "[[package]]" {
            in_pkg = true;
            continue;
        }
        if trimmed.starts_with('[') {
            in_pkg = false;
            continue;
        }
        if in_pkg
            && let Some(rest) = trimmed.strip_prefix("name = ")
        {
            let name = rest.trim().trim_matches('"');
            if !name.is_empty() && !member_names.contains(name) {
                count += 1;
                names.insert(name.to_string());
            }
            in_pkg = false;
        }
    }
    (count, names)
}

fn parse_dependencies_fallback(workspace: &Path, state: &WorkspaceState) -> DependencyAudit {
    let member_names: BTreeSet<String> = state.crates.keys().cloned().collect();
    let lock_path = workspace.join("Cargo.lock");
    if let Ok(lock_raw) = fs::read_to_string(&lock_path) {
        let (dep_count, dep_names) = parse_cargo_lock_dep_names(&lock_raw, &member_names);
        if dep_count > 0 {
            return DependencyAudit {
                dep_count,
                proc_macro_deps: 0,
                dep_names,
                proc_macro_names: BTreeSet::new(),
            };
        }
    }

    let mut dep_names = BTreeSet::new();
    if let Ok(root_toml) = fs::read_to_string(workspace.join("Cargo.toml")) {
        parse_cargo_toml_dep_names(&root_toml, &mut dep_names);
    }
    for info in state.crates.values() {
        if let Ok(toml_raw) = fs::read_to_string(info.manifest_dir.join("Cargo.toml")) {
            parse_cargo_toml_dep_names(&toml_raw, &mut dep_names);
        }
    }
    dep_names.retain(|n| !member_names.contains(n));
    let dep_count = dep_names.len();
    DependencyAudit {
        dep_count,
        proc_macro_deps: 0,
        dep_names,
        proc_macro_names: BTreeSet::new(),
    }
}

fn query_dependencies(workspace: &Path, state: &WorkspaceState) -> DependencyAudit {
    let has_lock = workspace.join("Cargo.lock").exists();
    if has_lock {
        if let Some(audit) = run_cargo_metadata(workspace, &["--locked", "--offline"]) {
            return audit;
        }
        if let Some(host) = host_target_triple() {
            if let Some(audit) = run_cargo_metadata(
                workspace,
                &["--locked", "--offline", "--filter-platform", &host],
            ) {
                return audit;
            }
            if let Some(audit) =
                run_cargo_metadata(workspace, &["--offline", "--filter-platform", &host])
            {
                return audit;
            }
        }
    } else {
        if let Some(audit) = run_cargo_metadata(workspace, &["--offline"]) {
            return audit;
        }
        if let Some(host) = host_target_triple()
            && let Some(audit) =
                run_cargo_metadata(workspace, &["--offline", "--filter-platform", &host])
        {
            return audit;
        }
    }

    parse_dependencies_fallback(workspace, state)
}

pub fn run_analyze(workspace: &Path) -> Result<AnalyzeReport, String> {
    let state = WorkspaceState::discover(workspace)?;
    let ws_canon = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let dep_audit = query_dependencies(workspace, &state);
    let mut isolated_fns = 0usize;
    let mut unsafe_blocks = 0usize;
    let mut panic_sites = 0usize;
    let mut unsafe_sites = BTreeSet::new();
    let mut todo_locations = BTreeSet::new();
    let mut panic_locations = BTreeSet::new();
    let mut monolith_files = BTreeSet::new();
    let mut correctness_sites = BTreeSet::new();
    let mut perf_sites = BTreeSet::new();
    let mut velocity_hotspots = Vec::new();
    let mut sans_io_hotspots = Vec::new();

    for (crate_name, info) in &state.crates {
        let rdeps = info.rdeps.len();
        let workspace_dep_lib_names: BTreeSet<String> = state
            .crates
            .values()
            .filter(|c| c.name != *crate_name)
            .map(|c| c.lib_name.clone())
            .collect();
        let mut crate_pub_items: usize = 0;
        let crate_root_rel = info
            .rs_files
            .first()
            .map(|p| {
                p.strip_prefix(&ws_canon)
                    .or_else(|_| p.strip_prefix(workspace))
                    .unwrap_or(p)
                    .display()
                    .to_string()
            })
            .unwrap_or_else(|| format!("{crate_name}/src/lib.rs"));
        for file_path in &info.rs_files {
            let Ok(src) = fs::read_to_string(file_path) else {
                continue;
            };
            let rel = file_path
                .strip_prefix(&ws_canon)
                .or_else(|_| file_path.strip_prefix(workspace))
                .unwrap_or(file_path)
                .display()
                .to_string();

            let Ok(parsed) = syn::parse_file(&src) else {
                continue;
            };

            if is_test_source_path(&rel) {
                continue;
            }
            if src.lines().count() > MONOLITH_LINE_LIMIT {
                monolith_files.insert(rel.clone());
            }
            let skip_sans_io = rel.contains("/bin/") || rel.ends_with("/main.rs");
            crate_pub_items += count_pub_items(&parsed.items);

            let mut visitor = AstAuditVisitor {
                crate_name,
                rel_file: &rel,
                rdeps,
                skip_sans_io,
                workspace_dep_lib_names: &workspace_dep_lib_names,
                in_loop: false,
                current_fn: None,
                isolated_fns: 0,
                unsafe_blocks: 0,
                panic_sites: 0,
                unsafe_sites: BTreeSet::new(),
                todo_locations: BTreeSet::new(),
                panic_locations: BTreeSet::new(),
                correctness_sites: BTreeSet::new(),
                perf_sites: BTreeSet::new(),
                velocity_hotspots: Vec::new(),
                io_hits: BTreeMap::new(),
            };
            for item in &parsed.items {
                if let Item::Mod(m) = item
                    && is_test_attr(&m.attrs)
                {
                    continue;
                }
                visitor.visit_item(item);
            }

            isolated_fns += visitor.isolated_fns;
            unsafe_blocks += visitor.unsafe_blocks;
            panic_sites += visitor.panic_sites;
            unsafe_sites.extend(visitor.unsafe_sites);
            todo_locations.extend(visitor.todo_locations);
            panic_locations.extend(visitor.panic_locations);
            correctness_sites.extend(visitor.correctness_sites);
            perf_sites.extend(visitor.perf_sites);
            velocity_hotspots.extend(visitor.velocity_hotspots);
            for (pat, (count, start_line, end_line, suggestion)) in visitor.io_hits {
                sans_io_hotspots.push(SansIoHotspot {
                    crate_name: crate_name.clone(),
                    file: rel.clone(),
                    start_line,
                    end_line,
                    pattern: pat.to_string(),
                    count,
                    suggestion: suggestion.to_string(),
                });
            }
        }
        if let Some(fanout) =
            check_pub_fanout_hotspot(crate_name, &crate_root_rel, crate_pub_items, rdeps)
        {
            velocity_hotspots.push(fanout);
        }
    }

    velocity_hotspots.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.start_line.cmp(&b.start_line))
    });
    sans_io_hotspots.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.pattern.cmp(&b.pattern))
    });

    let build_config_gaps = audit_build_config(workspace);

    Ok(AnalyzeReport {
        workspace_crates: state.crates.len(),
        isolated_fns,
        dep_count: dep_audit.dep_count,
        proc_macro_deps: dep_audit.proc_macro_deps,
        unsafe_blocks,
        panic_sites,
        velocity_hotspots,
        sans_io_hotspots,
        build_config_gaps,
        dep_names: dep_audit.dep_names,
        proc_macro_names: dep_audit.proc_macro_names,
        unsafe_sites,
        todo_locations,
        panic_locations,
        monolith_files,
        correctness_sites,
        perf_sites,
    })
}

pub const RATCHET_HEADER: &str =
    "# carnage ratchet allowlist (sorted, 1 entry per line, zero line numbers)\n";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RatchetResult {
    pub ok: bool,
    pub tightened: bool,
    pub baseline_count: usize,
    pub current_count: usize,
    pub regressions: Vec<String>,
    pub fixed: Vec<String>,
    pub category_counts: BTreeMap<String, usize>,
}

pub fn count_ratchet_categories(keys: &BTreeSet<String>) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for k in keys {
        if let Some(cat) = k.split_whitespace().next() {
            *counts.entry(cat.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

pub fn format_category_breakdown(counts: &BTreeMap<String, usize>) -> String {
    counts
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|(cat, count)| format!("{count} {cat}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn format_ratchet_txt(keys: &BTreeSet<String>) -> String {
    let mut out = String::from(RATCHET_HEADER);
    for k in keys {
        out.push_str(k);
        out.push('\n');
    }
    out
}

pub fn parse_ratchet_txt(raw: &str) -> BTreeSet<String> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

pub fn evaluate_ratchet(
    allowed: &BTreeSet<String>,
    current: &BTreeSet<String>,
) -> RatchetResult {
    let regressions: Vec<String> = current.difference(allowed).cloned().collect();
    let fixed: Vec<String> = allowed.difference(current).cloned().collect();
    let ok = regressions.is_empty();
    let tightened = ok && !fixed.is_empty();
    RatchetResult {
        ok,
        tightened,
        baseline_count: allowed.len(),
        current_count: current.len(),
        regressions,
        fixed,
        category_counts: count_ratchet_categories(current),
    }
}

pub fn run_ratchet(
    workspace: &Path,
    update: bool,
    check_only: bool,
) -> Result<RatchetResult, String> {
    let report = run_analyze(workspace)?;
    let current = report.ratchet_keys();
    let path = workspace.join(".carnage").join("ratchet.txt");
    let legacy_path = workspace.join(".carnage").join("ratchet.json");
    let read_only = check_only
        || std::env::var_os("CI").is_some()
        || std::env::var_os("CARNAGE_RATCHET_READONLY").is_some();

    if (update && !check_only) || !path.exists() {
        if read_only && !path.exists() {
            if legacy_path.exists() {
                return Err(format!(
                    "ratchet baseline missing in read-only mode: {} (found legacy {}; run `carnage ratchet --init` to migrate)",
                    path.display(),
                    legacy_path.display()
                ));
            }
            return Err(format!(
                "ratchet baseline missing in read-only mode: {}",
                path.display()
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create .carnage: {e}"))?;
        }
        fs::write(&path, format_ratchet_txt(&current))
            .map_err(|e| format!("write ratchet: {e}"))?;
        return Ok(RatchetResult {
            ok: true,
            tightened: false,
            baseline_count: current.len(),
            current_count: current.len(),
            regressions: Vec::new(),
            fixed: Vec::new(),
            category_counts: count_ratchet_categories(&current),
        });
    }

    let raw = fs::read_to_string(&path).map_err(|e| format!("read ratchet: {e}"))?;
    let allowed = parse_ratchet_txt(&raw);
    let res = evaluate_ratchet(&allowed, &current);
    if res.tightened && !read_only {
        fs::write(&path, format_ratchet_txt(&current))
            .map_err(|e| format!("tighten ratchet: {e}"))?;
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyze_runs_on_bench_ws() {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("fixtures/bench-ws");
        let report = run_analyze(&ws).unwrap();
        assert_eq!(report.workspace_crates, 6);
        assert!(report.isolated_fns >= 2);
    }

    #[test]
    fn ast_visitor_ignores_string_literals_and_catches_aliased_imports() {
        let src = r#"
            use std::fs::File;
            const DOC: &str = "std::net::TcpStream SystemTime::now thread::sleep";

            pub fn read_cfg() -> usize {
                let _ = DOC;
                unsafe { 1usize }
            }

            #[cfg(test)]
            mod tests {
                use std::net::TcpStream;
                #[test]
                fn ignored_in_ratchet() {
                    let _ = Some(1).unwrap();
                    let _ = core::any::type_name::<TcpStream>();
                }
            }
        "#;
        let parsed = syn::parse_file(src).unwrap();
        let empty_ws_deps = BTreeSet::new();
        let mut visitor = AstAuditVisitor {
            crate_name: "demo",
            rel_file: "src/lib.rs",
            rdeps: 2,
            skip_sans_io: false,
            workspace_dep_lib_names: &empty_ws_deps,
            in_loop: false,
            current_fn: None,
            isolated_fns: 0,
            unsafe_blocks: 0,
            panic_sites: 0,
            unsafe_sites: BTreeSet::new(),
            todo_locations: BTreeSet::new(),
            panic_locations: BTreeSet::new(),
            correctness_sites: BTreeSet::new(),
            perf_sites: BTreeSet::new(),
            velocity_hotspots: Vec::new(),
            io_hits: BTreeMap::new(),
        };
        for item in &parsed.items {
            visitor.visit_item(item);
        }
        assert_eq!(visitor.io_hits.len(), 1, "must catch std::fs::File and ignore DOC string + cfg(test)");
        assert!(visitor.io_hits.contains_key("std::fs"));
        assert_eq!(visitor.unsafe_blocks, 1);
        assert!(visitor.unsafe_sites.contains("src/lib.rs::read_cfg"));
        assert_eq!(visitor.panic_sites, 0, "cfg(test) unwrap must not be counted");
        assert!(visitor.panic_locations.is_empty());
    }

    #[test]
    fn ratchet_format_is_deterministic_sorted_and_line_number_free() {
        let report = AnalyzeReport {
            workspace_crates: 1,
            isolated_fns: 0,
            dep_count: 2,
            proc_macro_deps: 1,
            unsafe_blocks: 1,
            panic_sites: 1,
            velocity_hotspots: vec![
                VelocityHotspot {
                    crate_name: "demo".into(),
                    file: "src/view/sre.rs".into(),
                    start_line: 42,
                    end_line: 99,
                    fn_name: "emit_sre_popover".into(),
                    blast_radius: "pub-interface".into(),
                    reason: "generic".into(),
                    rdeps: 2,
                    body_lines: 20,
                    score: 60,
                    verify_cmd: String::new(),
                    suggestion: String::new(),
                },
                VelocityHotspot {
                    crate_name: "demo".into(),
                    file: "src/lib.rs".into(),
                    start_line: 1,
                    end_line: 1,
                    fn_name: "<pub-fanout:40-items>".into(),
                    blast_radius: "pub-fanout".into(),
                    reason: "fat".into(),
                    rdeps: 4,
                    body_lines: 40,
                    score: 160,
                    verify_cmd: String::new(),
                    suggestion: String::new(),
                },
            ],
            sans_io_hotspots: vec![SansIoHotspot {
                crate_name: "demo".into(),
                file: "src/dcp.rs".into(),
                start_line: 17,
                end_line: 17,
                pattern: "std::env".into(),
                count: 3,
                suggestion: String::new(),
            }],
            build_config_gaps: vec![BuildConfigGap {
                build_system: "cargo".into(),
                check: "fast_linker".into(),
                file: ".cargo/config.toml".into(),
                suggestion: String::new(),
            }],
            dep_names: BTreeSet::from(["syn".to_string(), "anyhow".to_string()]),
            proc_macro_names: BTreeSet::from(["serde_derive".to_string()]),
            unsafe_sites: BTreeSet::from(["src/ffi.rs::call_c".to_string()]),
            todo_locations: BTreeSet::new(),
            panic_locations: BTreeSet::from(["src/parse.rs::parse_hdr".to_string()]),
            monolith_files: BTreeSet::new(),
            correctness_sites: BTreeSet::new(),
            perf_sites: BTreeSet::new(),
        };

        let keys = report.ratchet_keys();
        let txt = format_ratchet_txt(&keys);
        assert!(txt.ends_with('\n'));

        let entries: Vec<&str> = txt
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let mut sorted = entries.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(entries, sorted, "entries must be strictly sorted and deduplicated");

        for line in &entries {
            assert!(
                !line.contains(',')
                    && !line.contains('[')
                    && !line.contains(']')
                    && !line.contains('{')
                    && !line.contains('}')
                    && !line.contains('<')
                    && !line.contains('>'),
                "line must have zero commas or brackets: {line}"
            );
            assert!(
                !line.contains(":42") && !line.contains(":17") && !line.contains("40-items"),
                "line must have zero line numbers or mutable counts: {line}"
            );
        }

        assert!(entries.contains(&"velocity src/view/sre.rs::emit_sre_popover"));
        assert!(entries.contains(&"pub_fanout demo"));
        assert!(entries.contains(&"sans_io src/dcp.rs::std::env"));
        assert!(entries.contains(&"build_config cargo::fast_linker"));
        assert!(entries.contains(&"dep anyhow"));
        assert!(entries.contains(&"proc_macro serde_derive"));
        assert!(entries.contains(&"unsafe src/ffi.rs::call_c"));
        assert!(entries.contains(&"panic src/parse.rs::parse_hdr"));

        assert_eq!(format_ratchet_txt(&parse_ratchet_txt(&txt)), txt);
    }

    #[test]
    fn ratchet_catches_counter_swap_regression() {
        let allowed = BTreeSet::from([
            "sans_io src/b.rs::std::fs".to_string(),
            "velocity src/a.rs::foo".to_string(),
        ]);
        let same = evaluate_ratchet(&allowed, &allowed);
        assert!(same.ok && !same.tightened);
        assert_eq!(same.baseline_count, 2);
        assert_eq!(same.current_count, 2);

        // Fix 1 old hotspot AND sneak in 1 new hotspot: total count stays 2,
        // but the set-based ratchet MUST reject the new hotspot.
        let swapped = BTreeSet::from([
            "sans_io src/b.rs::std::fs".to_string(),
            "velocity src/c.rs::bar".to_string(),
        ]);
        let reg = evaluate_ratchet(&allowed, &swapped);
        assert!(!reg.ok, "counter-swap must fail ratchet");
        assert!(!reg.tightened);
        assert_eq!(reg.baseline_count, 2);
        assert_eq!(reg.current_count, 2);
        assert_eq!(reg.regressions, vec!["velocity src/c.rs::bar"]);
        assert_eq!(reg.fixed, vec!["velocity src/a.rs::foo"]);

        // Pure improvement tightens.
        let better = BTreeSet::from(["sans_io src/b.rs::std::fs".to_string()]);
        let imp = evaluate_ratchet(&allowed, &better);
        assert!(imp.ok && imp.tightened);
        assert_eq!(imp.fixed, vec!["velocity src/a.rs::foo"]);
    }

    #[test]
    fn ratchet_tightens_only_fixed_line_and_check_is_read_only() {
        let tmp = std::env::temp_dir().join(format!(
            "carnage_ratchet_tighten_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();
        fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            tmp.join("src/lib.rs"),
            "pub fn hot_a<T: Copy>(x: T) -> T {\n    let a = x;\n    let b = a;\n    let c = b;\n    c\n}\n\n\
             pub fn hot_b<T: Copy>(x: T) -> T {\n    let a = x;\n    let b = a;\n    let c = b;\n    c\n}\n",
        )
        .unwrap();

        let init_res = run_ratchet(&tmp, true, false).unwrap();
        assert!(init_res.ok && !init_res.tightened);
        let ratchet_path = tmp.join(".carnage/ratchet.txt");
        let before_txt = fs::read_to_string(&ratchet_path).unwrap();
        assert!(before_txt.contains("velocity src/lib.rs::hot_a\n"));
        assert!(before_txt.contains("velocity src/lib.rs::hot_b\n"));

        // Fix hot_a by making it concrete; keep hot_b generic.
        fs::write(
            tmp.join("src/lib.rs"),
            "pub fn hot_a(x: usize) -> usize {\n    let a = x;\n    let b = a;\n    let c = b;\n    c\n}\n\n\
             pub fn hot_b<T: Copy>(x: T) -> T {\n    let a = x;\n    let b = a;\n    let c = b;\n    c\n}\n",
        )
        .unwrap();

        // --check mode must report fixed/tightened without modifying the file.
        let check_res = run_ratchet(&tmp, false, true).unwrap();
        assert!(check_res.ok && check_res.tightened);
        assert_eq!(check_res.fixed, vec!["velocity src/lib.rs::hot_a"]);
        assert_eq!(
            fs::read_to_string(&ratchet_path).unwrap(),
            before_txt,
            "--check must not modify .carnage/ratchet.txt"
        );

        // Default mode tightens by deleting only the fixed line.
        let tighten_res = run_ratchet(&tmp, false, false).unwrap();
        assert!(tighten_res.ok && tighten_res.tightened);
        let after_txt = fs::read_to_string(&ratchet_path).unwrap();
        let expected_txt = before_txt.replace("velocity src/lib.rs::hot_a\n", "");
        assert_eq!(after_txt, expected_txt);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ratchet_txt_three_way_git_merge_has_zero_conflicts() {
        let tmp = std::env::temp_dir().join(format!(
            "carnage_ratchet_merge_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join(".carnage")).unwrap();

        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
                .args(args)
                .current_dir(&tmp)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        let base_keys = BTreeSet::from([
            "build_config cargo::fast_linker".to_string(),
            "dep anyhow".to_string(),
            "panic src/parse.rs::hdr".to_string(),
            "sans_io src/a.rs::std::fs".to_string(),
            "unsafe src/ffi.rs::raw".to_string(),
            "velocity src/z.rs::heavy".to_string(),
        ]);
        let ratchet_path = tmp.join(".carnage/ratchet.txt");
        fs::write(&ratchet_path, format_ratchet_txt(&base_keys)).unwrap();

        git(&["init", "-b", "main"]);
        git(&["add", ".carnage/ratchet.txt"]);
        git(&["commit", "-m", "base"]);

        // Branch A fixes sans_io src/a.rs::std::fs
        git(&["checkout", "-b", "fix-a"]);
        let mut branch_a = base_keys.clone();
        branch_a.remove("sans_io src/a.rs::std::fs");
        fs::write(&ratchet_path, format_ratchet_txt(&branch_a)).unwrap();
        git(&["commit", "-am", "fix sans_io"]);

        // Branch B fixes velocity src/z.rs::heavy
        git(&["checkout", "main"]);
        git(&["checkout", "-b", "fix-b"]);
        let mut branch_b = base_keys.clone();
        branch_b.remove("velocity src/z.rs::heavy");
        fs::write(&ratchet_path, format_ratchet_txt(&branch_b)).unwrap();
        git(&["commit", "-am", "fix velocity"]);

        // 3-way merge of fix-a into fix-b must succeed with zero conflicts.
        git(&["merge", "--no-edit", "fix-a"]);
        let merged = fs::read_to_string(&ratchet_path).unwrap();
        assert!(!merged.contains("<<<<<<<"), "merge must have zero conflict markers");

        let merged_keys = parse_ratchet_txt(&merged);
        let mut expected = base_keys;
        expected.remove("sans_io src/a.rs::std::fs");
        expected.remove("velocity src/z.rs::heavy");
        assert_eq!(merged_keys, expected);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn audit_build_config_flags_cargo_and_bazel_linking_gaps() {
        let tmp = std::env::temp_dir().join(format!(
            "carnage_build_cfg_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(tmp.join("MODULE.bazel"), "module(name = \"demo\")\n").unwrap();
        let gaps = audit_build_config(&tmp);
        assert!(gaps.iter().any(|g| g.build_system == "cargo" && g.check == "dynamic_linking"));
        assert!(gaps.iter().any(|g| g.build_system == "bazel" && g.check == "fast_linker"));
        assert!(gaps.iter().any(|g| g.build_system == "bazel" && g.check == "carnage_header"));

        fs::create_dir_all(tmp.join(".cargo")).unwrap();
        fs::write(
            tmp.join(".cargo/config.toml"),
            "rustflags = [\"-C\", \"link-arg=-fuse-ld=lld\", \"-C\", \"prefer-dynamic\"]\ncodegen-backend = \"cranelift\"\n",
        )
        .unwrap();
        fs::write(
            tmp.join(".bazelrc"),
            "build --linkopt=-fuse-ld=lld --@rules_rust//rust/settings:pipelined_compilation=true --extra_toolchains=@carnage//crates/carnage:carnage_header\n",
        )
        .unwrap();
        let clean = audit_build_config(&tmp);
        let _ = fs::remove_dir_all(&tmp);
        assert!(clean.is_empty(), "expected 0 gaps, got: {clean:?}");
    }

    #[test]
    fn pub_fanout_product_threshold() {
        for (items, deps, expected) in [
            (100, 0, false),
            (33, 3, false),
            (50, 2, true),
            (10, 11, true),
        ] {
            assert_eq!(
                check_pub_fanout_hotspot("demo", "src/lib.rs", items, deps).is_some(),
                expected
            );
        }
    }

    #[test]
    fn todo_and_loop_macros_in_production_only() {
        let tmp = std::env::temp_dir().join(format!("carnage_macros_{}", std::process::id()));
        fs::create_dir_all(tmp.join("src")).unwrap();
        fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname='demo'\nversion='0.1.0'\n",
        )
        .unwrap();
        let source = r#"
            fn pending() { todo!(); }
            fn stub() { unimplemented!() }
            fn crash() { panic!() }
            fn outside() { let _ = format!("x"); }
            fn each() { for i in 0..2 { let _ = format!("{i}"); } }
            fn repeat() { while true { format!("x"); } }
            fn forever() { loop { std::format!("x"); } }
            #[cfg(test)] mod fixtures { fn test() { loop { format!("x"); todo!(); } } }
        "#;
        fs::write(tmp.join("src/lib.rs"), source).unwrap();
        fs::write(tmp.join("src/tests.rs"), source).unwrap();
        let keys = run_analyze(&tmp).unwrap().ratchet_keys();
        fs::remove_dir_all(tmp).unwrap();
        let actual: Vec<_> = keys
            .iter()
            .map(String::as_str)
            .filter(|k| k.starts_with("todo ") || k.starts_with("panic ") || k.starts_with("perf "))
            .collect();
        assert_eq!(
            actual,
            [
                "panic src/lib.rs::crash",
                "perf src/lib.rs::each::alloc_in_loop",
                "perf src/lib.rs::forever::alloc_in_loop",
                "perf src/lib.rs::repeat::alloc_in_loop",
                "todo src/lib.rs::pending",
                "todo src/lib.rs::stub",
            ]
        );
    }

    #[test]
    fn pub_fanout_hotspot_flags_fat_shared_crate_and_clears_after_split() {
        let fat = check_pub_fanout_hotspot(
            "starlift-common",
            "crates/starlift-common/src/lib.rs",
            40,
            12,
        );
        let h = fat.expect("fat shared crate must be flagged");
        assert_eq!(h.blast_radius, "pub-fanout");
        assert_eq!(h.score, 480);

        assert!(
            check_pub_fanout_hotspot("starlift-time", "crates/starlift-time/src/lib.rs", 8, 12)
                .is_none()
        );
        assert!(
            check_pub_fanout_hotspot("leaf-crate", "crates/leaf/src/lib.rs", 50, 1).is_none()
        );
    }

    #[test]
    fn dep_count_parses_target_deps_and_cargo_lock_fallback() {
        let tmp = std::env::temp_dir().join(format!(
            "carnage_dep_count_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();
        // Using synthetic non-existent crate names forces offline `cargo metadata` to fail
        // so we test the static Cargo.toml (`[dependencies]` + `[target.'cfg(...)'.dependencies]`)
        // and Cargo.lock fallback deterministically on any machine.
        fs::write(
            tmp.join("Cargo.toml"),
            r#"[package]
name = "demo_deps"
version = "0.1.0"
edition = "2021"

[dependencies]
fake_bytemuck_dep = "99.0.0"
fake_serde_dep = { version = "99.0.0", features = ["derive"] }

[target.'cfg(target_os = "macos")'.dependencies]
fake_metal_dep = "99.0.0"
fake_objc_dep = "99.0.0"
"#,
        )
        .unwrap();
        fs::write(tmp.join("src/lib.rs"), "pub fn ok() -> usize { 1 }\n").unwrap();

        let report_toml = run_analyze(&tmp).unwrap();
        assert_eq!(report_toml.dep_count, 4);
        assert!(report_toml.dep_names.contains("fake_bytemuck_dep"));
        assert!(report_toml.dep_names.contains("fake_serde_dep"));
        assert!(report_toml.dep_names.contains("fake_metal_dep"));
        assert!(report_toml.dep_names.contains("fake_objc_dep"));

        // With Cargo.lock, fallback counts non-member [[package]] entries.
        fs::write(
            tmp.join("Cargo.lock"),
            r#"version = 3

[[package]]
name = "demo_deps"
version = "0.1.0"

[[package]]
name = "fake_bytemuck_dep"
version = "99.0.0"

[[package]]
name = "fake_serde_dep"
version = "99.0.0"

[[package]]
name = "fake_metal_dep"
version = "99.0.0"
"#,
        )
        .unwrap();
        let report_lock = run_analyze(&tmp).unwrap();
        assert_eq!(report_lock.dep_count, 3);
        assert!(report_lock.dep_names.contains("fake_bytemuck_dep"));
        assert!(report_lock.dep_names.contains("fake_serde_dep"));
        assert!(report_lock.dep_names.contains("fake_metal_dep"));
        assert!(!report_lock.dep_names.contains("demo_deps"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ratchet_update_writes_only_ratchet_txt_and_reports_category_breakdown() {
        let tmp = std::env::temp_dir().join(format!(
            "carnage_ratchet_update_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();
        fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname = \"mini_upd\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(tmp.join("src/lib.rs"), "pub fn ok() -> usize { 1 }\n").unwrap();
        fs::write(tmp.join("CARNAGE.md"), "custom carnage doc\n").unwrap();
        fs::write(tmp.join("clippy.toml"), "# custom clippy\n").unwrap();

        let res = run_ratchet(&tmp, true, false).unwrap();
        assert!(res.ok);
        assert!(tmp.join(".carnage/ratchet.txt").exists());
        assert_eq!(
            fs::read_to_string(tmp.join("CARNAGE.md")).unwrap(),
            "custom carnage doc\n",
            "ratchet update must not overwrite CARNAGE.md"
        );
        assert_eq!(
            fs::read_to_string(tmp.join("clippy.toml")).unwrap(),
            "# custom clippy\n",
            "ratchet update must not overwrite clippy.toml"
        );
        assert_eq!(res.category_counts.get("build_config"), Some(&3));
        assert_eq!(
            format_category_breakdown(&res.category_counts),
            "3 build_config"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ratchet_new_rules_detect_monolith_dbg_and_large_inline_always() {
        let tmp = std::env::temp_dir().join(format!(
            "carnage_new_rules_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();
        fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname = \"rules_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();

        // Build a 26-statement #[inline(always)] fn + a small #[inline(always)] fn + dbg! in prod and test.
        let mut big_body = String::new();
        for idx in 0..26 {
            big_body.push_str(&format!("    let v{idx} = {idx}usize;\n"));
        }
        big_body.push_str("    v25\n");

        let mut big_file = format!(
            r#"pub mod sub;

#[inline(always)]
pub fn huge_inlined() -> usize {{
{big_body}}}

#[inline(always)]
pub fn tiny_inlined(x: usize) -> usize {{
    x + 1
}}

#[inline]
pub fn huge_regular_inline() -> usize {{
{big_body}}}

pub fn prod_dbg_stmt(x: usize) -> usize {{
    dbg!(x);
    x
}}

pub fn prod_dbg_expr(x: usize) -> usize {{
    let y = dbg!(x);
    y
}}

#[cfg(test)]
mod tests {{
    #[test]
    fn test_dbg_ignored() {{
        dbg!(123);
    }}
}}
"#
        );
        // Pad lib.rs past 1500 lines to trigger `monolith`.
        for _ in 0..1505 {
            big_file.push_str("// pad\n");
        }
        fs::write(tmp.join("src/lib.rs"), &big_file).unwrap();
        fs::write(tmp.join("src/sub.rs"), "pub fn small() -> usize { 1 }\n").unwrap();

        let report = run_analyze(&tmp).unwrap();
        let keys = report.ratchet_keys();

        assert!(keys.contains("monolith src/lib.rs"));
        assert!(!keys.contains("monolith src/sub.rs"));

        assert!(keys.contains("correctness src/lib.rs::prod_dbg_stmt::dbg"));
        assert!(keys.contains("correctness src/lib.rs::prod_dbg_expr::dbg"));
        assert!(!keys.iter().any(|k| k.contains("test_dbg_ignored")));

        assert!(keys.contains("perf src/lib.rs::huge_inlined::large_inline_always"));
        assert!(!keys.contains("perf src/lib.rs::tiny_inlined::large_inline_always"));
        assert!(!keys.contains("perf src/lib.rs::huge_regular_inline::large_inline_always"));

        let counts = count_ratchet_categories(&keys);
        assert_eq!(counts.get("monolith"), Some(&1));
        assert_eq!(counts.get("correctness"), Some(&2));
        assert_eq!(counts.get("perf"), Some(&1));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn glob_import_only_flags_other_workspace_crates() {
        let ws_deps = BTreeSet::from(["other_ws_crate".to_string()]);
        let safe_src = r#"
            use std::arch::aarch64::*;
            use MyEnum::*;
            pub use types::*;
            use external_crate::*;
            use crate::local::*;
            use super::parent::*;
            use self::inner::*;
        "#;
        let parsed_safe = syn::parse_file(safe_src).unwrap();
        let mut safe_visitor = AstAuditVisitor {
            crate_name: "demo",
            rel_file: "src/lib.rs",
            rdeps: 1,
            skip_sans_io: false,
            workspace_dep_lib_names: &ws_deps,
            in_loop: false,
            current_fn: None,
            isolated_fns: 0,
            unsafe_blocks: 0,
            panic_sites: 0,
            unsafe_sites: BTreeSet::new(),
            todo_locations: BTreeSet::new(),
            panic_locations: BTreeSet::new(),
            correctness_sites: BTreeSet::new(),
            perf_sites: BTreeSet::new(),
            velocity_hotspots: Vec::new(),
            io_hits: BTreeMap::new(),
        };
        for item in &parsed_safe.items {
            safe_visitor.visit_item(item);
        }
        let safe_globs: Vec<_> = safe_visitor
            .velocity_hotspots
            .iter()
            .filter(|h| h.fn_name == "<glob-import>")
            .collect();
        assert_eq!(
            safe_globs.len(),
            0,
            "std/local/pub-local/external globs must not emit <glob-import>: {safe_globs:?}"
        );

        let ws_src = r#"
            use other_ws_crate::*;
        "#;
        let parsed_ws = syn::parse_file(ws_src).unwrap();
        let mut ws_visitor = AstAuditVisitor {
            crate_name: "demo",
            rel_file: "src/lib.rs",
            rdeps: 1,
            skip_sans_io: false,
            workspace_dep_lib_names: &ws_deps,
            in_loop: false,
            current_fn: None,
            isolated_fns: 0,
            unsafe_blocks: 0,
            panic_sites: 0,
            unsafe_sites: BTreeSet::new(),
            todo_locations: BTreeSet::new(),
            panic_locations: BTreeSet::new(),
            correctness_sites: BTreeSet::new(),
            perf_sites: BTreeSet::new(),
            velocity_hotspots: Vec::new(),
            io_hits: BTreeMap::new(),
        };
        for item in &parsed_ws.items {
            ws_visitor.visit_item(item);
        }
        let ws_globs: Vec<_> = ws_visitor
            .velocity_hotspots
            .iter()
            .filter(|h| h.fn_name == "<glob-import>")
            .collect();
        assert_eq!(
            ws_globs.len(),
            1,
            "workspace crate glob import must emit 1 <glob-import> hotspot"
        );
    }

    #[test]
    fn is_test_source_path_and_analyze_skip_test_only_files() {
        assert!(is_test_source_path("tests/integration.rs"));
        assert!(is_test_source_path("crates/a/tests/integration.rs"));
        assert!(is_test_source_path("benches/bench_main.rs"));
        assert!(is_test_source_path("crates/a/benches/bench_main.rs"));
        assert!(is_test_source_path("src/gpu/pipe/tests.rs"));
        assert!(is_test_source_path("tests.rs"));
        assert!(is_test_source_path("src/foo_tests.rs"));
        assert!(is_test_source_path("src/foo_test.rs"));
        assert!(is_test_source_path("src/test_helpers.rs"));

        assert!(!is_test_source_path("src/lib.rs"));
        assert!(!is_test_source_path("src/testing.rs"));
        assert!(!is_test_source_path("src/attest.rs"));

        let tmp = std::env::temp_dir().join(format!(
            "carnage_test_source_path_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src/foo")).unwrap();
        fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname = \"test_skip_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            tmp.join("src/lib.rs"),
            "pub mod foo;\npub fn ok() -> usize { 1 }\n",
        )
        .unwrap();
        fs::write(
            tmp.join("src/foo/mod.rs"),
            "#[cfg(test)]\nmod tests;\npub fn bar() -> usize { 2 }\n",
        )
        .unwrap();

        let mut test_file = String::from(
            "use std::fs;\npub fn noisy_test_helper() { let _ = fs::read(\"x\").unwrap(); dbg!(1); }\n",
        );
        for _ in 0..1510 {
            test_file.push_str("// pad\n");
        }
        fs::write(tmp.join("src/foo/tests.rs"), &test_file).unwrap();

        let report = run_analyze(&tmp).unwrap();
        assert!(
            report.sans_io_hotspots.is_empty(),
            "src/foo/tests.rs must emit 0 sans_io hotspots: {:?}",
            report.sans_io_hotspots
        );
        assert!(
            report.monolith_files.is_empty(),
            "src/foo/tests.rs must emit 0 monolith hotspots: {:?}",
            report.monolith_files
        );
        assert!(
            report.panic_locations.is_empty(),
            "src/foo/tests.rs must emit 0 panic hotspots: {:?}",
            report.panic_locations
        );
        assert!(
            report.correctness_sites.is_empty(),
            "src/foo/tests.rs must emit 0 correctness::dbg hotspots: {:?}",
            report.correctness_sites
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
