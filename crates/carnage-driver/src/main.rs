//! Resident nightly `rustc_private` driver for `carnage`.
//!
//! Upstream `rustc` proposal (`-Z svh-interface-only`):
//! To enable linkable Bazel/RBE early cutoff (`carnage_header` Action A `.rmeta` +
//! Action B `.rlib` without `E0460`), `rustc_metadata`'s `crate_hash` query should
//! hash only the interface-visible HIR (excluding concrete non-generic, non-`#[inline]`,
//! non-`const`, non-`async`, non-RPIT function bodies). Both Action A and Action B then
//! emit the identical SVH, allowing downstream crates compiled against stripped `.rmeta`
//! to link cleanly against unstripped `.rlib`.

#![feature(rustc_private)]

extern crate rustc_data_structures;
extern crate rustc_driver;
extern crate rustc_hashes;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

mod stub;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rustc_driver::{Callbacks, Compilation};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_interface::interface;
use rustc_middle::ty::{self, TyCtxt, TypeVisitableExt};
use rustc_span::source_map::FileLoader;
use serde::{Deserialize, Serialize};

use stub::StubCache;

#[derive(Debug, Deserialize)]
struct DriverRequest {
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    target_fns: Vec<String>,
    /// Files currently edited (must be read verbatim from disk, never stubbed).
    #[serde(default)]
    edited_files: Vec<PathBuf>,
    /// Enable RAM-cached sibling body stubbing (default true when edited_files is non-empty).
    #[serde(default = "default_true")]
    stub_siblings: bool,
    /// Extract compiler-resolved call graph edges and function signature hashes (default false).
    #[serde(default)]
    query_graph: bool,
    /// Optional interface SVH override in hex (must parse as non-zero u64).
    #[serde(default)]
    svh_hex: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
struct DriverResponse {
    ok: bool,
    elapsed_ms: f64,
    typeck_borrowck_ms: f64,
    checked_defs: usize,
    targeted: bool,
    stubbed: bool,
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    call_edges: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sig_hashes: BTreeMap<String, String>,
}

struct StubbingFileLoader {
    cwd: PathBuf,
    edited_files: BTreeSet<PathBuf>,
    cache: StubCache,
}

impl FileLoader for StubbingFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            return fs::read_to_string(path);
        }
        let canon = self.cache.canonicalize_cached(path, &self.cwd);
        if self.edited_files.contains(&canon) {
            return fs::read_to_string(&canon);
        }
        self.cache.get_or_stub(&canon)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let bytes = fs::read(path)?;
        Ok(Arc::from(bytes))
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        env::current_dir()
    }
}

fn def_path_matches_target(def_path: &str, target: &str) -> bool {
    let t = target.strip_prefix("crate::").unwrap_or(target);
    if t.is_empty() {
        return false;
    }
    def_path == t
        || def_path.ends_with(&format!("::{t}"))
        || def_path.starts_with(&format!("{t}::"))
        || def_path.contains(&format!("::{t}::"))
}

fn def_in_edited_files<'tcx>(
    tcx: TyCtxt<'tcx>,
    local_def_id: LocalDefId,
    edited_files: &BTreeSet<PathBuf>,
    cwd: &Path,
    path_cache: &StubCache,
) -> bool {
    if edited_files.is_empty() {
        return true;
    }
    let span = tcx.def_span(local_def_id).source_callsite();
    let sf = tcx.sess.source_map().lookup_source_file(span.lo());
    let rustc_span::FileName::Real(real_name) = &sf.name else {
        return false;
    };
    let Some(local_path) = real_name.local_path() else {
        return false;
    };
    let canon = path_cache.canonicalize_cached(local_path, cwd);
    edited_files.contains(&canon)
}

fn try_resolve_callee<'tcx>(
    tcx: TyCtxt<'tcx>,
    caller: LocalDefId,
    callee_def_id: DefId,
    args: ty::GenericArgs<'tcx>,
) -> DefId {
    if tcx.dcx().has_errors().is_some()
        || args.has_non_region_infer()
        || args.has_escaping_bound_vars()
        || args.references_error()
    {
        return callee_def_id;
    }
    let typing_env = ty::TypingEnv::post_typeck_through_borrowck(tcx, caller);
    match ty::Instance::try_resolve(tcx, typing_env, callee_def_id, args) {
        Ok(Some(inst)) => inst.def_id(),
        _ => callee_def_id,
    }
}

