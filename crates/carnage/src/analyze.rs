//! Static workspace analyzer (`carnage analyze -w <ws> [--json]`) and structural
//! ratchet (`carnage ratchet -w <ws>`) using AST inspection + `cargo metadata`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use quote::ToTokens;
use serde::Serialize;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{
    Attribute, Block, Expr, ExprMethodCall, ExprPath, ImplItem, Item, ItemFn, ItemImpl, ItemMod,
    ItemUse, Signature, UseTree, Visibility,
};

use crate::gate::check_sig_and_body_eligibility;
use crate::rules_tiered::{
    HotFinding, TieredOptions, audit_tiered_file, parse_crate_meta, parse_workspace_tiers,
};
use crate::tcb::{self, UnsafeInventory};
use crate::workspace::WorkspaceState;
use crate::{promises, proven};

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
    pub tcb_crates: Vec<String>,
    pub isolated_fns: usize,
    pub dep_count: usize,
    pub proc_macro_deps: usize,
    pub unsafe_blocks: usize,
    pub panic_sites: usize,
    pub velocity_hotspots: Vec<VelocityHotspot>,
    pub sans_io_hotspots: Vec<SansIoHotspot>,
    pub build_config_gaps: Vec<BuildConfigGap>,
    pub hot_findings: Vec<HotFinding>,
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
    #[serde(skip)]
    pub tiered_safe_keys: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tcb_unsafe_inventory: BTreeMap<String, UnsafeInventory>,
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
        for h in &self.hot_findings {
            keys.insert(h.ratchet_key());
        }
        for k in &self.tiered_safe_keys {
            keys.insert(k.clone());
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
                suggestion:
                    "Enable `lld` or `mold` in `.cargo/config.toml` for sub-second dev linking"
                        .to_string(),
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

    let mq = workspace.join(".mq.toml");
    if mq.exists() {
        let mut ratchet = false;
        let mut gate = false;
        let raw = fs::read_to_string(mq).unwrap_or_default();
        for (key, value) in crate::toml_fields::fields(&raw, "gates") {
            if matches!(key.as_str(), "name" | "needs" | "paths") {
                continue;
            }
            for cmd in crate::toml_fields::strings(&value) {
                if cmd.contains(['#', '|', ';', '\n']) {
                    continue;
                }
                let segments: Vec<&str> = cmd.split("&&").collect();
                if segments
                    .iter()
                    .any(|seg| seg.trim().is_empty() || seg.contains('&'))
                {
                    continue;
                }
                for seg in segments {
                    let words: Vec<_> = seg
                        .split_whitespace()
                        .skip_while(|w| {
                            w.split_once('=').is_some_and(|(k, _)| {
                                !k.is_empty()
                                    && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                            })
                        })
                        .collect();
                    if words.iter().any(|arg| matches!(*arg, "--help" | "-h")) {
                        continue;
                    }
                    let args = match words.as_slice() {
                        [bin, rest @ ..]
                            if *bin == "carnage" || bin.ends_with("/carnage") =>
                        {
                            rest
                        }
                        ["cargo", "run", opts @ ..] => {
                            let Some(i) = opts.windows(2).position(|w| w == ["--bin", "carnage"])
                            else {
                                continue;
                            };
                            &opts[i + 2..]
                        }
                        _ => continue,
                    };
                    match args.strip_prefix(&["--"]).unwrap_or(args) {
                        ["check" | "test", ..] => gate = true,
                        ["ratchet", flags @ ..] if flags.contains(&"--check") => ratchet = true,
                        _ => {}
                    }
                }
            }
        }
        for (ok, check, cmd) in [
            (ratchet, "carnage_ratchet", "ratchet -w . --check"),
            (gate, "carnage_gate", "check -w ."),
        ] {
            if !ok {
                gaps.push(BuildConfigGap {
                    build_system: "mq".into(),
                    check: check.into(),
                    file: ".mq.toml".into(),
                    suggestion: format!("Add `carnage {cmd}` to the merge queue"),
                });
            }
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
                suggestion:
                    "Enable `lld` or `mold` in `.bazelrc` for faster fastbuild/test linking"
                        .to_string(),
            });
        }
        if !active_rc.contains("pipelined_compilation") {
            gaps.push(BuildConfigGap {
                build_system: "bazel".to_string(),
                check: "pipelined_compilation".to_string(),
                file: ".bazelrc".to_string(),
                suggestion:
                    "Enable `--@rules_rust//rust/settings:pipelined_compilation=true` in `.bazelrc`"
                        .to_string(),
            });
        }
        if !active_rc.contains("carnage_header") {
            gaps.push(BuildConfigGap {
                build_system: "bazel".to_string(),
                check: "carnage_header".to_string(),
                file: ".bazelrc".to_string(),
                suggestion:
                    "Wire `@carnage//crates/carnage:carnage_header` for Bazel Turbine early cutoff"
                        .to_string(),
            });
        }
    }

    gaps
}

