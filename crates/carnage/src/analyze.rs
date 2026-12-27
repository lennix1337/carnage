//! Static workspace analyzer (`carnage analyze -w <ws> [--json]`) and structural
//! ratchet (`carnage ratchet -w <ws>`) using AST inspection + `cargo metadata`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{
    Attribute, Block, Expr, ExprMacro, ExprMethodCall, ExprPath, ImplItem, Item, ItemFn, ItemImpl,
    ItemMod, ItemUse, Signature, UseTree, Visibility,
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

struct AstAuditVisitor<'a> {
    crate_name: &'a str,
    rel_file: &'a str,
    rdeps: usize,
    skip_sans_io: bool,
    isolated_fns: usize,
    unsafe_blocks: usize,
    panic_sites: usize,
    velocity_hotspots: Vec<VelocityHotspot>,
    /// pattern -> (count, first_start_line, first_end_line, suggestion)
    io_hits: BTreeMap<&'static str, (usize, usize, usize, &'static str)>,
}

impl<'a> AstAuditVisitor<'a> {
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
            self.unsafe_blocks += 1;
        }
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
        syn::visit::visit_item_mod(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if is_test_attr(&node.attrs) {
            return;
        }
        self.inspect_fn(&node.vis, &node.attrs, &node.sig, &node.block, node.span());
        syn::visit::visit_block(self, &node.block);
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if is_test_attr(&node.attrs) {
            return;
        }
        if node.unsafety.is_some() {
            self.unsafe_blocks += 1;
        }
        let is_inherent = node.trait_.is_none();
        for item in &node.items {
            if let ImplItem::Fn(method) = item {
                if is_test_attr(&method.attrs) {
                    continue;
                }
                if is_inherent {
                    self.inspect_fn(
                        &method.vis,
                        &method.attrs,
                        &method.sig,
                        &method.block,
                        method.span(),
                    );
                } else if method.sig.unsafety.is_some() {
                    self.unsafe_blocks += 1;
                }
                syn::visit::visit_block(self, &method.block);
            }
        }
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        if is_test_attr(&node.attrs) {
            return;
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
            self.unsafe_blocks += 1;
        }
        syn::visit::visit_expr(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        let m = node.method.to_string();
        if m == "unwrap" || m == "expect" {
            self.panic_sites += 1;
        }
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_macro(&mut self, node: &'ast ExprMacro) {
        if let Some(ident) = node.mac.path.segments.last().map(|s| s.ident.to_string())
            && matches!(ident.as_str(), "panic" | "todo" | "unimplemented")
        {
            self.panic_sites += 1;
        }
        syn::visit::visit_expr_macro(self, node);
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
    const MIN_FANOUT_RDEPS: usize = 3;
    const MIN_FANOUT_PUB_ITEMS: usize = 20;
    if rdeps < MIN_FANOUT_RDEPS || pub_items < MIN_FANOUT_PUB_ITEMS {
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

fn query_dependency_counts(workspace: &Path) -> (usize, usize) {
    let mut cmd = Command::new("cargo");
    cmd.args(["metadata", "--format-version", "1"])
        .current_dir(workspace);
    if workspace.join("Cargo.lock").exists() {
        cmd.args(["--locked", "--offline"]);
    }
    let Ok(out) = cmd.output() else {
        return (0, 0);
    };
    if !out.status.success() {
        return (0, 0);
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return (0, 0);
    };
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
    if let Some(pkgs) = val.get("packages").and_then(|v| v.as_array()) {
        for pkg in pkgs {
            let Some(id) = pkg.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if member_ids.contains(id) {
                continue;
            }
            dep_count += 1;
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
            }
        }
    }
    (dep_count, proc_macro_deps)
}

pub fn run_analyze(workspace: &Path) -> Result<AnalyzeReport, String> {
    let state = WorkspaceState::discover(workspace)?;
    let (dep_count, proc_macro_deps) = query_dependency_counts(workspace);
    let mut isolated_fns = 0usize;
    let mut unsafe_blocks = 0usize;
    let mut panic_sites = 0usize;
    let mut velocity_hotspots = Vec::new();
    let mut sans_io_hotspots = Vec::new();

    for (crate_name, info) in &state.crates {
        let rdeps = info.rdeps.len();
        let mut crate_pub_items: usize = 0;
        let crate_root_rel = info
            .rs_files
            .first()
            .map(|p| p.strip_prefix(workspace).unwrap_or(p).display().to_string())
            .unwrap_or_else(|| format!("{crate_name}/src/lib.rs"));
        for file_path in &info.rs_files {
            let Ok(src) = fs::read_to_string(file_path) else {
                continue;
            };
            let rel = file_path
                .strip_prefix(workspace)
                .unwrap_or(file_path)
                .display()
                .to_string();

            let Ok(parsed) = syn::parse_file(&src) else {
                continue;
            };

            let is_test_file = rel.ends_with("_test.rs")
                || rel.ends_with("_tests.rs")
                || rel.contains("/tests/");
            if is_test_file {
                continue;
            }
            let skip_sans_io = rel.contains("/bin/") || rel.ends_with("/main.rs");
            crate_pub_items += count_pub_items(&parsed.items);

            let mut visitor = AstAuditVisitor {
                crate_name,
                rel_file: &rel,
                rdeps,
                skip_sans_io,
                isolated_fns: 0,
                unsafe_blocks: 0,
                panic_sites: 0,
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
        dep_count,
        proc_macro_deps,
        unsafe_blocks,
        panic_sites,
        velocity_hotspots,
        sans_io_hotspots,
        build_config_gaps,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RatchetBaseline {
    pub velocity_hotspots: usize,
    pub max_velocity_score: usize,
    pub sans_io_hotspots: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsafe_blocks: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panic_sites: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dep_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proc_macro_deps: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_config_gaps: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RatchetResult {
    pub ok: bool,
    pub tightened: bool,
    pub baseline: RatchetBaseline,
    pub current: RatchetBaseline,
    pub regressions: Vec<String>,
}

impl RatchetBaseline {
    pub fn from_report(r: &AnalyzeReport) -> Self {
        Self {
            velocity_hotspots: r.velocity_hotspots.len(),
            max_velocity_score: r
                .velocity_hotspots
                .iter()
                .map(|h| h.score)
                .max()
                .unwrap_or(0),
            sans_io_hotspots: r.sans_io_hotspots.len(),
            unsafe_blocks: Some(r.unsafe_blocks),
            panic_sites: Some(r.panic_sites),
            dep_count: Some(r.dep_count),
            proc_macro_deps: Some(r.proc_macro_deps),
            build_config_gaps: Some(r.build_config_gaps.len()),
        }
    }
}

fn check_opt_metric(
    name: &str,
    base: Option<usize>,
    curr: Option<usize>,
    regressions: &mut Vec<String>,
    improved: &mut bool,
) {
    if let (Some(b), Some(c)) = (base, curr) {
        if c > b {
            regressions.push(format!("{name} regressed: {b} -> {c}"));
        } else if c < b {
            *improved = true;
        }
    }
}

pub fn evaluate_ratchet(baseline: &RatchetBaseline, current: &RatchetBaseline) -> RatchetResult {
    let mut regressions = Vec::new();
    let mut improved = false;

    if current.velocity_hotspots > baseline.velocity_hotspots {
        regressions.push(format!(
            "velocity_hotspots regressed: {} -> {}",
            baseline.velocity_hotspots, current.velocity_hotspots
        ));
    } else if current.velocity_hotspots < baseline.velocity_hotspots {
        improved = true;
    }

    if current.max_velocity_score > baseline.max_velocity_score {
        regressions.push(format!(
            "max_velocity_score regressed: {} -> {}",
            baseline.max_velocity_score, current.max_velocity_score
        ));
    } else if current.max_velocity_score < baseline.max_velocity_score {
        improved = true;
    }

    if current.sans_io_hotspots > baseline.sans_io_hotspots {
        regressions.push(format!(
            "sans_io_hotspots regressed: {} -> {}",
            baseline.sans_io_hotspots, current.sans_io_hotspots
        ));
    } else if current.sans_io_hotspots < baseline.sans_io_hotspots {
        improved = true;
    }

    check_opt_metric(
        "unsafe_blocks",
        baseline.unsafe_blocks,
        current.unsafe_blocks,
        &mut regressions,
        &mut improved,
    );
    check_opt_metric(
        "panic_sites",
        baseline.panic_sites,
        current.panic_sites,
        &mut regressions,
        &mut improved,
    );
    check_opt_metric(
        "dep_count",
        baseline.dep_count,
        current.dep_count,
        &mut regressions,
        &mut improved,
    );
    check_opt_metric(
        "proc_macro_deps",
        baseline.proc_macro_deps,
        current.proc_macro_deps,
        &mut regressions,
        &mut improved,
    );
    check_opt_metric(
        "build_config_gaps",
        baseline.build_config_gaps,
        current.build_config_gaps,
        &mut regressions,
        &mut improved,
    );

    let ok = regressions.is_empty();
    let tightened = ok && improved;
    RatchetResult {
        ok,
        tightened,
        baseline: baseline.clone(),
        current: current.clone(),
        regressions,
    }
}

pub fn run_ratchet(workspace: &Path, update: bool) -> Result<RatchetResult, String> {
    let report = run_analyze(workspace)?;
    let current = RatchetBaseline::from_report(&report);
    let path = workspace.join(".carnage").join("ratchet.json");
    let read_only = std::env::var_os("CI").is_some()
        || std::env::var_os("CARNAGE_RATCHET_READONLY").is_some();

    if update || !path.exists() {
        if read_only && !path.exists() {
            return Err(format!(
                "ratchet baseline missing in read-only mode: {}",
                path.display()
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create .carnage: {e}"))?;
        }
        let json = serde_json::to_string_pretty(&current).map_err(|e| e.to_string())?;
        fs::write(&path, format!("{json}\n")).map_err(|e| format!("write ratchet: {e}"))?;
        return Ok(RatchetResult {
            ok: true,
            tightened: false,
            baseline: current.clone(),
            current,
            regressions: Vec::new(),
        });
    }

    let raw = fs::read_to_string(&path).map_err(|e| format!("read ratchet: {e}"))?;
    let baseline: RatchetBaseline =
        serde_json::from_str(&raw).map_err(|e| format!("parse ratchet: {e}"))?;
    let res = evaluate_ratchet(&baseline, &current);
    if res.tightened && !read_only {
        let json = serde_json::to_string_pretty(&current).map_err(|e| e.to_string())?;
        fs::write(&path, format!("{json}\n")).map_err(|e| format!("tighten ratchet: {e}"))?;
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
        let mut visitor = AstAuditVisitor {
            crate_name: "demo",
            rel_file: "src/lib.rs",
            rdeps: 2,
            skip_sans_io: false,
            isolated_fns: 0,
            unsafe_blocks: 0,
            panic_sites: 0,
            velocity_hotspots: Vec::new(),
            io_hits: BTreeMap::new(),
        };
        for item in &parsed.items {
            visitor.visit_item(item);
        }
        assert_eq!(visitor.io_hits.len(), 1, "must catch std::fs::File and ignore DOC string + cfg(test)");
        assert!(visitor.io_hits.contains_key("std::fs"));
        assert_eq!(visitor.unsafe_blocks, 1);
        assert_eq!(visitor.panic_sites, 0, "cfg(test) unwrap must not be counted");
    }

    #[test]
    fn ratchet_blocks_regressions_and_tightens_on_improvement() {
        let base = RatchetBaseline {
            velocity_hotspots: 5,
            max_velocity_score: 40,
            sans_io_hotspots: 3,
            unsafe_blocks: Some(2),
            panic_sites: Some(4),
            dep_count: Some(10),
            proc_macro_deps: Some(1),
            build_config_gaps: Some(2),
        };
        let same = evaluate_ratchet(&base, &base);
        assert!(same.ok && !same.tightened);

        let worse = RatchetBaseline {
            velocity_hotspots: 6,
            max_velocity_score: 40,
            sans_io_hotspots: 4,
            unsafe_blocks: Some(3),
            panic_sites: Some(4),
            dep_count: Some(11),
            proc_macro_deps: Some(1),
            build_config_gaps: Some(2),
        };
        let reg = evaluate_ratchet(&base, &worse);
        assert!(!reg.ok && reg.regressions.len() == 4);

        let better = RatchetBaseline {
            velocity_hotspots: 4,
            max_velocity_score: 30,
            sans_io_hotspots: 3,
            unsafe_blocks: Some(1),
            panic_sites: Some(4),
            dep_count: Some(10),
            proc_macro_deps: Some(1),
            build_config_gaps: Some(1),
        };
        let imp = evaluate_ratchet(&base, &better);
        assert!(imp.ok && imp.tightened);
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
            "rustflags = [\"-C\", \"link-arg=-fuse-ld=lld\", \"-C\", \"prefer-dynamic\"]\n",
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
}