fn extract_call_graph_and_sigs<'tcx>(
    tcx: TyCtxt<'tcx>,
) -> (Vec<(String, String)>, BTreeMap<String, String>) {
    let mut edges = BTreeSet::new();
    let mut sig_hashes = BTreeMap::new();

    for local_def_id in tcx.hir_body_owners() {
        let def_kind = tcx.def_kind(local_def_id);
        if !matches!(def_kind, DefKind::Fn | DefKind::AssocFn) {
            continue;
        }
        let caller_path = tcx.def_path_str(local_def_id.to_def_id());

        let sig = tcx.fn_sig(local_def_id).instantiate_identity();
        let generics = tcx.generics_of(local_def_id);
        let param_env = tcx.param_env(local_def_id);
        let vis = tcx.visibility(local_def_id);
        let sig_repr = format!("{vis:?}|{sig:?}|{:?}|{param_env:?}", generics.own_params);
        let sig_hash = format!("{:016x}", stub::fnv1a_64(sig_repr.as_bytes()));
        sig_hashes.insert(caller_path.clone(), sig_hash);

        let typeck = tcx.typeck(local_def_id);
        let owner_id = rustc_hir::OwnerId {
            def_id: local_def_id,
        };

        for (_, &ty) in typeck
            .node_types()
            .items()
            .into_sorted_stable_ord_by_key(|(id, _)| id)
        {
            if let ty::FnDef(callee_def_id, args) = ty.kind() {
                let resolved = if let Some(args) = args.no_bound_vars() {
                    try_resolve_callee(tcx, local_def_id, callee_def_id, args)
                } else {
                    callee_def_id
                };
                edges.insert((caller_path.clone(), tcx.def_path_str(resolved)));
            }
        }

        for (local_id, &res) in typeck
            .type_dependent_defs()
            .items()
            .into_sorted_stable_ord_by_key(|(id, _)| id)
        {
            if let Ok((DefKind::Fn | DefKind::AssocFn, callee_def_id)) = res {
                let hir_id = rustc_hir::HirId {
                    owner: owner_id,
                    local_id,
                };
                let resolved = if let Some(args) = typeck.node_args_opt(hir_id) {
                    try_resolve_callee(tcx, local_def_id, callee_def_id, args)
                } else {
                    callee_def_id
                };
                edges.insert((caller_path.clone(), tcx.def_path_str(resolved)));
            }
        }
    }

    (edges.into_iter().collect(), sig_hashes)
}

#[derive(Default)]
struct GraphOutput {
    populated: bool,
    call_edges: Vec<(String, String)>,
    sig_hashes: BTreeMap<String, String>,
}

struct BodyOnlyCallbacks {
    cwd: PathBuf,
    target_fns: Vec<String>,
    edited_files: BTreeSet<PathBuf>,
    path_cache: StubCache,
    stub_cache: Option<StubCache>,
    query_graph: bool,
    svh_override: Option<u64>,
    checked_defs: Arc<AtomicUsize>,
    targeted: Arc<AtomicBool>,
    had_errors: Arc<AtomicBool>,
    typeck_us: Arc<AtomicUsize>,
    graph_out: Arc<Mutex<GraphOutput>>,
}

impl BodyOnlyCallbacks {
    fn populate_graph<'tcx>(&self, tcx: TyCtxt<'tcx>) {
        if !self.query_graph {
            return;
        }
        let mut guard = self.graph_out.lock().unwrap();
        if guard.populated {
            return;
        }
        let (call_edges, sig_hashes) = extract_call_graph_and_sigs(tcx);
        guard.call_edges = call_edges;
        guard.sig_hashes = sig_hashes;
        guard.populated = true;
    }
}

/// Process-global override for `LOCAL_CRATE` SVH when `svh_hex` / `CARNAGE_SVH_HEX` is set.
/// Upstream `rustc` proposal: `-Z svh-interface-only`.
static OVERRIDE_SVH: AtomicU64 = AtomicU64::new(0);

struct SvhRestore;

impl Drop for SvhRestore {
    fn drop(&mut self) {
        OVERRIDE_SVH.store(0, Ordering::SeqCst);
    }
}

fn parse_svh_hex(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() {
        return Err("CARNAGE_SVH_HEX / svh_hex is empty".into());
    }
    let v = u64::from_str_radix(hex, 16)
        .map_err(|e| format!("invalid CARNAGE_SVH_HEX / svh_hex '{trimmed}': {e}"))?;
    if v == 0 {
        return Err("CARNAGE_SVH_HEX / svh_hex must be non-zero".into());
    }
    Ok(v)
}