pub(crate) fn is_test_attr(attrs: &[Attribute]) -> bool {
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
        || norm.contains("_tests/")
        || norm.starts_with("benches/")
        || norm.contains("/benches/")
        || file_name == "tests.rs"
        || file_name.ends_with("_tests.rs")
        || file_name.ends_with("_test.rs")
        || (norm.starts_with("examples/") && !norm.starts_with("examples/src/"))
        || norm.contains("/examples/")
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
    cold: bool,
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
        let cold = std::mem::take(&mut self.cold);
        self.visit_block(block);
        self.cold = cold;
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
        let error = matches!(node, Expr::Call(call)
            if matches!(&*call.func, Expr::Path(path)
                if path.path.segments.last().is_some_and(|seg| seg.ident == "Err")));
        if error || matches!(node, Expr::Return(_)) {
            let outer = std::mem::replace(&mut self.cold, true);
            syn::visit::visit_expr(self, node);
            self.cold = outer;
            return;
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
        if matches!(m.as_str(), "map_err" | "with_context" | "ok_or_else") {
            self.visit_expr(&node.receiver);
            let outer = std::mem::replace(&mut self.cold, true);
            for arg in &node.args {
                self.visit_expr(arg);
            }
            self.cold = outer;
        } else {
            syn::visit::visit_expr_method_call(self, node);
        }
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        if let Some(ident) = node.path.segments.last().map(|s| s.ident.to_string()) {
            if ident.as_str() == "dbg" {
                self.record_dbg();
            } else if matches!(ident.as_str(), "todo" | "unimplemented") {
                self.todo_locations.insert(self.location_key());
            } else if ident == "format" && !self.cold && self.in_loop && self.current_fn.is_some() {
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
                    suggestion:
                        "Move included assets inside the crate directory or load via workspace data"
                            .to_string(),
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

type DependencyResult = Result<DependencyAudit, String>;

struct DependencyAudit {
    transitive_deps: BTreeMap<String, BTreeSet<String>>,
    #[cfg(test)]
    duplicates: BTreeSet<String>,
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

// Follow Cargo IDs through cycles and duplicate versions before projecting to package names.
fn dependency_closures(
    metadata: &serde_json::Value,
    members: &BTreeSet<&str>,
) -> Option<BTreeMap<String, BTreeSet<String>>> {
    let mut names = BTreeMap::new();
    for package in metadata["packages"].as_array()? {
        names.insert(package["id"].as_str()?, package["name"].as_str()?);
    }
    let mut edges = BTreeMap::new();
    for node in metadata["resolve"]["nodes"].as_array()? {
        let children = node["dependencies"]
            .as_array()?
            .iter()
            .map(serde_json::Value::as_str)
            .collect::<Option<Vec<_>>>()?;
        edges.insert(node["id"].as_str()?, children);
    }
    let mut closures = BTreeMap::new();
    for &root in members {
        let mut seen = BTreeSet::from([root]);
        let mut pending = vec![root];
        let mut deps = BTreeSet::new();
        while let Some(id) = pending.pop() {
            for &child in edges.get(id)? {
                if seen.insert(child) {
                    deps.insert(names.get(child)?.to_string());
                    pending.push(child);
                }
            }
        }
        closures.insert(names.get(root)?.to_string(), deps);
    }
    Some(closures)
}

fn parse_cargo_metadata(stdout: &[u8], has_tcb: bool) -> Option<DependencyAudit> {
    let val = serde_json::from_slice::<serde_json::Value>(stdout).ok()?;
    let member_ids: BTreeSet<&str> = val
        .get("workspace_members")?
        .as_array()?
        .iter()
        .map(serde_json::Value::as_str)
        .collect::<Option<_>>()?;

    #[cfg(test)]
    let mut versions = BTreeMap::new();
    #[cfg(test)]
    let mut duplicates = BTreeSet::new();
    let mut dep_count = 0usize;
    let mut proc_macro_deps = 0usize;
    let mut dep_names = BTreeSet::new();
    let mut proc_macro_names = BTreeSet::new();
    for pkg in val.get("packages")?.as_array()? {
        let id = pkg.get("id")?.as_str()?;
        if member_ids.contains(id) {
            continue;
        }
        dep_count += 1;
        let name = pkg.get("name")?.as_str()?;
        #[cfg(test)]
        if let Some(version) = pkg.get("version").and_then(|v| v.as_str())
            && versions
                .insert(name, version)
                .is_some_and(|prev| prev != version)
        {
            duplicates.insert(name.to_owned());
        }
        dep_names.insert(name.to_owned());
        let mut is_proc_macro = false;
        for target in pkg.get("targets")?.as_array()? {
            is_proc_macro |= target
                .get("kind")?
                .as_array()?
                .iter()
                .any(|k| k == "proc-macro");
        }
        if is_proc_macro {
            proc_macro_deps += 1;
            proc_macro_names.insert(name.to_owned());
        }
    }
    Some(DependencyAudit {
        transitive_deps: if has_tcb {
            dependency_closures(&val, &member_ids)?
        } else {
            BTreeMap::new()
        },
        #[cfg(test)]
        duplicates,
        dep_count,
        proc_macro_deps,
        dep_names,
        proc_macro_names,
    })
}

fn run_cargo_metadata(workspace: &Path, extra_args: &[&str], has_tcb: bool) -> DependencyResult {
    let out = Command::new("cargo")
        .env("RUSTC_WRAPPER", "")
        .args(["metadata", "--format-version", "1"])
        .args(extra_args)
        .current_dir(workspace)
        .output()
        .map_err(|e| e.to_string())?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(format!("{}: {}", out.status, stderr.trim()));
    }
    parse_cargo_metadata(&out.stdout, has_tcb)
        .ok_or_else(|| format!("invalid dependency graph: {}", stderr.trim()))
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
        if in_dep_section && let Some((k, _)) = trimmed.split_once('=') {
            let name = k.trim().trim_matches('"').trim_matches('\'');
            if !name.is_empty() {
                out.insert(name.to_string());
            }
        }
    }
}

fn parse_cargo_lock_dep_names(
    raw: &str,
    member_names: &BTreeSet<String>,
) -> (usize, BTreeSet<String>, BTreeSet<String>) {
    let mut versions = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    let mut current = None;
    let mut count = 0usize;
    let mut names = BTreeSet::new();
    let mut in_pkg = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed == "[[package]]" {
            current = None;
            in_pkg = true;
            continue;
        }
        if trimmed.starts_with('[') {
            in_pkg = false;
            continue;
        }
        if let Some(version) = trimmed.strip_prefix("version = ")
            && let Some(name) = current.take()
            && versions
                .insert(name, version)
                .is_some_and(|prev| prev != version)
        {
            duplicates.insert(String::from(name));
        }
        if in_pkg && let Some(rest) = trimmed.strip_prefix("name = ") {
            let name = rest.trim().trim_matches('"');
            if !name.is_empty() && !member_names.contains(name) {
                count += 1;
                current = Some(name);
                names.insert(name.to_string());
            }
            in_pkg = false;
        }
    }
    (count, names, duplicates)
}

fn parse_dependencies_fallback(workspace: &Path, state: &WorkspaceState) -> DependencyAudit {
    let member_names: BTreeSet<String> = state.crates.keys().cloned().collect();
    let lock_path = workspace.join("Cargo.lock");
    if let Ok(lock_raw) = fs::read_to_string(&lock_path) {
        let (dep_count, dep_names, _duplicates) =
            parse_cargo_lock_dep_names(&lock_raw, &member_names);
        if dep_count > 0 {
            return DependencyAudit {
                #[cfg(test)]
                duplicates: _duplicates,
                dep_count,
                proc_macro_deps: 0,
                dep_names,
                proc_macro_names: BTreeSet::new(),
                transitive_deps: BTreeMap::new(),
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
        #[cfg(test)]
        duplicates: BTreeSet::new(),
        dep_count,
        proc_macro_deps: 0,
        dep_names,
        proc_macro_names: BTreeSet::new(),
        transitive_deps: BTreeMap::new(),
    }
}

// Explicit dependency lists cover every target. Both attempts preserve the lock and closure requirements.
fn offline_metadata(
    has_lock: bool,
    has_tcb: bool,
    all_targets_first: bool,
    run: &mut dyn FnMut(&[&str], bool) -> DependencyResult,
) -> DependencyResult {
    let mut flags = vec!["--offline"];
    if has_lock {
        flags.insert(0, "--locked");
    }
    let Some(host) = host_target_triple() else {
        return run(&flags, has_tcb);
    };
    let unfiltered = flags.len();
    flags.extend(["--filter-platform", &host]);
    let all = (&flags[..unfiltered], "all platforms");
    let local = (flags.as_slice(), host.as_str());
    let ((first, a), (second, b)) = if all_targets_first {
        (all, local)
    } else {
        (local, all)
    };
    run(first, has_tcb)
        .or_else(|err| run(second, has_tcb).map_err(|retry| format!("{a}: {err}\n{b}: {retry}")))
}

fn query_dependencies(
    workspace: &Path,
    state: &WorkspaceState,
    has_tcb: bool,
    all_targets_first: bool,
) -> DependencyResult {
    let has_lock = workspace.join("Cargo.lock").exists();
    match offline_metadata(has_lock, has_tcb, all_targets_first, &mut |args, strict| {
        run_cargo_metadata(workspace, args, strict)
    }) {
        Ok(audit) => Ok(audit),
        Err(err) if has_tcb => Err(format!(
            "cargo metadata failed for workspace containing a TCB crate: {err}"
        )),
        Err(_) => Ok(parse_dependencies_fallback(workspace, state)),
    }
}

fn audit_formal_workspace(workspace: &Path) -> std::io::Result<BTreeSet<String>> {
    use std::io::ErrorKind;

    let formal = workspace.join("formal");
    match fs::metadata(&formal) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_dir() => return Ok(BTreeSet::new()),
        Ok(_) => return audit_formal_dir(workspace, "formal"),
    }
    let mut findings = BTreeSet::new();
    for &root in &proven::FORMAL_TLA_DIRS[1..] {
        let dir = workspace.join(root);
        match fs::metadata(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_dir() => continue,
            Ok(_) => {}
        }
        findings.extend(audit_formal_dir(workspace, root)?);
    }
    Ok(findings)
}

fn audit_formal_dir(workspace: &Path, root: &str) -> std::io::Result<BTreeSet<String>> {
    use std::io::{Error, ErrorKind};
    fn optional_text(path: &Path) -> std::io::Result<Option<String>> {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
            Ok(_) => fs::read_to_string(path).map(Some),
        }
    }

    let formal = workspace.join(root);
    let canonical = root == "formal";
    let tla_dir = if canonical {
        formal.join("tla")
    } else {
        formal.to_owned()
    };
    let mut tla = BTreeSet::new();
    let mut cfg = BTreeSet::new();
    let mut lean = Vec::new();
    let mut pending = vec![formal.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if canonical {
                    pending.push(path);
                }
                continue;
            }
            if !kind.is_file() {
                return Err(Error::other(
                    "expected a regular file or directory under formal",
                ));
            }
            match path.extension().and_then(|ext| ext.to_str()) {
                Some("lean") if canonical => {
                    let rel = path
                        .strip_prefix(workspace)
                        .ok()
                        .and_then(Path::to_str)
                        .ok_or_else(|| Error::other("invalid Lean path"))?;
                    lean.push((rel.to_owned(), fs::read_to_string(&path)?));
                }
                Some(ext @ ("tla" | "cfg")) if dir == tla_dir => {
                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .ok_or_else(|| Error::other("invalid TLA file name"))?;
                    let stems = if ext == "tla" { &mut tla } else { &mut cfg };
                    stems.insert(stem.to_owned());
                }
                _ => {}
            }
        }
    }
    let verify = optional_text(&formal.join("verify.sh"))?;
    let mq = optional_text(&workspace.join(".mq.toml"))?;
    Ok(proven::audit_formal_artifacts_in(
        root,
        &tla,
        &cfg,
        verify.as_deref(),
        &lean,
        mq.as_deref(),
    ))
}