fn custom_crate_hash(
    _tcx: TyCtxt<'_>,
    _cnum: rustc_middle::query::LocalCrate,
) -> rustc_data_structures::svh::Svh {
    let v = OVERRIDE_SVH.load(Ordering::SeqCst);
    rustc_data_structures::svh::Svh::new(rustc_data_structures::fingerprint::Fingerprint::new(v, v))
}

impl Callbacks for BodyOnlyCallbacks {
    fn config(&mut self, config: &mut interface::Config) {
        if let Some(v) = self.svh_override {
            OVERRIDE_SVH.store(v, Ordering::SeqCst);
            config.opts.unstable_opts.metadata_crate_hash = false;
            config.opts.unstable_opts.cross_crate_inline_threshold =
                rustc_session::config::InliningThreshold::Never;
            config.override_queries = Some(|_sess, providers| {
                providers.queries.crate_hash = custom_crate_hash;
            });
        }
        if let Some(cache) = self.stub_cache.take() {
            config.file_loader = Some(Box::new(StubbingFileLoader {
                cwd: self.cwd.clone(),
                edited_files: self.edited_files.clone(),
                cache,
            }));
        }
    }

    fn after_expansion<'tcx>(
        &mut self,
        _compiler: &interface::Compiler,
        tcx: TyCtxt<'tcx>,
    ) -> Compilation {
        if self.target_fns.is_empty() {
            return Compilation::Continue;
        }

        let mut matched = Vec::new();
        let mut matched_targets = vec![false; self.target_fns.len()];
        for def_id in tcx.hir_body_owners() {
            if !def_in_edited_files(tcx, def_id, &self.edited_files, &self.cwd, &self.path_cache) {
                continue;
            }
            let def_path = tcx.def_path_str(def_id.to_def_id());
            let mut hit_any = false;
            for (idx, target) in self.target_fns.iter().enumerate() {
                if def_path_matches_target(&def_path, target) {
                    matched_targets[idx] = true;
                    hit_any = true;
                }
            }
            if hit_any {
                matched.push(def_id);
            }
        }

        // Fail closed: if ANY requested target failed to match at least one LocalDefId
        // (within edited_files when specified), fall back to full compilation.
        if matched.is_empty() || !matched_targets.iter().all(|&hit| hit) {
            return Compilation::Continue;
        }

        let t0 = Instant::now();
        for local_def_id in &matched {
            let _ = tcx.typeck(*local_def_id);
            let _ = tcx.mir_borrowck(*local_def_id);
        }
        let elapsed_us = t0.elapsed().as_micros() as usize;
        self.typeck_us.store(elapsed_us, Ordering::Relaxed);
        self.checked_defs.store(matched.len(), Ordering::Relaxed);
        self.targeted.store(true, Ordering::Relaxed);

        self.populate_graph(tcx);

        if tcx.dcx().has_errors().is_some() {
            self.had_errors.store(true, Ordering::Relaxed);
        }

        Compilation::Stop
    }

    fn after_analysis<'tcx>(
        &mut self,
        _compiler: &interface::Compiler,
        tcx: TyCtxt<'tcx>,
    ) -> Compilation {
        self.populate_graph(tcx);
        if tcx.dcx().has_errors().is_some() {
            self.had_errors.store(true, Ordering::Relaxed);
        }
        if self.target_fns.is_empty() && !self.query_graph {
            Compilation::Continue
        } else {
            Compilation::Stop
        }
    }
}