pub fn run_analyze(workspace: &Path) -> Result<AnalyzeReport, String> {
    let state = WorkspaceState::discover_structure(workspace)?;
    let ws_canon = fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let manifest = fs::read_to_string(workspace.join("Cargo.toml"))
        .map_err(|e| format!("read workspace manifest: {e}"))?;
    let ws_tiers = parse_workspace_tiers(&manifest);
    let mut workspace_keys = BTreeSet::new();
    if ws_tiers.promises {
        let specs = promises::parse_workspace_promises(&manifest);
        let names = state.crates.keys().cloned().collect::<Vec<_>>();
        workspace_keys = promises::audit_workspace_promises(&specs, &names);
    }
    let check_proofs = ws_tiers.verify || ws_tiers.proven;
    if check_proofs {
        workspace_keys.extend(
            audit_formal_workspace(workspace).map_err(|e| format!("read formal artifacts: {e}"))?,
        );
    }
    struct CrateCtx<'a> {
        manifest_dir: &'a Path,
        is_core: bool,
        audit_deps: bool,
        name: &'a str,
        rdeps: usize,
        meta: crate::rules_tiered::CrateMeta,
        dep_lib_names: BTreeSet<String>,
        root_rel: String,
        binary: bool,
        root: &'a Path,
    }

    let mut crate_ctxs: Vec<CrateCtx<'_>> = Vec::with_capacity(state.crates.len());
    // Flatten all files across crates and sort largest-first (LPT) so huge crates never stall one core.
    let mut work_items: Vec<(usize, u64, &Path, bool)> = Vec::new();
    for (crate_name, info) in &state.crates {
        let cidx = crate_ctxs.len();
        let meta = fs::read_to_string(info.manifest_dir.join("Cargo.toml"))
            .map(|s| parse_crate_meta(&s))
            .map_err(|e| format!("read {crate_name} manifest: {e}"))?;
        let dep_lib_names: BTreeSet<String> = state
            .crates
            .values()
            .filter(|c| c.name != *crate_name)
            .map(|c| c.lib_name.clone())
            .collect();
        let root = info.src_root.as_path();
        if info.rs_files.binary_search(&info.src_root).is_err() {
            return Err(format!("missing crate root: {}", root.display()));
        }
        let root_rel = root
            .strip_prefix(&ws_canon)
            .or_else(|_| root.strip_prefix(workspace))
            .unwrap_or(root)
            .display()
            .to_string();
        if ws_tiers.safe || meta.tcb {
            if info.manifest_dir.join("build.rs").is_file() {
                workspace_keys.insert(format!("build_script {crate_name}"));
            }
            if info.rdeps.len() >= 2
                && info
                    .rs_files
                    .iter()
                    .filter(|file| {
                        !is_test_source_path(
                            &file
                                .strip_prefix(&info.manifest_dir)
                                .unwrap_or(file)
                                .to_string_lossy(),
                        )
                    })
                    .nth(40)
                    .is_some()
            {
                workspace_keys.insert(format!("monolith_crate {crate_name}"));
            }
        }
        workspace_keys.extend(meta.config_conflicts(crate_name));
        let integration = info
            .integration_test_files
            .iter()
            .filter(|path| check_proofs && info.rs_files.binary_search(path).is_err());
        for (file_path, integration_test) in info
            .rs_files
            .iter()
            .map(|path| (path, false))
            .chain(integration.map(|path| (path, true)))
        {
            let bytes = fs::metadata(file_path).map(|m| m.len()).unwrap_or(0);
            work_items.push((cidx, bytes, file_path.as_path(), integration_test));
        }
        let is_core = meta.tcb || (!info.is_bin_only && meta.is_tcb_crate(ws_tiers.safe));
        crate_ctxs.push(CrateCtx {
            is_core,
            manifest_dir: &info.manifest_dir,
            audit_deps: meta.allowed_deps.is_some()
                || is_core
                || (ws_tiers.safe
                    && !info.is_bin_only
                    && !meta.allow_ffi.is_all()
                    && !meta.allow_io.is_all()),
            name: crate_name.as_str(),
            rdeps: info.rdeps.len(),
            meta,
            dep_lib_names,
            root_rel,
            binary: info.is_bin_only,
            root,
        });
    }
    work_items.sort_by_key(|a| std::cmp::Reverse(a.1));

    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
        .min(work_items.len().max(1));
    let has_proven_test = AtomicBool::new(false);
    let next_idx = AtomicUsize::new(0);

    // Overlap `query_dependencies` (`cargo metadata`) with the work-stealing AST workers.
    // Crate contexts preserve the workspace BTreeMap's name order.
    let tcb_crates: Vec<_> = crate_ctxs
        .iter()
        .filter(|ctx| ctx.is_core)
        .map(|ctx| ctx.name.to_owned())
        .collect();
    let has_tcb = crate_ctxs.iter().any(|ctx| ctx.audit_deps);
    let all_targets_first = crate_ctxs.iter().any(|ctx| ctx.meta.allowed_deps.is_some());
    let (dep_audit, per_worker) = std::thread::scope(|s| {
        let dep_handle =
            s.spawn(|| query_dependencies(workspace, &state, has_tcb, all_targets_first));
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let work_ref = &work_items;
            let ctxs_ref = &crate_ctxs;
            let next_ref = &next_idx;
            let ws_canon_ref = &ws_canon;
            let has_proven_test = &has_proven_test;
            let ws_tiers_ref = &ws_tiers;
            handles.push(s.spawn(move || {
                let mut isolated_fns = 0usize;
                let mut unsafe_blocks = 0usize;
                let mut panic_sites = 0usize;
                let mut unsafe_sites = BTreeSet::new();
                let mut todo_locations = BTreeSet::new();
                let mut panic_locations = BTreeSet::new();
                let mut monolith_files = BTreeSet::new();
                let mut correctness_sites = BTreeSet::new();
                let mut perf_sites = BTreeSet::new();
                let mut hot_findings = Vec::new();
                let mut tiered_safe_keys = BTreeSet::new();
                let mut inventories = BTreeMap::new();
                let mut velocity_hotspots = Vec::new();
                let mut sans_io_hotspots = Vec::new();
                let mut crate_pub_counts = vec![0usize; ctxs_ref.len()];

                loop {
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    let Some(&(cidx, _, file_path, integration_test)) = work_ref.get(idx) else {
                        break;
                    };
                    let ctx = &ctxs_ref[cidx];
                    let src = fs::read_to_string(file_path)
                        .map_err(|e| format!("read {}: {e}", file_path.display()))?;
                    let rel = file_path
                        .strip_prefix(ws_canon_ref)
                        .or_else(|_| file_path.strip_prefix(workspace))
                        .unwrap_or(file_path)
                        .display()
                        .to_string();

                    let parsed = syn::parse_file(&src)
                        .map_err(|e| format!("parse {}: {e}", file_path.display()))?;

                    if check_proofs {
                        let scan = proven::scan_proven_rust_file(&rel, &parsed);
                        if scan.has_property_or_model_test {
                            has_proven_test.store(true, Ordering::Relaxed);
                        }
                        tiered_safe_keys.extend(scan.ignored_proof_keys);
                    }
                    let crate_rel = file_path
                        .strip_prefix(ctx.manifest_dir)
                        .map_err(|e| format!("crate path {}: {e}", file_path.display()))?
                        .to_string_lossy();
                    let is_test_src = integration_test || is_test_source_path(&crate_rel);
                    if check_proofs && is_test_src {
                        continue;
                    }
                    let is_bin = ctx.binary
                        || crate_rel.contains("/bin/")
                        || crate_rel.ends_with("/main.rs");
                    let safe_tier = ws_tiers_ref.safe;
                    let is_hot = ctx.meta.file_is_hot(&rel);
                    if safe_tier
                        || ws_tiers_ref.live
                        || ws_tiers_ref.verify
                        || ctx.meta.tcb
                        || is_hot
                    {
                        let (hot, safe) = audit_tiered_file(
                            ctx.name,
                            &rel,
                            &parsed,
                            TieredOptions {
                                safe: safe_tier,
                                live: ws_tiers_ref.live,
                                verify: ws_tiers_ref.verify,
                                tcb: ctx.meta.requires_forbid_unsafe(safe_tier),
                                allow_io: ctx.meta.file_allows_io(&crate_rel),
                                test: is_test_src,
                                root: file_path == ctx.root,
                                hot: is_hot,
                                bytes: src.len(),
                                binary: is_bin,
                            },
                        );
                        hot_findings.extend(hot);
                        tiered_safe_keys.extend(safe);
                    }
                    if is_test_src {
                        continue;
                    }
                    if ws_tiers_ref.live || ws_tiers_ref.promises {
                        tiered_safe_keys.extend(promises::audit_metric_labels_file(&rel, &parsed));
                    }
                    if (!is_bin || ctx.meta.tcb)
                        && ctx.meta.file_requires_tcb(safe_tier, &crate_rel)
                    {
                        let (inventory, keys) = tcb::audit_tcb_file(&rel, &parsed);
                        inventories.insert(rel.clone(), inventory);
                        tiered_safe_keys.extend(keys);
                    }
                    if src.lines().count() > MONOLITH_LINE_LIMIT {
                        monolith_files.insert(rel.clone());
                    }
                    let skip_sans_io = is_bin || (safe_tier && ctx.meta.file_allows_io(&crate_rel));
                    crate_pub_counts[cidx] += count_pub_items(&parsed.items);

                    let mut visitor = AstAuditVisitor {
                        crate_name: ctx.name,
                        rel_file: &rel,
                        rdeps: ctx.rdeps,
                        skip_sans_io,
                        workspace_dep_lib_names: &ctx.dep_lib_names,
                        in_loop: false,
                        cold: false,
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
                            crate_name: ctx.name.to_string(),
                            file: rel.clone(),
                            start_line,
                            end_line,
                            pattern: pat.to_string(),
                            count,
                            suggestion: suggestion.to_string(),
                        });
                    }
                }
                Ok::<_, String>((
                    isolated_fns,
                    unsafe_blocks,
                    panic_sites,
                    unsafe_sites,
                    todo_locations,
                    panic_locations,
                    monolith_files,
                    correctness_sites,
                    perf_sites,
                    hot_findings,
                    tiered_safe_keys,
                    inventories,
                    velocity_hotspots,
                    sans_io_hotspots,
                    crate_pub_counts,
                ))
            }));
        }
        // Join every worker before propagating errors so scope cannot rethrow a second panic.
        let dep = dep_handle.join().map_err(|_| "dependency worker panicked");
        let mut chunks = Vec::with_capacity(workers);
        for handle in handles {
            chunks.push(
                handle
                    .join()
                    .map_err(|_| "analysis worker panicked".to_owned())
                    .flatten(),
            );
        }
        Ok::<_, String>((dep??, chunks.into_iter().collect::<Result<Vec<_>, _>>()?))
    })?;

    let mut isolated_fns = 0usize;
    let mut unsafe_blocks = 0usize;
    let mut panic_sites = 0usize;
    let mut unsafe_sites = BTreeSet::new();
    let mut todo_locations = BTreeSet::new();
    let mut panic_locations = BTreeSet::new();
    let mut monolith_files = BTreeSet::new();
    let mut correctness_sites = BTreeSet::new();
    let mut perf_sites = BTreeSet::new();
    let mut hot_findings = Vec::new();
    let mut tiered_safe_keys = workspace_keys;
    let mut tcb_unsafe_inventory = BTreeMap::new();
    if check_proofs && !has_proven_test.load(Ordering::Relaxed) {
        // Preserve the legacy single-crate safety audit key.
        let scope = match crate_ctxs.as_slice() {
            [ctx] if ctx.audit_deps => ctx.name,
            _ => "workspace",
        };
        tiered_safe_keys.insert(format!("proven {scope}::missing_property_or_model_test"));
        for ctx in crate_ctxs.iter().filter(|ctx| ctx.meta.tcb) {
            tiered_safe_keys.insert(format!(
                "proven {}::missing_property_or_model_test",
                ctx.name
            ));
        }
    }
    for ctx in crate_ctxs.iter().filter(|ctx| ctx.audit_deps) {
        let deps = dep_audit
            .transitive_deps
            .get(ctx.name)
            .ok_or_else(|| format!("cargo metadata missing TCB crate {}", ctx.name))?;
        tiered_safe_keys.extend(tcb::audit_tcb_deps_with_native(
            ctx.name,
            deps,
            ctx.meta.allowed_deps.as_deref(),
            &ctx.meta.allow_native,
        ));
    }
    let mut velocity_hotspots = Vec::new();
    let mut sans_io_hotspots = Vec::new();
    let mut total_pub_counts = vec![0usize; crate_ctxs.len()];
    for (
        iso,
        uns,
        pan,
        u_sites,
        todo_locs,
        p_locs,
        m_files,
        c_sites,
        pf_sites,
        h_finds,
        t_safe,
        inventories,
        vel,
        sio,
        pub_counts,
    ) in per_worker
    {
        isolated_fns += iso;
        unsafe_blocks += uns;
        panic_sites += pan;
        unsafe_sites.extend(u_sites);
        todo_locations.extend(todo_locs);
        panic_locations.extend(p_locs);
        monolith_files.extend(m_files);
        correctness_sites.extend(c_sites);
        perf_sites.extend(pf_sites);
        hot_findings.extend(h_finds);
        tiered_safe_keys.extend(t_safe);
        tcb_unsafe_inventory.extend(inventories);
        velocity_hotspots.extend(vel);
        sans_io_hotspots.extend(sio);
        for (dst, src) in total_pub_counts.iter_mut().zip(pub_counts) {
            *dst += src;
        }
    }
    for (ctx, pub_items) in crate_ctxs.iter().zip(total_pub_counts) {
        if let Some(fanout) =
            check_pub_fanout_hotspot(ctx.name, &ctx.root_rel, pub_items, ctx.rdeps)
        {
            velocity_hotspots.push(fanout);
        }
    }
    hot_findings.sort_by(|a, b| {
        a.file
            .cmp(&b.file)
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.rule.cmp(&b.rule))
    });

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
        hot_findings,
        dep_names: dep_audit.dep_names,
        proc_macro_names: dep_audit.proc_macro_names,
        unsafe_sites,
        todo_locations,
        panic_locations,
        monolith_files,
        correctness_sites,
        perf_sites,
        tiered_safe_keys,
        tcb_crates,
        tcb_unsafe_inventory,
    })
}

pub use crate::ratchet::*;

pub fn run_ratchet(
    workspace: &Path,
    update: bool,
    check_only: bool,
) -> Result<RatchetResult, String> {
    run_ratchet_with_unlock(workspace, update, check_only, false)
}

pub fn ratchet_read_only(check_only: bool) -> bool {
    check_only
        || std::env::var_os("CI").is_some()
        || std::env::var_os("CARNAGE_RATCHET_READONLY").is_some()
}

pub fn run_ratchet_with_unlock(
    workspace: &Path,
    update: bool,
    check_only: bool,
    unlock: bool,
) -> Result<RatchetResult, String> {
    let read_only = ratchet_read_only(check_only);
    if update && read_only {
        return Err("cannot update ratchet in read-only mode".into());
    }
    let path = workspace.join(".carnage/ratchet.txt");
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => Some(raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("read ratchet: {e}")),
    };
    if read_only && raw.is_none() {
        let legacy_path = workspace.join(".carnage/ratchet.json");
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
    let current = run_analyze(workspace)?.ratchet_keys();
    let mut locks = raw.as_deref().map(parse_ratchet_locks).unwrap_or_default();
    let result = if update || raw.is_none() {
        let mut result = evaluate_ratchet_with_locks(&current, &locks, &current);
        if !result.ok {
            if !unlock {
                return Err(format!(
                    "{} (use --unlock to update)",
                    result.regressions.join(", ")
                ));
            }
            locks.retain(|cat| !result.category_counts.contains_key(cat));
            result = evaluate_ratchet_with_locks(&current, &locks, &current);
        }
        result
    } else {
        let allowed = parse_ratchet_txt(raw.as_deref().unwrap_or_default());
        evaluate_ratchet_with_locks(&allowed, &locks, &current)
    };
    if !read_only && (update || raw.is_none() || result.tightened) {
        fs::create_dir_all(workspace.join(".carnage"))
            .map_err(|e| format!("create .carnage: {e}"))?;
        fs::write(&path, format_ratchet_txt_with_locks(&current, &locks))
            .map_err(|e| format!("write ratchet: {e}"))?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mq_requires_two_distinct_active_commands() {
        let ws = std::env::temp_dir().join(format!("carnage_mq_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        assert!(audit_build_config(&ws).is_empty());
        for suffix in ["--help", "-h", "|| true", "|| :", "||true", "# disabled"] {
            let raw = format!(
                "[gates]\nverify = ['carnage check {suffix}', 'carnage ratchet --check {suffix}']"
            );
            fs::write(ws.join(".mq.toml"), raw).unwrap();
            assert_eq!(audit_build_config(&ws).len(), 2, "{suffix}");
        }
        for (raw, expected) in [
            (
                r#"[notes]
example = """
[gates]
verify = ['carnage check', 'carnage ratchet --check']
""""#,
                vec!["carnage_ratchet", "carnage_gate"],
            ),
            (
                "[queue]\na='carnage check'\n[notes]\nb='carnage ratchet --check'",
                vec!["carnage_ratchet", "carnage_gate"],
            ),
            (
                "[gates]\na='carnage ratchet --check' # carnage check",
                vec!["carnage_gate"],
            ),
            (
                "[gates]\na=['carnage ratchet --check-only','carnage tester','echo carnage check']",
                vec!["carnage_ratchet", "carnage_gate"],
            ),
            ("[gates]\na='carnage -- test'", vec!["carnage_ratchet"]),
            (
                "[gates]\na=['carnage test','carnage ratchet --check']",
                vec![],
            ),
            (
                r#"[gates]
verify = ["cargo run --bin carnage -- check -w .", "cargo run --bin carnage -- ratchet -w . --check"]"#,
                vec![],
            ),
            (
                r#"[[gates]]
name = "carnage"
run = "PATH=\"$HOME/.cargo/bin:$PATH\" carnage check -w . && PATH=\"$HOME/.cargo/bin:$PATH\" carnage ratchet -w . --check""#,
                vec![],
            ),
            (
                r#"[[gates]]
name = "carnage"
run = "carnage check -w . && carnage ratchet -w . --check""#,
                vec![],
            ),
            (
                r#"[[gates]]
name = "carnage"
run = "carnage check -w . & carnage ratchet -w . --check""#,
                vec!["carnage_ratchet", "carnage_gate"],
            ),
            (
                r#"[[gates]]
name = "carnage check"
run = "echo ok""#,
                vec!["carnage_ratchet", "carnage_gate"],
            ),
        ] {
            fs::write(ws.join(".mq.toml"), raw).unwrap();
            let gaps = audit_build_config(&ws);
            assert_eq!(
                gaps.iter().map(|g| g.check.as_str()).collect::<Vec<_>>(),
                expected,
                "{raw}"
            );
        }
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn tcb_closure_follows_ids_and_rejects_incomplete_graphs() {
        let mut graph = serde_json::json!({
            "workspace_members": ["a", "b"],
            "packages": [
                {"id":"a","name":"core"}, {"id":"b","name":"helper"},
                {"id":"v1","name":"lib","targets":[]}, {"id":"v2","name":"lib","targets":[]},
                {"id":"native","name":"lib-sys","targets":[]}
            ],
            "resolve":{"nodes":[
                {"id":"a","dependencies":["b","v2"]}, {"id":"b","dependencies":["v1"]},
                {"id":"v1","dependencies":["b"]}, {"id":"v2","dependencies":["native"]},
                {"id":"native","dependencies":[]}
            ]}
        });
        let audit = parse_cargo_metadata(graph.to_string().as_bytes(), true).expect("resolved");
        assert_eq!(
            audit.transitive_deps["core"],
            BTreeSet::from(["helper".into(), "lib".into(), "lib-sys".into()])
        );
        assert_eq!(
            audit.transitive_deps["helper"],
            BTreeSet::from(["lib".into()])
        );
        graph["resolve"]["nodes"][4] = serde_json::Value::Null;
        assert!(parse_cargo_metadata(graph.to_string().as_bytes(), true).is_none());
    }

    #[test]
    fn duplicate_dependencies_require_distinct_versions() {
        for version in ["1", "2"] {
            let meta = serde_json::json!({"workspace_members":["root"],"packages":[
                {"id":"root","name":"x","version":"3"},
                {"id":"one","name":"x","version":"1","targets":[]},
                {"id":"two","name":"x","version":version,"targets":[]}
            ]});
            let audit = parse_cargo_metadata(meta.to_string().as_bytes(), false).unwrap();
            let lock = format!(
                "[[package]]\nname = \"x\"\nversion = \"1\"\n[[package]]\nname = \"x\"\nversion = \"{version}\""
            );
            assert_eq!(audit.duplicates.contains("x"), version == "2");
            assert_eq!(
                parse_cargo_lock_dep_names(&lock, &BTreeSet::new()).2,
                audit.duplicates
            );
        }
    }

    #[test]
    fn explicit_deps_try_all_targets_before_host_with_same_lock() {
        let host = host_target_triple().expect("rustc host");
        let mut calls = Vec::new();
        let result = offline_metadata(true, true, true, &mut |args, strict| {
            assert!(strict);
            calls.push(args.join(" "));
            Err("unavailable".into())
        });
        assert!(result.is_err());
        assert_eq!(
            calls,
            [
                "--locked --offline".to_string(),
                format!("--locked --offline --filter-platform {host}")
            ]
        );
    }

    #[test]
    fn tcb_prefers_host_metadata_without_relaxing_lock_or_closure() {
        let host = host_target_triple().expect("rustc host");
        for locked in [false, true] {
            let mut expected = vec!["--offline"];
            if locked {
                expected.insert(0, "--locked");
            }
            let mut calls = 0;
            let audit = offline_metadata(locked, true, false, &mut |args, strict| {
                calls += 1;
                assert!(strict);
                if calls == 1 {
                    assert_eq!(
                        args,
                        [expected.as_slice(), &["--filter-platform", &host]].concat()
                    );
                    return Err("filtered".into());
                }
                assert_eq!(args, expected);
                parse_cargo_metadata(
                    br#"{"workspace_members":[],"packages":[],"resolve":{"nodes":[]}}"#,
                    strict,
                )
                .ok_or_else(|| "invalid".into())
            });
            assert!(audit.is_ok());
            assert_eq!(calls, 2);
            let mut failures = 0;
            let err = offline_metadata(locked, true, false, &mut |_, strict| {
                assert!(strict);
                failures += 1;
                Err(format!("failure {failures}"))
            })
            .err()
            .expect("metadata must fail");
            assert!(err.contains("failure 1") && err.contains("failure 2"));
            assert_eq!(failures, 2);
        }
    }

    #[test]
    fn explicit_binary_tcb_includes_shared_test_target() {
        let ws = std::env::temp_dir().join(format!("carnage_binary_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        let manifest = "[workspace]\n[workspace.metadata.carnage]\ntiers=['safe','proven']\n[package]\nname='app'\nversion='0.1.0'\n[package.metadata.carnage]\ntcb=true";
        fs::write(ws.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(ws.join("Cargo.toml"), manifest.trim_end_matches("tcb=true")).unwrap();
        let implicit = run_analyze(&ws).unwrap();
        assert!(implicit.tcb_crates.is_empty());
        assert!(implicit.tcb_unsafe_inventory.is_empty());
        for target in ["", "\n[[test]]\nname='shared'\npath='src/main.rs'"] {
            fs::write(ws.join("Cargo.toml"), format!("{manifest}{target}")).unwrap();
            let report = run_analyze(&ws).unwrap();
            assert_eq!(report.tcb_crates, ["app"]);
            assert!(
                report.tcb_unsafe_inventory.contains_key("src/main.rs"),
                "{target}"
            );
        }
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn legacy_io_respects_safe_grants_only() {
        let ws = std::env::temp_dir().join(format!("carnage_legacy_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/lib.rs"), "use std::fs::File;").unwrap();
        for (tiers, count) in [("[]", 1), ("['safe']", 0)] {
            fs::write(ws.join("Cargo.toml"), format!("[workspace]\n[workspace.metadata.carnage]\ntiers={tiers}\n[package]\nname='app'\nversion='0.1.0'\n[package.metadata.carnage]\nallow_io=true")).unwrap();
            assert_eq!(run_analyze(&ws).unwrap().sans_io_hotspots.len(), count);
        }
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn safe_grants_only_exempt_the_named_module() {
        let ws = std::env::temp_dir().join(format!("carnage_grants_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        let manifest = r#"[workspace]
[workspace.metadata.carnage]
tiers = ["safe"]
[package]
name = "scoped"
version = "0.1.0"
[package.metadata.carnage]
allow_io = ["engine"]
allow_ffi = ["engine"]
"#;
        fs::write(ws.join("Cargo.toml"), manifest).unwrap();
        fs::write(ws.join("src/lib.rs"), "mod engine; mod core;").unwrap();
        for name in ["engine", "core"] {
            fs::write(
                ws.join(format!("src/{name}.rs")),
                "fn f() { println!(); unsafe {} }",
            )
            .unwrap();
        }
        let report = run_analyze(&ws).unwrap();
        assert!(report.tcb_crates.is_empty());
        assert_eq!(
            report.tiered_safe_keys,
            BTreeSet::from([
                "sans_io_strict src/core.rs::f::println!".into(),
                "tcb src/core.rs::unsafe_blocks#1".into(),
            ])
        );
        fs::write(
            ws.join("Cargo.toml"),
            manifest
                .replace("allow_ffi = [\"engine\"]", "")
                .replace("allow_io = [\"engine\"]", "allow_io = true"),
        )
        .unwrap();
        let io_only = run_analyze(&ws).unwrap();
        assert!(io_only.tcb_crates.is_empty());
        assert!(
            io_only
                .tiered_safe_keys
                .contains("tcb src/lib.rs::missing_forbid_unsafe")
        );
        fs::write(ws.join("Cargo.toml"), format!("{manifest}tcb = true")).unwrap();
        let report = run_analyze(&ws).unwrap();
        assert_eq!(report.tcb_crates, ["scoped"]);
        assert!(
            report
                .tiered_safe_keys
                .contains("tcb scoped::conflicting_grants")
        );
        assert!(
            report
                .tiered_safe_keys
                .contains("tcb src/lib.rs::missing_forbid_unsafe")
        );
        fs::write(
            ws.join("Cargo.toml"),
            format!("{manifest}[dependencies]\nmissing = {{ path = 'absent' }}"),
        )
        .unwrap();
        assert!(run_analyze(&ws).is_err());
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn safe_audits_workspace_members_under_examples() {
        let ws = std::env::temp_dir().join(format!("carnage_examples_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        let member = ws.join("examples/subcrate");
        fs::create_dir_all(member.join("src")).unwrap();
        fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers=['examples/subcrate']\n[workspace.metadata.carnage]\ntiers=['safe']").unwrap();
        fs::write(
            member.join("Cargo.toml"),
            "[package]\nname='subcrate'\nversion='0.1.0'",
        )
        .unwrap();
        fs::write(member.join("src/lib.rs"), "fn f() { println!(); }").unwrap();
        let report = run_analyze(&ws).unwrap();
        assert_eq!(report.tcb_crates, ["subcrate"]);
        assert_eq!(
            report.tiered_safe_keys,
            BTreeSet::from([
                "tcb examples/subcrate/src/lib.rs::missing_forbid_unsafe".into(),
                "sans_io_strict examples/subcrate/src/lib.rs::f::println!".into(),
            ])
        );
        assert!(is_test_source_path("examples/bench.rs"));
        fs::remove_dir_all(ws).unwrap();
    }

    fn pack_workspace(pack: &str) -> std::path::PathBuf {
        let ws = std::env::temp_dir().join(format!("carnage_pack_{pack}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("Cargo.toml"), format!("[workspace]\n[workspace.metadata.carnage]\npacks=['{pack}']\n[package]\nname='app'\nversion='0.1.0'\n[package.metadata.carnage]\nallow_io=['transport']")).unwrap();
        ws
    }

    #[test]
    fn live_pack_checks_production_without_requiring_promises() {
        let ws = pack_workspace("live");
        fs::write(
            ws.join("src/lib.rs"),
            r#"
            fn emit() {
                mpsc::channel();
                Vec::with_capacity(req.count);
                metrics::counter!("hits", "user_id" => id);
                while busy { std::thread::sleep(d); }
                let g = m.lock();
                format!("{g}");
            }
        "#,
        )
        .unwrap();
        assert_eq!(
            run_analyze(&ws).unwrap().tiered_safe_keys,
            BTreeSet::from([
                "unbounded_channel src/lib.rs::emit".into(),
                "live src/lib.rs::emit::untrusted_capacity".into(),
                "live src/lib.rs::emit::prod_sleep_in_loop".into(),
                "live src/lib.rs::emit::work_under_lock".into(),
                "promise src/lib.rs::emit::high_cardinality_label::user_id".into(),
            ])
        );
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn verify_pack_respects_io_scope() {
        let ws = pack_workspace("verify");
        fs::write(ws.join("src/lib.rs"), "mod engine; mod transport;").unwrap();
        for module in ["engine", "transport"] {
            fs::write(
                ws.join(format!("src/{module}.rs")),
                "fn f() { HashMap::new(); Instant::now(); rand::thread_rng(); }",
            )
            .unwrap();
        }
        assert_eq!(
            run_analyze(&ws).unwrap().tiered_safe_keys,
            BTreeSet::from([
                "verify src/engine.rs::f::nondet_clock".into(),
                "verify src/engine.rs::f::nondet_rng".into(),
                "proven workspace::missing_property_or_model_test".into(),
            ])
        );
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn staticlib_core_accepts_a_sibling_model_test() {
        let ws = pack_workspace("safe");
        fs::write(ws.join("Cargo.toml"), "[workspace]\nmembers=['ffi','nemesis']\n[workspace.metadata.carnage]\npacks=['safe','verify']").unwrap();
        for name in ["ffi", "nemesis"] {
            let dir = ws.join(name);
            fs::create_dir_all(dir.join("src")).unwrap();
            let extra = if name == "ffi" {
                "[lib]\ncrate-type=['staticlib']\n[package.metadata.carnage]\ncore=true"
            } else {
                ""
            };
            fs::write(
                dir.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='0.1.0'\n{extra}"),
            )
            .unwrap();
            fs::write(dir.join("src/lib.rs"), "").unwrap();
        }
        fs::write(ws.join("ffi/src/lib.rs"), "fn f() { unsafe {} }").unwrap();
        let report = run_analyze(&ws).unwrap();
        assert_eq!(report.tcb_crates, ["ffi", "nemesis"]);
        assert_eq!(
            report.tiered_safe_keys,
            BTreeSet::from([
                "tcb ffi/src/lib.rs::unsafe_blocks#1".into(),
                "tcb ffi/src/lib.rs::missing_forbid_unsafe".into(),
                "tcb nemesis/src/lib.rs::missing_forbid_unsafe".into(),
                "proven workspace::missing_property_or_model_test".into(),
                "proven ffi::missing_property_or_model_test".into(),
            ])
        );
        fs::create_dir_all(ws.join("nemesis/tests")).unwrap();
        fs::write(
            ws.join("nemesis/tests/model.rs"),
            "#[test] fn p() { shuttle::check_random(|| {}, 10); }",
        )
        .unwrap();
        assert_eq!(
            run_analyze(&ws).unwrap().tiered_safe_keys,
            BTreeSet::from([
                "tcb ffi/src/lib.rs::unsafe_blocks#1".into(),
                "tcb ffi/src/lib.rs::missing_forbid_unsafe".into(),
                "tcb nemesis/src/lib.rs::missing_forbid_unsafe".into()
            ])
        );
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn formal_root_takes_precedence_over_optional_spec_directories() {
        let ws = pack_workspace("formal");
        assert!(audit_formal_workspace(&ws).unwrap().is_empty());
        for root in ["tla", "spec"] {
            let dir = ws.join(root);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("Model.tla"), "").unwrap();
            fs::write(dir.join("verify.sh"), format!("tlc {root}/Model.tla")).unwrap();
        }
        fs::write(ws.join("spec/Model.cfg"), "").unwrap();
        assert_eq!(
            audit_formal_workspace(&ws).unwrap(),
            BTreeSet::from(["proven tla/Model.tla::missing_cfg".into()])
        );
        fs::create_dir_all(ws.join("formal")).unwrap();
        assert!(audit_formal_workspace(&ws).unwrap().is_empty());
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn proven_checks_integration_witnesses_and_formal_artifacts() {
        let ws = std::env::temp_dir().join(format!("carnage_proven_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        for dir in ["src", "tests", "formal/tla", "formal/lean/nested"] {
            fs::create_dir_all(ws.join(dir)).unwrap();
        }
        fs::write(ws.join("Cargo.toml"), "[workspace]\n[workspace.metadata.carnage]\ntiers=['safe','proven']\n[package]\nname='model'\nversion='0.1.0'\n[package.metadata.carnage]\nallow_ffi=['engine']").unwrap();
        fs::write(ws.join("src/lib.rs"), "").unwrap();
        let witness = ws.join("tests/model.rs");
        let verify = ws.join("formal/verify.sh");
        let lean = ws.join("formal/lean/nested/Proof.lean");
        let mq = ws.join(".mq.toml");
        fs::write(&witness, "#[kani::proof] #[ignore] fn skipped() {}").unwrap();
        fs::write(ws.join("formal/tla/Model.tla"), "").unwrap();
        fs::write(&verify, "tlc formal/tla/Ghost.tla").unwrap();
        fs::write(&lean, "theorem t : True := by sorry").unwrap();
        fs::write(&mq, "[gates]").unwrap();
        assert_eq!(
            run_analyze(&ws).unwrap().tiered_safe_keys,
            BTreeSet::from([
                "proven model::missing_property_or_model_test".into(),
                "proven tests/model.rs::skipped::ignored_proof".into(),
                "proven formal/verify.sh::missing_tla_spec::Ghost".into(),
                "proven formal/verify.sh::unrun_tla_spec::Model".into(),
                "proven formal/tla/Model.tla::missing_cfg".into(),
                "proven formal/lean/nested/Proof.lean::lean_sorry".into(),
                "proven .mq.toml::missing_formal_gate".into(),
            ])
        );
        fs::write(
            &witness,
            "#[quickcheck] fn prop(x: u8) -> bool { println!(); x.reverse_bits().reverse_bits() == x }",
        )
        .unwrap();
        fs::write(ws.join("formal/tla/Model.cfg"), "").unwrap();
        fs::write(&verify, "tlc formal/tla/Model.tla").unwrap();
        fs::write(&lean, "theorem t : True := by trivial").unwrap();
        fs::write(&mq, "[gates]\nformal = \"bash formal/verify.sh\"").unwrap();
        assert!(run_analyze(&ws).unwrap().tiered_safe_keys.is_empty());
        fs::write(&lean, [0xff]).unwrap();
        assert!(run_analyze(&ws).unwrap_err().contains("formal artifacts"));
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn workspace_rules_need_safe_and_production_files() {
        let ws = std::env::temp_dir().join(format!("carnage_safe_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        let manifest = "[workspace]\nmembers = ['corelib','a','b']\n";
        for name in ["corelib", "a", "b"] {
            let dir = ws.join(name);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(dir.join("src/lib.rs"), "#![forbid(unsafe_code)]").unwrap();
            let dep = if name == "corelib" {
                ""
            } else {
                "[dependencies]\ncorelib = {path='../corelib'}"
            };
            fs::write(
                dir.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='0.1.0'\n{dep}"),
            )
            .unwrap();
        }
        let dir = ws.join("corelib");
        fs::write(dir.join("build.rs"), "fn main() {}").unwrap();
        for n in 1..40 {
            fs::write(dir.join(format!("src/mod{n}.rs")), "").unwrap();
        }
        fs::write(dir.join("src/x_tests.rs"), "").unwrap();
        fs::write(ws.join("Cargo.toml"), manifest).unwrap();
        assert!(run_analyze(&ws).unwrap().tiered_safe_keys.is_empty());
        fs::write(
            ws.join("Cargo.toml"),
            format!("{manifest}[workspace.metadata.carnage]\ntiers = [\"safe\"]\n"),
        )
        .unwrap();
        assert_eq!(
            run_analyze(&ws).unwrap().tiered_safe_keys,
            BTreeSet::from(["build_script corelib".into()])
        );
        fs::remove_file(dir.join("build.rs")).unwrap();
        fs::write(dir.join("src/extra.rs"), "").unwrap();
        assert_eq!(
            run_analyze(&ws).unwrap().tiered_safe_keys,
            BTreeSet::from(["monolith_crate corelib".into()])
        );
        fs::write(
            ws.join("b/Cargo.toml"),
            "[package]\nname='b'\nversion='0.1.0'",
        )
        .unwrap();
        // The dependency edit invalidates the previous locked metadata graph.
        fs::remove_file(ws.join("Cargo.lock")).unwrap();
        assert!(run_analyze(&ws).unwrap().tiered_safe_keys.is_empty());
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn promises_tier_audits_manifest_and_production_metrics() {
        let ws = std::env::temp_dir().join(format!("carnage_promises_{}", std::process::id()));
        let root = ws.join("Cargo.toml");
        let manifest = "[workspace]\nmembers=['zed','alpha','other']\n";
        for name in ["zed", "alpha", "other"] {
            let dir = ws.join(name);
            fs::create_dir_all(dir.join("src")).unwrap();
            let trusted = name != "other";
            fs::write(dir.join("Cargo.toml"), format!("[package]\nname='{name}'\nversion='0.1.0'\n[package.metadata.carnage]\ntcb={trusted}")).unwrap();
            fs::write(dir.join("src/lib.rs"), "#![forbid(unsafe_code)]").unwrap();
        }
        let metric = r#"fn emit() { counter!("hits", "user" => id); }"#;
        fs::write(ws.join("other/src/lib.rs"), metric).unwrap();
        fs::write(ws.join("other/src/x_tests.rs"), metric).unwrap();
        fs::write(&root, manifest).unwrap();
        let report = run_analyze(&ws).unwrap();
        assert_eq!(report.tcb_crates, ["alpha", "zed"]);
        assert!(report.tiered_safe_keys.is_empty());
        fs::write(
            root,
            format!(
                r#"{manifest}[workspace.metadata.carnage]
tiers = ["promises"]
[workspace.metadata.carnage.promises.check]
crates = ["alpha", "zed", "other"]
traffic = "10/s"
errors = "0"
saturation = "1 core"
"#
            ),
        )
        .unwrap();
        let report = run_analyze(&ws).unwrap();
        assert_eq!(report.tcb_crates, ["alpha", "zed"]);
        assert_eq!(
            report.tiered_safe_keys,
            BTreeSet::from([
                "promise check::STOP_INST::latency".into(),
                "promise other/src/lib.rs::emit::high_cardinality_label::user".into(),
            ])
        );
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn tcb_report_combines_file_and_transitive_dependency_findings() {
        let ws = std::env::temp_dir().join(format!("carnage_tcb_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers=['trusted','helper','os-sys','other-ffi']",
        )
        .unwrap();
        for (name, config) in [
            (
                "trusted",
                "[package.metadata.carnage]\ntcb=true\nallowed_deps=['helper']\n[dependencies]\nalias={package='helper',path='../helper'}\n[target.'cfg(any())'.dependencies]\nother-ffi={path='../other-ffi'}",
            ),
            ("helper", "[dependencies]\nos-sys={path='../os-sys'}"),
            ("os-sys", ""),
            ("other-ffi", ""),
        ] {
            let dir = ws.join(name);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(
                dir.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='0.1.0'\n{config}"),
            )
            .unwrap();
            fs::write(
                dir.join("src/lib.rs"),
                "#![forbid(unsafe_code)]\nfn f() { unsafe { x.assume_init(); } }",
            )
            .unwrap();
        }
        fs::write(ws.join("trusted/src/x_tests.rs"), "unsafe fn ignored() {}").unwrap();
        let report = run_analyze(&ws).unwrap();
        assert_eq!(report.tcb_unsafe_inventory.len(), 1);
        assert_eq!(
            report.tcb_unsafe_inventory["trusted/src/lib.rs"].unsafe_ops_in_blocks,
            1
        );
        assert_eq!(
            report.tiered_safe_keys,
            BTreeSet::from([
                "tcb trusted::disallowed_dep::other-ffi".into(),
                "tcb trusted::native_dep::other-ffi".into(),
                "tcb trusted::disallowed_dep::os-sys".into(),
                "tcb trusted::native_dep::os-sys".into(),
                "tcb trusted/src/lib.rs::unsafe_blocks#1".into(),
                "tcb trusted/src/lib.rs::unsafe_ops_in_blocks#1".into(),
                "tcb trusted/src/lib.rs::f::unsafe_op::assume_init".into(),
            ])
        );
        let manifest = ws.join("trusted/Cargo.toml");
        let config = fs::read_to_string(&manifest).unwrap();
        fs::write(
            manifest,
            config.replace("tcb=true", "tcb=true\nallow_native=['os-sys']"),
        )
        .unwrap();
        let mut expected = report.tiered_safe_keys;
        assert!(expected.remove("tcb trusted::native_dep::os-sys"));
        assert_eq!(run_analyze(&ws).unwrap().tiered_safe_keys, expected);
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn analyze_rejects_incomplete_sources_and_tcb_metadata() {
        let ws = std::env::temp_dir().join(format!("carnage_faults_{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("src")).unwrap();
        let manifest = "[package]\nname = \"mini\"\nversion = \"0.1.0\"\n[lib]\npath = \"src/core.rs\"\n[package.metadata.carnage]\ntcb = true\n";
        fs::write(ws.join("Cargo.toml"), manifest).unwrap();
        let root = ws.join("src/core.rs");
        fs::write(&root, "").unwrap();
        let bad = ws.join("src/broken.rs");
        for bytes in [b"fn (".as_slice(), &[0xff]] {
            fs::write(&bad, bytes).unwrap();
            let err = run_analyze(&ws).unwrap_err();
            assert!(err.contains("broken.rs"), "{err}");
        }
        fs::remove_file(bad).unwrap();
        fs::write(ws.join("src/lib.rs"), "").unwrap();
        let keys = run_analyze(&ws).unwrap().tiered_safe_keys;
        assert_eq!(
            keys,
            BTreeSet::from(["tcb src/core.rs::missing_forbid_unsafe".into()])
        );
        let missing = "[dependencies]\ncarnage_missing_fixture_abc = \"1\"\n";
        fs::write(ws.join("Cargo.toml"), format!("{manifest}{missing}")).unwrap();
        let err = run_analyze(&ws).unwrap_err();
        assert!(err.contains("cargo metadata"), "{err}");
        assert!(err.contains("carnage_missing_fixture_abc"), "{err}");
        fs::remove_dir_all(ws).unwrap();
    }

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
            cold: false,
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
        assert_eq!(
            visitor.io_hits.len(),
            1,
            "must catch std::fs::File and ignore DOC string + cfg(test)"
        );
        assert!(visitor.io_hits.contains_key("std::fs"));
        assert_eq!(visitor.unsafe_blocks, 1);
        assert!(visitor.unsafe_sites.contains("src/lib.rs::read_cfg"));
        assert_eq!(
            visitor.panic_sites, 0,
            "cfg(test) unwrap must not be counted"
        );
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
            hot_findings: Vec::new(),
            dep_names: BTreeSet::from(["syn".to_string(), "anyhow".to_string()]),
            proc_macro_names: BTreeSet::from(["serde_derive".to_string()]),
            unsafe_sites: BTreeSet::from(["src/ffi.rs::call_c".to_string()]),
            todo_locations: BTreeSet::new(),
            panic_locations: BTreeSet::from(["src/parse.rs::parse_hdr".to_string()]),
            monolith_files: BTreeSet::new(),
            correctness_sites: BTreeSet::new(),
            perf_sites: BTreeSet::new(),
            tiered_safe_keys: BTreeSet::new(),
            tcb_crates: Vec::new(),
            tcb_unsafe_inventory: BTreeMap::new(),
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
        assert_eq!(
            entries, sorted,
            "entries must be strictly sorted and deduplicated"
        );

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

    // Keep writable fixture tests independent of the host CI environment.
    fn run_in_writable_child() -> bool {
        if !ratchet_read_only(false) {
            return false;
        }
        let thread = std::thread::current();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread.name().unwrap()])
            .env_remove("CI")
            .env_remove("CARNAGE_RATCHET_READONLY")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        true
    }

    #[test]
    fn read_only_env_prevents_update() {
        const FIXTURE: &str = "CARNAGE_TEST_READ_ONLY_FIXTURE";
        if let Some(ws) = std::env::var_os(FIXTURE) {
            let err = run_ratchet_with_unlock(Path::new(&ws), true, false, true).unwrap_err();
            assert_eq!(err, "cannot update ratchet in read-only mode");
            return;
        }
        let ws = std::env::temp_dir().join(format!("carnage_read_only_{}", std::process::id()));
        fs::create_dir_all(ws.join(".carnage")).unwrap();
        let path = ws.join(".carnage/ratchet.txt");
        fs::write(&path, "sentinel").unwrap();
        assert_eq!(
            run_ratchet(&ws, true, true).unwrap_err(),
            "cannot update ratchet in read-only mode"
        );
        for var in ["CI", "CARNAGE_RATCHET_READONLY"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "analyze::tests::read_only_env_prevents_update"])
                .env_remove("CI")
                .env_remove("CARNAGE_RATCHET_READONLY")
                .env(var, "1")
                .env(FIXTURE, &ws)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            assert_eq!(fs::read_to_string(&path).unwrap(), "sentinel");
        }
        fs::remove_dir_all(ws).unwrap();
    }

    #[test]
    fn ratchet_tightens_only_fixed_line_and_check_is_read_only() {
        if run_in_writable_child() {
            return;
        }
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
        let baseline = fs::read_to_string(&ratchet_path).unwrap();
        let before_txt = baseline.replace(
            RATCHET_HEADER,
            &format!("{RATCHET_HEADER}# lock panic=0\n# lock unsafe=0\n"),
        );
        fs::write(&ratchet_path, &before_txt).unwrap();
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

        fs::write(tmp.join("src/lib.rs"), "pub fn risky() { unsafe {} }").unwrap();
        let err = run_ratchet(&tmp, true, false).unwrap_err();
        assert!(err.contains("lock unsafe=0 violated (1 present)"), "{err}");
        assert_eq!(fs::read_to_string(&ratchet_path).unwrap(), expected_txt);
        assert!(run_ratchet_with_unlock(&tmp, true, false, true).unwrap().ok);
        let updated = fs::read_to_string(&ratchet_path).unwrap();
        assert_eq!(
            parse_ratchet_locks(&updated),
            BTreeSet::from(["panic".into()])
        );
        assert!(run_ratchet(&tmp, false, true).unwrap().ok);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ratchet_txt_three_way_git_merge_has_zero_conflicts() {
        let tmp =
            std::env::temp_dir().join(format!("carnage_ratchet_merge_test_{}", std::process::id()));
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
        assert!(
            !merged.contains("<<<<<<<"),
            "merge must have zero conflict markers"
        );

        let merged_keys = parse_ratchet_txt(&merged);
        let mut expected = base_keys;
        expected.remove("sans_io src/a.rs::std::fs");
        expected.remove("velocity src/z.rs::heavy");
        assert_eq!(merged_keys, expected);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn audit_build_config_flags_cargo_and_bazel_linking_gaps() {
        let tmp =
            std::env::temp_dir().join(format!("carnage_build_cfg_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(tmp.join("MODULE.bazel"), "module(name = \"demo\")\n").unwrap();
        let gaps = audit_build_config(&tmp);
        assert!(
            gaps.iter()
                .any(|g| g.build_system == "cargo" && g.check == "dynamic_linking")
        );
        assert!(
            gaps.iter()
                .any(|g| g.build_system == "bazel" && g.check == "fast_linker")
        );
        assert!(
            gaps.iter()
                .any(|g| g.build_system == "bazel" && g.check == "carnage_header")
        );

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
            fn cold() { loop {
                Err(format!("bad"));
                Result::Err(format!("bad"));
                x.map_err(|_| format!("bad"));
                x.with_context(|| format!("bad"));
                x.ok_or_else(|| format!("bad"));
                bail!(format!("bad"));
                anyhow!(format!("bad"));
                return format!("bad");
            } }
            fn receiver() { loop { parse(format!("hot")).map_err(f); } }
            fn sibling() { loop { Err(format!("bad")); format!("hot"); } }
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
                "perf src/lib.rs::receiver::alloc_in_loop",
                "perf src/lib.rs::repeat::alloc_in_loop",
                "perf src/lib.rs::sibling::alloc_in_loop",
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
        assert!(check_pub_fanout_hotspot("leaf-crate", "crates/leaf/src/lib.rs", 50, 1).is_none());
    }

    #[test]
    fn dep_count_parses_target_deps_and_cargo_lock_fallback() {
        let tmp =
            std::env::temp_dir().join(format!("carnage_dep_count_test_{}", std::process::id()));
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
        if run_in_writable_child() {
            return;
        }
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
        let tmp =
            std::env::temp_dir().join(format!("carnage_new_rules_test_{}", std::process::id()));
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
            cold: false,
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
            cold: false,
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
        assert!(is_test_source_path("src/arena_tests/dispatch.rs"));
        assert!(!is_test_source_path(r"src\upload\bench.rs"));
        assert!(!is_test_source_path("src/thread_scale_bench.rs"));
        assert!(!is_test_source_path("examples/src/bin/bench.rs"));
        assert!(!is_test_source_path("examples/src/bin/oss_bench.rs"));
        assert!(!is_test_source_path("src/test_helper.rs"));
        assert!(!is_test_source_path("src/test_helpers.rs"));
        assert!(is_test_source_path("crates/a/examples/demo.rs"));
        assert!(!is_test_source_path("examples/src/lib.rs"));

        assert!(!is_test_source_path("src/lib.rs"));
        assert!(!is_test_source_path("src/testing.rs"));
        assert!(!is_test_source_path("src/attest.rs"));

        let tmp =
            std::env::temp_dir().join(format!("carnage_test_source_path_{}", std::process::id()));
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