fn run_one(req: DriverRequest, cache: &StubCache) -> DriverResponse {
    let total_t0 = Instant::now();
    let checked_defs = Arc::new(AtomicUsize::new(0));
    let targeted = Arc::new(AtomicBool::new(false));
    let had_errors = Arc::new(AtomicBool::new(false));
    let typeck_us = Arc::new(AtomicUsize::new(0));
    let graph_out = Arc::new(Mutex::new(GraphOutput::default()));

    if let Err(e) = env::set_current_dir(&req.cwd) {
        return DriverResponse {
            ok: false,
            elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            typeck_borrowck_ms: 0.0,
            checked_defs: 0,
            targeted: false,
            stubbed: false,
            error: Some(format!("set_current_dir: {e}")),
            call_edges: Vec::new(),
            sig_hashes: BTreeMap::new(),
        };
    }
    let mut saved_env: Vec<(String, Option<String>)> = Vec::with_capacity(req.env.len());
    for (k, v) in &req.env {
        saved_env.push((k.clone(), env::var(k).ok()));
        unsafe {
            env::set_var(k, v);
        }
    }
    struct EnvRestore(Vec<(String, Option<String>)>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            for (k, prev) in &self.0 {
                unsafe {
                    match prev {
                        Some(v) => env::set_var(k, v),
                        None => env::remove_var(k),
                    }
                }
            }
        }
    }
    let _env_guard = EnvRestore(saved_env);
    let _svh_guard = SvhRestore;

    let raw_svh = req
        .svh_hex
        .clone()
        .or_else(|| req.env.get("CARNAGE_SVH_HEX").cloned())
        .or_else(|| env::var("CARNAGE_SVH_HEX").ok());
    let svh_override = match raw_svh {
        Some(raw) => match parse_svh_hex(&raw) {
            Ok(v) => Some(v),
            Err(err) => {
                return DriverResponse {
                    ok: false,
                    elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                    typeck_borrowck_ms: 0.0,
                    checked_defs: 0,
                    targeted: false,
                    stubbed: false,
                    error: Some(err),
                    call_edges: Vec::new(),
                    sig_hashes: BTreeMap::new(),
                };
            }
        },
        None => None,
    };
    OVERRIDE_SVH.store(svh_override.unwrap_or(0), Ordering::SeqCst);

    let cwd = req.cwd.clone();
    let edited_files: BTreeSet<PathBuf> = req
        .edited_files
        .iter()
        .map(|p| cache.canonicalize_cached(p, &cwd))
        .collect();
    let use_stubbing = req.stub_siblings && !req.query_graph && !edited_files.is_empty();

    let checked_defs_c = Arc::clone(&checked_defs);
    let targeted_c = Arc::clone(&targeted);
    let had_errors_c = Arc::clone(&had_errors);
    let typeck_us_c = Arc::clone(&typeck_us);
    let graph_out_c = Arc::clone(&graph_out);
    let args = req.args;
    let target_fns = req.target_fns;
    let query_graph = req.query_graph;
    let path_cache = cache.clone();
    let stub_cache = if use_stubbing {
        Some(cache.clone())
    } else {
        None
    };

    let handle = std::thread::Builder::new()
        .name("carnage-rustc".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let mut callbacks = BodyOnlyCallbacks {
                cwd,
                target_fns,
                edited_files,
                path_cache,
                stub_cache,
                query_graph,
                svh_override,
                checked_defs: checked_defs_c,
                targeted: targeted_c,
                had_errors: had_errors_c,
                typeck_us: typeck_us_c,
                graph_out: graph_out_c,
            };
            rustc_driver::catch_fatal_errors(|| {
                rustc_driver::compiler_entrypoint(&args, &mut callbacks);
            })
            .is_ok()
        });

    let join_res = match handle {
        Ok(h) => h.join(),
        Err(e) => {
            return DriverResponse {
                ok: false,
                elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                typeck_borrowck_ms: 0.0,
                checked_defs: 0,
                targeted: false,
                stubbed: use_stubbing,
                error: Some(format!("spawn thread: {e}")),
                call_edges: Vec::new(),
                sig_hashes: BTreeMap::new(),
            };
        }
    };

    let targeted_val = targeted.load(Ordering::Relaxed);
    let (mut ok, mut error) = match join_res {
        Ok(true) => (!had_errors.load(Ordering::Relaxed), None),
        Ok(false) => (false, Some("rustc fatal error".into())),
        Err(_) => (false, Some("rustc panicked".into())),
    };
    // Fail closed: never report `ok: true` if sibling bodies were stubbed to `{ loop {} }`
    // and targeted checking did not match every requested target.
    if ok && use_stubbing && !targeted_val {
        ok = false;
        error = Some(
            "stubbed check did not match all targets; refusing untargeted stubbed pass".into(),
        );
    }

    let graph = graph_out.lock().unwrap();
    DriverResponse {
        ok,
        elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        typeck_borrowck_ms: (typeck_us.load(Ordering::Relaxed) as f64) / 1000.0,
        checked_defs: checked_defs.load(Ordering::Relaxed),
        targeted: targeted_val,
        stubbed: use_stubbing,
        error,
        call_edges: graph.call_edges.clone(),
        sig_hashes: graph.sig_hashes.clone(),
    }
}

fn main() {
    let stub_cache = StubCache::default();
    let cli_args: Vec<String> = env::args().collect();
    if cli_args.len() > 1 {
        // Drop-in `rustc` CLI mode (supports `CARNAGE_TURBINE_SVH=1 carnage_header -- carnage-driver ...`).
        let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let req = DriverRequest {
            args: cli_args,
            env: BTreeMap::new(),
            cwd,
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let resp = run_one(req, &stub_cache);
        if !resp.ok {
            if let Some(err) = resp.error {
                eprintln!("carnage-driver: {err}");
            }
            std::process::exit(1);
        }
        return;
    }

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "QUIT" {
            break;
        }
        let resp = match serde_json::from_str::<DriverRequest>(trimmed) {
            Ok(req) => run_one(req, &stub_cache),
            Err(e) => DriverResponse {
                ok: false,
                elapsed_ms: 0.0,
                typeck_borrowck_ms: 0.0,
                checked_defs: 0,
                targeted: false,
                stubbed: false,
                error: Some(format!("invalid json request: {e}")),
                call_edges: Vec::new(),
                sig_hashes: BTreeMap::new(),
            },
        };
        let encoded = serde_json::to_string(&resp).unwrap();
        let _ = writeln!(stdout, "{encoded}");
        let _ = stdout.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::OnceLock;

    static DRIVER_TEST_LOCK: Mutex<()> = Mutex::new(());
    static SYSROOT: OnceLock<String> = OnceLock::new();

    fn nightly_sysroot() -> &'static str {
        SYSROOT.get_or_init(|| {
            let out = Command::new("rustc")
                .args(["+nightly", "--print", "sysroot"])
                .output()
                .expect("rustc +nightly --print sysroot");
            assert!(out.status.success(), "failed to query nightly sysroot");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        })
    }

    fn base_args(dir: &Path, lib_rs: &Path) -> Vec<String> {
        let out_rmeta = dir.join("libtest_crate.rmeta");
        vec![
            "rustc".to_string(),
            "--crate-name".to_string(),
            "test_crate".to_string(),
            "--crate-type".to_string(),
            "lib".to_string(),
            "--edition=2021".to_string(),
            "--emit=metadata".to_string(),
            "--sysroot".to_string(),
            nightly_sysroot().to_string(),
            "-o".to_string(),
            out_rmeta.to_string_lossy().into_owned(),
            lib_rs.to_string_lossy().into_owned(),
        ]
    }

    #[test]
    fn exact_defid_span_file_matching_filters_by_edited_files() {
        let _guard = DRIVER_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "brs_driver_span_match_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let lib_rs = dir.join("lib.rs");
        let a_rs = dir.join("a.rs");
        let b_rs = dir.join("b.rs");

        fs::write(&lib_rs, "pub mod a;\npub mod b;\n").unwrap();
        fs::write(
            &a_rs,
            "pub fn compute(x: i64) -> i64 {\n    let y = x + 1;\n    y * 2\n}\n",
        )
        .unwrap();
        // Same bare function name `compute`, but with a deliberate type error in b.rs.
        fs::write(
            &b_rs,
            "pub fn compute(x: i64) -> i64 {\n    let _: i64 = \"type_error\";\n    x\n}\n",
        )
        .unwrap();

        let cache = StubCache::default();

        // Targeting `compute` with edited_files = [a.rs] must match ONLY a::compute (span in a.rs).
        let req_a = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: vec!["compute".to_string()],
            edited_files: vec![a_rs.clone()],
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let resp_a = run_one(req_a, &cache);
        assert!(resp_a.ok, "expected a::compute check to pass: {resp_a:?}");
        assert!(resp_a.targeted, "expected targeted=true: {resp_a:?}");
        assert_eq!(resp_a.checked_defs, 1, "expected only 1 matched LocalDefId");

        // Targeting `compute` with edited_files = [b.rs] must match ONLY b::compute and catch the error.
        let req_b = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: vec!["compute".to_string()],
            edited_files: vec![b_rs.clone()],
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let resp_b = run_one(req_b, &cache);
        assert!(!resp_b.ok, "expected b::compute type error to fail: {resp_b:?}");
        assert!(resp_b.targeted, "expected targeted=true for b.rs: {resp_b:?}");
        assert_eq!(resp_b.checked_defs, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_target_fails_closed_to_full_compile() {
        let _guard = DRIVER_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "brs_driver_fail_closed_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let lib_rs = dir.join("lib.rs");
        let a_rs = dir.join("a.rs");
        let b_rs = dir.join("b.rs");

        fs::write(&lib_rs, "pub mod a;\npub mod b;\n").unwrap();
        fs::write(&a_rs, "pub fn good(x: i64) -> i64 { x + 1 }\n").unwrap();
        fs::write(
            &b_rs,
            "pub fn broken() -> i64 { let _: i64 = \"boom\"; 0 }\n",
        )
        .unwrap();

        let cache = StubCache::default();

        // One target exists in a.rs, one does not -> MUST fail closed (targeted=false) and run full analysis.
        let req = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: vec!["a::good".to_string(), "a::missing_fn".to_string()],
            edited_files: vec![a_rs.clone()],
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let resp = run_one(req, &cache);
        assert!(
            !resp.targeted,
            "partial target match must fail closed to Compilation::Continue: {resp:?}"
        );
        assert_eq!(resp.checked_defs, 0);
        assert!(
            !resp.ok,
            "full fallback compilation must catch b::broken error: {resp:?}"
        );

        // Even with stub_siblings=true (which stubs b::broken to { loop {} }), missing a target
        // MUST still fail closed (`ok=false, targeted=false`).
        let req_stubbed = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: vec!["a::good".to_string(), "a::missing_fn".to_string()],
            edited_files: vec![a_rs.clone()],
            stub_siblings: true,
            query_graph: false,
            svh_hex: None,
        };
        let resp_stubbed = run_one(req_stubbed, &cache);
        assert!(
            !resp_stubbed.targeted && !resp_stubbed.ok,
            "stubbed missing-target check must never return ok=true: {resp_stubbed:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_graph_emits_compiler_resolved_edges_and_sig_hashes() {
        let _guard = DRIVER_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "brs_driver_query_graph_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let lib_rs = dir.join("lib.rs");
        let src_v1 = r#"
pub fn leaf(x: i64) -> i64 {
    x + 1
}

pub fn caller(x: i64) -> i64 {
    leaf(x)
}

pub struct Calc;

impl Calc {
    pub fn mul(&self, x: i64) -> i64 {
        caller(x) * 2
    }
}

pub trait Op {
    fn run(&self, x: i64) -> i64;
}

impl Op for Calc {
    fn run(&self, x: i64) -> i64 {
        self.mul(x)
    }
}

pub fn entry(c: &Calc, x: i64) -> i64 {
    c.run(x)
}
"#;
        fs::write(&lib_rs, src_v1).unwrap();

        let cache = StubCache::default();
        let req1 = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: true,
            query_graph: true,
            svh_hex: None,
        };
        let resp1 = run_one(req1, &cache);
        assert!(resp1.ok, "query_graph compile failed: {resp1:?}");

        assert!(
            resp1.call_edges.contains(&("caller".into(), "leaf".into())),
            "missing caller -> leaf edge in {:?}",
            resp1.call_edges
        );
        assert!(
            resp1.call_edges.contains(&("Calc::mul".into(), "caller".into())),
            "missing Calc::mul -> caller edge in {:?}",
            resp1.call_edges
        );
        assert!(
            resp1
                .call_edges
                .contains(&("<Calc as Op>::run".into(), "Calc::mul".into())),
            "missing <Calc as Op>::run -> Calc::mul edge in {:?}",
            resp1.call_edges
        );
        assert!(
            resp1
                .call_edges
                .contains(&("entry".into(), "<Calc as Op>::run".into())),
            "missing entry -> <Calc as Op>::run edge in {:?}",
            resp1.call_edges
        );

        let leaf_sig_v1 = resp1
            .sig_hashes
            .get("leaf")
            .cloned()
            .expect("missing leaf sig_hash");
        assert!(resp1.sig_hashes.contains_key("caller"));
        assert!(resp1.sig_hashes.contains_key("Calc::mul"));
        assert!(resp1.sig_hashes.contains_key("<Calc as Op>::run"));
        assert!(resp1.sig_hashes.contains_key("entry"));

        // Body-only edit to `leaf` must preserve its sig_hash.
        let src_v2 = src_v1.replace("x + 1", "x + 42");
        fs::write(&lib_rs, &src_v2).unwrap();
        let req2 = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: true,
            query_graph: true,
            svh_hex: None,
        };
        let resp2 = run_one(req2, &cache);
        assert!(resp2.ok);
        assert_eq!(
            resp2.sig_hashes.get("leaf"),
            Some(&leaf_sig_v1),
            "body-only edit must not change sig_hash"
        );

        // Signature edit to `leaf` must change its sig_hash.
        let src_v3 = src_v2
            .replace("pub fn leaf(x: i64) -> i64", "pub fn leaf(x: i32) -> i64")
            .replace("x + 42", "i64::from(x) + 42")
            .replace("leaf(x)", "leaf(x as i32)");
        fs::write(&lib_rs, &src_v3).unwrap();
        let req3 = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: true,
            query_graph: true,
            svh_hex: None,
        };
        let resp3 = run_one(req3, &cache);
        assert!(resp3.ok);
        assert_ne!(
            resp3.sig_hashes.get("leaf"),
            Some(&leaf_sig_v1),
            "signature edit must change sig_hash"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_protocol_is_backwards_compatible() {
        let legacy_req = r#"{"args":["rustc"],"cwd":"/tmp","target_fns":["foo"]}"#;
        let req: DriverRequest = serde_json::from_str(legacy_req).unwrap();
        assert!(!req.query_graph);
        assert!(req.stub_siblings);
        assert!(req.edited_files.is_empty());
        assert!(req.svh_hex.is_none());

        let resp = DriverResponse {
            ok: true,
            elapsed_ms: 1.0,
            typeck_borrowck_ms: 0.5,
            checked_defs: 1,
            targeted: true,
            stubbed: false,
            error: None,
            call_edges: Vec::new(),
            sig_hashes: BTreeMap::new(),
        };
        let encoded = serde_json::to_string(&resp).unwrap();
        assert!(!encoded.contains("call_edges"), "{encoded}");
        assert!(!encoded.contains("sig_hashes"), "{encoded}");
    }

    #[test]
    fn svh_override_links_cached_downstream_against_new_rlib_without_e0460() {
        let _guard = DRIVER_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "brs_driver_svh_turbine_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let a_rs = dir.join("a.rs");
        let b_rs = dir.join("b.rs");
        let c_rs = dir.join("c.rs");
        let a_rmeta = dir.join("liba.rmeta");
        let a_rlib = dir.join("liba.rlib");
        let b_rlib = dir.join("libb.rlib");
        let c_bin = dir.join("c_bin");

        // 1. Emit stripped liba.rmeta with fixed interface SVH
        fs::write(&a_rs, "pub fn add_one(x: i64) -> i64 { loop {} }\n").unwrap();
        let cache = StubCache::default();
        let mut svh_env = BTreeMap::new();
        svh_env.insert("CARNAGE_SVH_HEX".to_string(), "123456789abcdef0".to_string());

        let req_a_meta = DriverRequest {
            args: vec![
                "rustc".into(),
                "--crate-name".into(),
                "a".into(),
                "--edition=2021".into(),
                "--crate-type=lib".into(),
                "--emit=metadata,link".into(),
                "--out-dir".into(),
                dir.to_string_lossy().into_owned(),
                a_rs.to_string_lossy().into_owned(),
            ],
            env: svh_env.clone(),
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let r1 = run_one(req_a_meta, &cache);
        assert!(r1.ok, "Action A (.rmeta) failed: {r1:?}");

        // 2. Compile downstream crate B against stripped liba.rmeta
        fs::write(&b_rs, "pub fn call_a(x: i64) -> i64 { a::add_one(x) }\n").unwrap();
        let req_b = DriverRequest {
            args: vec![
                "rustc".into(),
                "--crate-name".into(),
                "b".into(),
                "--edition=2021".into(),
                "--crate-type=lib".into(),
                "-Z".into(),
                "mir-opt-level=0".into(),
                "--extern".into(),
                format!("a={}", a_rmeta.display()),
                "-L".into(),
                format!("dependency={}", dir.display()),
                "-o".into(),
                b_rlib.to_string_lossy().into_owned(),
                b_rs.to_string_lossy().into_owned(),
            ],
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let r2 = run_one(req_b, &cache);
        assert!(r2.ok, "Downstream B compile failed: {r2:?}");

        // 3. Edit A's concrete body to `x + 99` and compile real liba.rlib with the SAME interface SVH
        fs::write(&a_rs, "pub fn add_one(x: i64) -> i64 { x + 99 }\n").unwrap();
        let req_a_rlib = DriverRequest {
            args: vec![
                "rustc".into(),
                "--crate-name".into(),
                "a".into(),
                "--edition=2021".into(),
                "--crate-type=lib".into(),
                "--emit=link".into(),
                "-o".into(),
                a_rlib.to_string_lossy().into_owned(),
                a_rs.to_string_lossy().into_owned(),
            ],
            env: svh_env,
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let r3 = run_one(req_a_rlib, &cache);
        assert!(r3.ok, "Action B (.rlib) failed: {r3:?}");

        // 4. Link binary C against CACHED libb.rlib + NEW liba.rlib (NEVER recompiling B!)
        // (In Bazel, link actions only mount `.rlib`s, not `.rmeta`s.)
        let _ = fs::remove_file(&a_rmeta);
        fs::write(
            &c_rs,
            "fn main() { assert_eq!(b::call_a(1), 100); }\n",
        )
        .unwrap();
        let req_c = DriverRequest {
            args: vec![
                "rustc".into(),
                "--crate-name".into(),
                "c".into(),
                "--edition=2021".into(),
                "--crate-type=bin".into(),
                "--extern".into(),
                format!("b={}", b_rlib.display()),
                "--extern".into(),
                format!("a={}", a_rlib.display()),
                "-L".into(),
                format!("dependency={}", dir.display()),
                "-o".into(),
                c_bin.to_string_lossy().into_owned(),
                c_rs.to_string_lossy().into_owned(),
            ],
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let r4 = run_one(req_c, &cache);
        assert!(r4.ok, "Link C failed (E0460 regression!): {r4:?}");

        // 5. Execute C and prove it ran the NEW `x + 99` body via cached B!
        let status = std::process::Command::new(&c_bin).status().unwrap();
        assert!(status.success(), "c_bin exited with {status}");
        assert_eq!(
            OVERRIDE_SVH.load(Ordering::SeqCst),
            0,
            "OVERRIDE_SVH must be reset to 0 after run_one"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_or_zero_svh_hex_fails_closed() {
        let _guard = DRIVER_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "brs_driver_bad_svh_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let lib_rs = dir.join("lib.rs");
        fs::write(&lib_rs, "pub fn ok() -> i64 { 1 }\n").unwrap();

        let cache = StubCache::default();
        for bad in ["", "   ", "0", "0x0", "0000000000000000", "not_hex", "123456789abcdef01"] {
            let req = DriverRequest {
                args: base_args(&dir, &lib_rs),
                env: BTreeMap::new(),
                cwd: dir.clone(),
                target_fns: Vec::new(),
                edited_files: Vec::new(),
                stub_siblings: false,
                query_graph: false,
                svh_hex: Some(bad.to_string()),
            };
            let resp = run_one(req, &cache);
            assert!(
                !resp.ok && resp.error.is_some(),
                "expected malformed svh_hex '{bad}' to fail closed: {resp:?}"
            );
            assert_eq!(OVERRIDE_SVH.load(Ordering::SeqCst), 0);
        }

        // Also fail closed when malformed value arrives via req.env["CARNAGE_SVH_HEX"].
        let mut bad_env = BTreeMap::new();
        bad_env.insert("CARNAGE_SVH_HEX".to_string(), "zzzz".to_string());
        let req_env = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: bad_env,
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: false,
            query_graph: false,
            svh_hex: None,
        };
        let resp_env = run_one(req_env, &cache);
        assert!(
            !resp_env.ok && resp_env.error.is_some(),
            "expected malformed CARNAGE_SVH_HEX env to fail closed: {resp_env:?}"
        );
        assert_eq!(OVERRIDE_SVH.load(Ordering::SeqCst), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn override_svh_resets_to_zero_after_request() {
        let _guard = DRIVER_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "brs_driver_svh_reset_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let lib_rs = dir.join("lib.rs");
        fs::write(&lib_rs, "pub fn ok() -> i64 { 42 }\n").unwrap();

        let cache = StubCache::default();
        let req = DriverRequest {
            args: base_args(&dir, &lib_rs),
            env: BTreeMap::new(),
            cwd: dir.clone(),
            target_fns: Vec::new(),
            edited_files: Vec::new(),
            stub_siblings: false,
            query_graph: false,
            svh_hex: Some("deadbeefcafebabe".to_string()),
        };
        let resp = run_one(req, &cache);
        assert!(resp.ok, "valid svh_hex request should succeed: {resp:?}");
        assert_eq!(
            OVERRIDE_SVH.load(Ordering::SeqCst),
            0,
            "SvhRestore drop guard must reset OVERRIDE_SVH to 0 after run_one"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
