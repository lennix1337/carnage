use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::callgraph::{CallGraph, SymbolIndex, impacted_crates_for_symbol_diff};
use crate::check::{CheckReport, run_cargo_check_with_capture, run_direct_rustc_check};
use crate::cranelift_cache::CraneliftCache;
use crate::driver_client::DriverClient;
use crate::gate::{GateDecision, evaluate_gate, fingerprint_source};
use crate::hot_runner::{HotRunner, find_item_fn_in_file};
use crate::workspace::WorkspaceState;

#[derive(Debug, Serialize, Deserialize)]
pub enum DaemonRequest {
    Check,
    CheckScoped { package: String },
    Test,
    TestScoped { package: String },
    Status,
    Shutdown,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TestReport {
    pub mode: String,
    pub elapsed_ms: f64,
    pub gate_ms: f64,
    pub rustc_ms: f64,
    pub cranelift_ms: f64,
    pub patch_ms: f64,
    pub run_ms: f64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub edited_crates: Vec<String>,
    pub changed_fns: Vec<String>,
    pub tests_run: Vec<String>,
    pub tests_passed: Vec<String>,
    pub tests_failed: Vec<String>,
    pub tests_skipped: Vec<String>,
    pub fallback_reason: Option<String>,
    pub ok: bool,
    pub exit_code: i32,
    pub stderr: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub uptime_secs: f64,
    pub edits_handled: u64,
    pub clif_cache_entries: usize,
    pub clif_cache_hits: u64,
    pub clif_cache_misses: u64,
    pub hot_runner_ready: bool,
    pub hot_runner_error: Option<String>,
    pub driver_ready: bool,
    pub rss_mb: f64,
    pub crates: usize,
    pub tracked_files: usize,
    #[serde(default)]
    pub binary_id: String,
}

/// Lightweight identity of the current `carnage` binary (`<len>:<mtime_secs>`) used by
/// `ensure_daemon` to auto-restart stale daemons after `cargo install`.
#[allow(clippy::disallowed_types)]
pub fn current_binary_id() -> String {
    let Ok(exe) = std::env::current_exe() else {
        return String::new();
    };
    let Ok(meta) = fs::metadata(exe) else {
        return String::new();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{}:{mtime}", meta.len())
}

#[derive(Debug, Serialize, Deserialize)]
pub enum DaemonResponse {
    Check(CheckReport),
    Test(TestReport),
    Status(DaemonStatus),
    Ack(String),
    Error(String),
}

pub fn socket_path(workspace_dir: &Path) -> PathBuf {
    let root = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
    let hash = blake3::hash(root.to_string_lossy().as_bytes()).to_hex();
    let short = &hash.as_str()[..16];
    std::env::temp_dir().join(format!("brs-{short}.sock"))
}

pub fn send_request(workspace_dir: &Path, req: &DaemonRequest) -> Result<DaemonResponse, String> {
    let sock = socket_path(workspace_dir);
    let mut stream =
        UnixStream::connect(&sock).map_err(|e| format!("connect {}: {e}", sock.display()))?;
    let line = serde_json::to_string(req).map_err(|e| format!("encode req: {e}"))?;
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("write req: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("read resp: {e}"))?;
    serde_json::from_str(&resp_line).map_err(|e| format!("decode resp: {e}"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(clippy::disallowed_types)]
struct FileStamp {
    mtime: SystemTime,
    len: u64,
}

struct ScanChanges {
    updated_fps: Vec<(PathBuf, String, crate::gate::FileFingerprint)>,
    edited_crates: Vec<String>,
    /// (qual_fn_name, file_path, new_body_hash)
    changed_fn_details: Vec<(String, PathBuf, String)>,
    /// (crate_name, libtest_path, callgraph_qualified)
    changed_tests: Vec<(String, String, String)>,
    fallback: Option<String>,
}

/// Compute the exact `libtest` filter path for a `#[test]` inside `path` of `cinfo`.
fn libtest_path_for_file(
    cinfo: Option<&crate::workspace::CrateInfo>,
    path: &Path,
    test_name: &str,
) -> String {
    let Some(cinfo) = cinfo else {
        return test_name.to_string();
    };
    let Some(src_dir) = cinfo.src_root.parent() else {
        return test_name.to_string();
    };
    let canon_src_dir = fs::canonicalize(src_dir).unwrap_or_else(|_| src_dir.to_path_buf());
    let Ok(rel) = path.strip_prefix(&canon_src_dir) else {
        return test_name.to_string();
    };
    if rel == Path::new("lib.rs") || rel == Path::new("main.rs") {
        return test_name.to_string();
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
    if parts.is_empty() {
        test_name.to_string()
    } else {
        format!("{}::{test_name}", parts.join("::"))
    }
}

fn read_stamp(p: &Path) -> Option<FileStamp> {
    let m = fs::metadata(p).ok()?;
    Some(FileStamp {
        mtime: m.modified().ok()?,
        len: m.len(),
    })
}

/// Parse standard Rust `libtest` stdout lines (`test <name> ... ok` / `FAILED`).
pub fn parse_libtest_output(stdout: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut run = Vec::new();
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("test ")
            && let Some((name, status)) = rest.rsplit_once(" ... ") {
                let name = name.trim().to_string();
                match status.trim() {
                    "ok" => {
                        run.push(name.clone());
                        passed.push(name);
                    }
                    "FAILED" => {
                        run.push(name.clone());
                        failed.push(name);
                    }
                    _ => {}
                }
            }
    }
    (run, passed, failed)
}

fn current_rss_mb() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if rc != 0 {
        return 0.0;
    }
    // On macOS ru_maxrss is in bytes; on Linux it's in kilobytes.
    if cfg!(target_os = "macos") {
        (usage.ru_maxrss as f64) / (1024.0 * 1024.0)
    } else {
        (usage.ru_maxrss as f64) / 1024.0
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TestBaselineState {
    /// No full workspace test pass has been recorded since daemon start or a full check fallback.
    #[default]
    Unverified,
    /// The last test run failed; cannot return `daemon-no-change` until all failures pass.
    Failed,
    /// A full workspace test pass was recorded and all subsequent edits have been verified.
    Verified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoChangeTestAction {
    ReuseGreen,
    ScopedPending,
    FullWorkspace(&'static str),
}

/// Pure, fail-closed state machine tracking whether `carnage test` may skip or scope execution.
#[derive(Debug, Clone, Default)]
pub struct TestSession {
    pub baseline: TestBaselineState,
    pub failed_tests: std::collections::BTreeSet<String>,
    pub pending_test_crates: Vec<String>,
}

impl TestSession {
    pub fn mark_check_crates(&mut self, crates: &[String]) {
        for c in crates {
            if !self.pending_test_crates.contains(c) {
                self.pending_test_crates.push(c.clone());
            }
        }
    }

    pub fn mark_full_check_fallback(&mut self) {
        self.baseline = TestBaselineState::Unverified;
        self.pending_test_crates.clear();
    }

    pub fn no_change_action(&self) -> NoChangeTestAction {
        match self.baseline {
            TestBaselineState::Unverified => {
                NoChangeTestAction::FullWorkspace("initial test baseline not verified")
            }
            TestBaselineState::Failed => {
                NoChangeTestAction::FullWorkspace("previous test run failed")
            }
            TestBaselineState::Verified => {
                if !self.failed_tests.is_empty() {
                    NoChangeTestAction::FullWorkspace("previous test failures still open")
                } else if !self.pending_test_crates.is_empty() {
                    NoChangeTestAction::ScopedPending
                } else {
                    NoChangeTestAction::ReuseGreen
                }
            }
        }
    }

    pub fn can_hot_patch(&self) -> bool {
        if !self.pending_test_crates.is_empty() {
            return false;
        }
        match self.baseline {
            TestBaselineState::Verified => true,
            TestBaselineState::Failed => !self.failed_tests.is_empty(),
            TestBaselineState::Unverified => false,
        }
    }

    pub fn can_test_only(&self) -> bool {
        self.baseline == TestBaselineState::Verified
            && self.failed_tests.is_empty()
            && self.pending_test_crates.is_empty()
    }

    pub fn record_full_test(&mut self, ok: bool, scoped_crates: &[String], failed: &[String]) {
        if ok {
            if scoped_crates.is_empty() {
                self.baseline = TestBaselineState::Verified;
                self.failed_tests.clear();
                self.pending_test_crates.clear();
            } else {
                self.pending_test_crates
                    .retain(|c| !scoped_crates.contains(c));
            }
        } else {
            self.baseline = TestBaselineState::Failed;
            for f in failed {
                self.failed_tests.insert(f.clone());
            }
        }
    }

    pub fn record_hot_patch_test(&mut self, ok: bool, passed: &[String], failed: &[String]) {
        for p in passed {
            self.failed_tests.remove(p);
        }
        for f in failed {
            self.failed_tests.insert(f.clone());
        }
        if !ok {
            self.baseline = TestBaselineState::Failed;
        } else if self.baseline == TestBaselineState::Failed && self.failed_tests.is_empty() {
            self.baseline = TestBaselineState::Verified;
        }
    }
}

struct ResidentWorker {
    root: PathBuf,
    started_at: Instant,
    state: WorkspaceState,
    stamps: BTreeMap<PathBuf, FileStamp>,
    callgraph: CallGraph,
    /// Exported symbol hashes + reverse crate refs for Salsa-style early cutoff on signature edits.
    symbols: SymbolIndex,
    clif: CraneliftCache,
    hot_runner: Option<HotRunner>,
    hot_runner_error: Option<String>,
    hot_runner_rx: Option<std::sync::mpsc::Receiver<Result<HotRunner, String>>>,
    driver: Option<DriverClient>,
    edits_handled: u64,
    /// Fail-closed test baseline and failure tracker.
    test_session: TestSession,
    active_test_package: Option<String>,
}

impl ResidentWorker {
    fn new(workspace_dir: &Path) -> Result<Self, String> {
        let root = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
        let scratch_dir = root.join(".carnage").join("scratch");
        fs::create_dir_all(&scratch_dir).map_err(|e| format!("create .carnage: {e}"))?;

        // Ensure baseline workspace is compiled once with RUSTC_WORKSPACE_WRAPPER capture
        let (ok, stderr) = run_cargo_check_with_capture(&root)?;
        if !ok {
            return Err(format!("initial cargo check failed:\n{stderr}"));
        }

        let state = WorkspaceState::discover(&root)?;
        state.save()?;
        let stamps = collect_stamps(&state);
        let callgraph = CallGraph::build(&state);
        let symbols = SymbolIndex::build(&state);
        let clif = CraneliftCache::new()?;
        let driver = DriverClient::spawn(&scratch_dir);

        let mut worker = Self {
            root,
            started_at: Instant::now(),
            state,
            stamps,
            callgraph,
            symbols,
            clif,
            hot_runner: None,
            hot_runner_error: None,
            hot_runner_rx: None,
            driver,
            edits_handled: 0,
            test_session: TestSession::default(),
            active_test_package: None,
        };
        worker.enrich_callgraph_from_driver();
        Ok(worker)
    }

    /// Enrich `self.callgraph` with compiler-resolved edges from `carnage-driver` for every
    /// compatible nightly crate. Fails open silently on any driver error.
    fn enrich_callgraph_from_driver(&mut self) {
        let Some(drv) = self.driver.as_mut() else {
            return;
        };
        let scratch_dir = self.root.join(".carnage").join("scratch");
        let _ = fs::create_dir_all(&scratch_dir);
        for (crate_name, cinfo) in &self.state.crates {
            let Some(cap) = self.state.captured_rustc_for(cinfo) else {
                continue;
            };
            if !DriverClient::is_compatible(cap) {
                continue;
            }
            if let Ok(resp) = drv.query_crate_graph(cap, &cinfo.lib_name, &scratch_dir)
                && resp.ok
                && !resp.call_edges.is_empty()
            {
                self.callgraph
                    .merge_driver_edges(crate_name, &resp.call_edges);
            }
        }
    }

    /// Spawn a background thread to compile & load `HotRunner` without blocking daemon startup.
    fn start_hot_runner_build(&mut self) {
        let state_clone = self.state.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.hot_runner_rx = Some(rx);
        std::thread::spawn(move || {
            let res = HotRunner::build_and_load(&state_clone);
            let _ = tx.send(res);
        });
    }

    /// Non-blocking poll for background `HotRunner` build completion.
    fn poll_hot_runner(&mut self) {
        if let Some(rx) = &self.hot_runner_rx {
            match rx.try_recv() {
                Ok(Ok(hr)) => {
                    eprintln!(
                        "carnage daemon: hot_runner ready (patchable={}, tests={})",
                        hr.patchable_fns.len(),
                        hr.registered_tests.len()
                    );
                    self.hot_runner = Some(hr);
                    self.hot_runner_error = None;
                    self.hot_runner_rx = None;
                }
                Ok(Err(e)) => {
                    eprintln!("carnage daemon: hot_runner disabled: {e}");
                    self.hot_runner = None;
                    self.hot_runner_error = Some(e);
                    self.hot_runner_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.hot_runner_rx = None;
                }
            }
        }
    }

    /// Wait for an in-flight background `HotRunner` build to finish (used once after
    /// verifying the initial test baseline so the very next edit hits the 48 ms fast path).
    fn wait_hot_runner(&mut self) {
        if let Some(rx) = self.hot_runner_rx.take() {
            match rx.recv() {
                Ok(Ok(hr)) => {
                    eprintln!(
                        "carnage daemon: hot_runner ready (patchable={}, tests={})",
                        hr.patchable_fns.len(),
                        hr.registered_tests.len()
                    );
                    self.hot_runner = Some(hr);
                    self.hot_runner_error = None;
                }
                Ok(Err(e)) => {
                    eprintln!("carnage daemon: hot_runner disabled: {e}");
                    self.hot_runner = None;
                    self.hot_runner_error = Some(e);
                }
                Err(_) => {}
            }
        }
    }

    fn refresh_full(&mut self) -> Result<(), String> {
        let state = WorkspaceState::discover(&self.root)?;
        state.save()?;
        self.stamps = collect_stamps(&state);
        self.callgraph = CallGraph::build(&state);
        self.symbols = SymbolIndex::build(&state);
        self.hot_runner = None;
        self.hot_runner_error = None;
        self.state = state;
        self.enrich_callgraph_from_driver();
        self.start_hot_runner_build();
        Ok(())
    }

    /// Scan ONLY files whose mtime/len changed since last check, then run T1 gate.
    fn scan_changes(&self) -> Result<ScanChanges, String> {
        let mut updated_fps = Vec::new();
        let mut edited_crates = Vec::new();
        // (qual_fn_name, file_path, new_body_hash)
        let mut changed_fn_details = Vec::new();
        // (crate_name, libtest_path, callgraph_qualified)
        let mut changed_tests = Vec::new();

        for (path, crate_name) in &self.state.file_to_crate {
            let Some(new_stamp) = read_stamp(path) else {
                return Ok(ScanChanges {
                    updated_fps: Vec::new(),
                    edited_crates: Vec::new(),
                    changed_fn_details: Vec::new(),
                    changed_tests: Vec::new(),
                    fallback: Some(format!("file missing: {}", path.display())),
                });
            };
            if self.stamps.get(path) == Some(&new_stamp) {
                continue;
            }
            let src = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
            let curr_fp = match fingerprint_source(&src) {
                Ok(fp) => fp,
                Err(e) => {
                    return Ok(ScanChanges {
                        updated_fps: Vec::new(),
                        edited_crates: Vec::new(),
                        changed_fn_details: Vec::new(),
                        changed_tests: Vec::new(),
                        fallback: Some(format!("parse error in {}: {e}", path.display())),
                    });
                }
            };
            let Some(prev_fp) = self.state.fingerprints.get(path) else {
                return Ok(ScanChanges {
                    updated_fps: Vec::new(),
                    edited_crates: Vec::new(),
                    changed_fn_details: Vec::new(),
                    changed_tests: Vec::new(),
                    fallback: Some("missing fingerprint".into()),
                });
            };
            match evaluate_gate(prev_fp, &curr_fp) {
                GateDecision::NoChange => {
                    updated_fps.push((path.clone(), crate_name.clone(), curr_fp));
                }
                GateDecision::BodyOnly { changed_fns } => {
                    if !edited_crates.contains(crate_name) {
                        edited_crates.push(crate_name.clone());
                    }
                    for f in changed_fns {
                        let qual = format!("{crate_name}::{f}");
                        let body_hash = curr_fp
                            .private_bodies
                            .get(&f)
                            .cloned()
                            .unwrap_or_default();
                        changed_fn_details.push((qual, path.clone(), body_hash));
                    }
                    updated_fps.push((path.clone(), crate_name.clone(), curr_fp));
                }
                GateDecision::TestOnly {
                    changed_tests: tests,
                } => {
                    if !edited_crates.contains(crate_name) {
                        edited_crates.push(crate_name.clone());
                    }
                    let cinfo = self.state.crates.get(crate_name);
                    for t in tests {
                        let libtest_path = libtest_path_for_file(cinfo, path, &t);
                        let cg_qual = format!("{crate_name}::{t}");
                        changed_tests.push((crate_name.clone(), libtest_path, cg_qual));
                    }
                    updated_fps.push((path.clone(), crate_name.clone(), curr_fp));
                }
                GateDecision::Fallback { reason } => {
                    return Ok(ScanChanges {
                        updated_fps: Vec::new(),
                        edited_crates: Vec::new(),
                        changed_fn_details: Vec::new(),
                        changed_tests: Vec::new(),
                        fallback: Some(reason),
                    });
                }
            }
        }
        Ok(ScanChanges {
            updated_fps,
            edited_crates,
            changed_fn_details,
            changed_tests,
            fallback: None,
        })
    }

    fn handle_check(&mut self) -> Result<CheckReport, String> {
        let total_t0 = Instant::now();
        let gate_t0 = Instant::now();
        let ScanChanges {
            updated_fps,
            edited_crates,
            changed_fn_details,
            changed_tests,
            fallback,
        } = self.scan_changes()?;
        let gate_ms = gate_t0.elapsed().as_secs_f64() * 1000.0;
        let is_test_only = !changed_tests.is_empty() && changed_fn_details.is_empty();

        if let Some(reason) = fallback {
            // Salsa-style early cutoff (credit: https://salsa-rs.github.io/salsa/):
            // if only exported symbol signatures changed and a strict subset of downstream
            // crates reference them, run scoped `cargo check -p ...` instead of `--workspace`.
            let new_symbols = SymbolIndex::build(&self.state);
            let impacted = impacted_crates_for_symbol_diff(&self.symbols, &new_symbols);
            let mut scoped: Vec<String> = edited_crates.clone();
            for c in impacted {
                if !scoped.contains(&c) {
                    scoped.push(c);
                }
            }
            if !scoped.is_empty() && scoped.len() < self.state.crates.len() {
                let rustc_t0 = Instant::now();
                let (ok, stderr, mode) = if scoped.len() == 1
                    && let Some(cinfo) = self.state.crates.get(&scoped[0])
                    && self.state.captured_rustc_for(cinfo).is_some()
                {
                    // Single-crate signature edit with zero impacted downstream crates:
                    // bypass Cargo completely and run direct `rustc --emit=metadata` to scratch/.
                    let scratch_dir = self.root.join(".carnage").join("scratch");
                    let _ = fs::create_dir_all(&scratch_dir);
                    let (ok, stderr) = run_direct_rustc_check(&self.state, cinfo, &scratch_dir)?;
                    (ok, stderr, "daemon-symbol-direct")
                } else {
                    let mut cmd = Command::new("cargo");
                    cmd.args(["check", "--keep-going"]);
                    for c in &scoped {
                        cmd.args(["-p", c]);
                    }
                    for flag in crate::check::cargo_lock_offline_flags(&self.root) {
                        cmd.arg(flag);
                    }
                    let out = cmd
                        .current_dir(&self.root)
                        .output()
                        .map_err(|e| format!("scoped cargo check: {e}"))?;
                    (
                        out.status.success(),
                        String::from_utf8_lossy(&out.stderr).into_owned(),
                        "daemon-symbol-scoped",
                    )
                };
                let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;
                if ok {
                    self.symbols = new_symbols;
                    self.stamps = collect_stamps(&self.state);
                    self.test_session.mark_check_crates(&scoped);
                }
                let skipped_rdeps: Vec<String> = self
                    .state
                    .crates
                    .keys()
                    .filter(|k| !scoped.contains(k))
                    .cloned()
                    .collect();
                return Ok(CheckReport {
                    mode: mode.into(),
                    elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                    gate_ms,
                    rustc_ms,
                    edited_crates: scoped,
                    skipped_rdeps,
                    changed_fns: Vec::new(),
                    fallback_reason: Some(reason),
                    ok,
                    stderr,
                });
            }

            let rustc_t0 = Instant::now();
            let (ok, stderr) = run_cargo_check_with_capture(&self.root)?;
            let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;
            if ok {
                self.refresh_full()?;
                self.test_session.mark_full_check_fallback();
            }
            return Ok(CheckReport {
                mode: "fallback-full".into(),
                elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                gate_ms,
                rustc_ms,
                edited_crates: Vec::new(),
                skipped_rdeps: Vec::new(),
                changed_fns: Vec::new(),
                fallback_reason: Some(reason),
                ok,
                stderr,
            });
        }

        if edited_crates.is_empty() {
            for (p, _, fp) in updated_fps {
                if let Some(st) = read_stamp(&p) {
                    self.stamps.insert(p.clone(), st);
                }
                self.state.fingerprints.insert(p, fp);
            }
            return Ok(CheckReport {
                mode: "daemon-no-change".into(),
                elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                gate_ms,
                rustc_ms: 0.0,
                edited_crates,
                skipped_rdeps: Vec::new(),
                changed_fns: Vec::new(),
                fallback_reason: None,
                ok: true,
                stderr: String::new(),
            });
        }

        let rustc_t0 = Instant::now();
        let scratch_dir = self.root.join(".carnage").join("scratch");
        fs::create_dir_all(&scratch_dir).map_err(|e| format!("scratch dir: {e}"))?;

        let mut skipped_rdeps = Vec::new();
        let mut used_driver = false;
        for cname in &edited_crates {
            let cinfo = self
                .state
                .crates
                .get(cname)
                .cloned()
                .ok_or_else(|| format!("unknown crate {cname}"))?;
            for rdep in self.state.transitive_rdeps(cname) {
                if !edited_crates.contains(&rdep) && !skipped_rdeps.contains(&rdep) {
                    skipped_rdeps.push(rdep);
                }
            }
            let crate_fns: Vec<String> = changed_fn_details
                .iter()
                .filter_map(|(q, _, _)| q.strip_prefix(&format!("{cname}::")).map(str::to_string))
                .collect();
            let crate_files: Vec<PathBuf> = updated_fps
                .iter()
                .filter(|(_, c, _)| c == cname)
                .map(|(p, _, _)| p.clone())
                .collect();

            let (ok, stderr) = self.check_single_crate(
                &cinfo,
                &scratch_dir,
                &crate_fns,
                &crate_files,
                &mut used_driver,
            )?;
            if !ok {
                let mut report_fns: Vec<String> =
                    changed_fn_details.into_iter().map(|(q, _, _)| q).collect();
                report_fns.extend(changed_tests.into_iter().map(|(_, _, q)| q));
                return Ok(CheckReport {
                    mode: if is_test_only {
                        "daemon-test-only-error".into()
                    } else if used_driver {
                        "daemon-driver-error".into()
                    } else {
                        "daemon-body-only-error".into()
                    },
                    elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                    gate_ms,
                    rustc_ms: rustc_t0.elapsed().as_secs_f64() * 1000.0,
                    edited_crates,
                    skipped_rdeps,
                    changed_fns: report_fns,
                    fallback_reason: None,
                    ok: false,
                    stderr,
                });
            }
        }
        let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;

        for (p, _, fp) in updated_fps {
            if let Some(st) = read_stamp(&p) {
                self.stamps.insert(p.clone(), st);
            }
            self.state.fingerprints.insert(p, fp);
        }
        self.edits_handled += 1;
        self.test_session.mark_check_crates(&edited_crates);

        let mut report_fns: Vec<String> =
            changed_fn_details.into_iter().map(|(q, _, _)| q).collect();
        report_fns.extend(changed_tests.into_iter().map(|(_, _, q)| q));

        Ok(CheckReport {
            mode: if is_test_only {
                "daemon-test-only".into()
            } else if used_driver {
                "daemon-driver-targeted".into()
            } else {
                "daemon-body-only".into()
            },
            elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            gate_ms,
            rustc_ms,
            edited_crates,
            skipped_rdeps,
            changed_fns: report_fns,
            fallback_reason: None,
            ok: true,
            stderr: String::new(),
        })
    }

    fn handle_test(&mut self, pkg_filter: Option<&str>) -> Result<TestReport, String> {
        self.active_test_package = pkg_filter.map(str::to_string);
        let total_t0 = Instant::now();
        let gate_t0 = Instant::now();
        let ScanChanges {
            updated_fps,
            edited_crates,
            changed_fn_details,
            changed_tests,
            fallback,
        } = self.scan_changes()?;
        let gate_ms = gate_t0.elapsed().as_secs_f64() * 1000.0;

        if let Some(reason) = fallback {
            return self.full_cargo_test(reason, &[], true, total_t0, gate_ms);
        }

        if !changed_tests.is_empty() && !changed_fn_details.is_empty() {
            return self.full_cargo_test(
                "both production and test bodies changed".into(),
                &[],
                true,
                total_t0,
                gate_ms,
            );
        }

        if !changed_tests.is_empty() {
            if !self.test_session.can_test_only() {
                let reason = match self.test_session.baseline {
                    TestBaselineState::Unverified => "initial test baseline not verified",
                    TestBaselineState::Failed => "previous test run failed",
                    TestBaselineState::Verified => {
                        if !self.test_session.failed_tests.is_empty() {
                            "previous test failures still open"
                        } else {
                            "untested check edits pending"
                        }
                    }
                };
                let rep =
                    self.full_cargo_test(reason.into(), &[], true, total_t0, gate_ms)?;
                if rep.ok {
                    self.wait_hot_runner();
                }
                return Ok(rep);
            }
            return self.run_test_only(
                updated_fps,
                edited_crates,
                changed_tests,
                total_t0,
                gate_ms,
            );
        }

        if edited_crates.is_empty() {
            match self.test_session.no_change_action() {
                NoChangeTestAction::FullWorkspace(reason) => {
                    let rep = self.full_cargo_test(reason.into(), &[], false, total_t0, gate_ms)?;
                    if rep.ok {
                        self.wait_hot_runner();
                    }
                    return Ok(rep);
                }
                NoChangeTestAction::ScopedPending => {
                    let mut scoped = std::mem::take(&mut self.test_session.pending_test_crates);
                    for cname in scoped.clone() {
                        for rdep in self.state.transitive_rdeps(&cname) {
                            if !scoped.contains(&rdep) {
                                scoped.push(rdep);
                            }
                        }
                    }
                    return self.full_cargo_test(
                        "untested check edits pending".into(),
                        &scoped,
                        true,
                        total_t0,
                        gate_ms,
                    );
                }
                NoChangeTestAction::ReuseGreen => {
                    return Ok(TestReport {
                        mode: "daemon-no-change".into(),
                        elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                        gate_ms,
                        rustc_ms: 0.0,
                        cranelift_ms: 0.0,
                        patch_ms: 0.0,
                        run_ms: 0.0,
                        cache_hits: self.clif.hits,
                        cache_misses: self.clif.misses,
                        edited_crates,
                        changed_fns: Vec::new(),
                        tests_run: Vec::new(),
                        tests_passed: Vec::new(),
                        tests_failed: Vec::new(),
                        tests_skipped: self
                            .callgraph
                            .tests
                            .iter()
                            .map(|t| t.qualified.clone())
                            .collect(),
                        fallback_reason: None,
                        ok: true,
                        exit_code: 0,
                        stderr: String::new(),
                    });
                }
            }
        }

        if !self.test_session.can_hot_patch() {
            let rep = self.full_cargo_test(
                "initial test baseline not verified".into(),
                &[],
                true,
                total_t0,
                gate_ms,
            )?;
            if rep.ok {
                self.wait_hot_runner();
            }
            return Ok(rep);
        }

        // Step 1: Real rustc --emit=metadata (or resident carnage-driver) type/borrow check on ONLY the edited crate(s).
        let rustc_t0 = Instant::now();
        let scratch_dir = self.root.join(".carnage").join("scratch");
        fs::create_dir_all(&scratch_dir).map_err(|e| format!("scratch dir: {e}"))?;
        let changed_fn_names: Vec<String> =
            changed_fn_details.iter().map(|(q, _, _)| q.clone()).collect();
        let mut used_driver = false;

        for cname in &edited_crates {
            let cinfo = self
                .state
                .crates
                .get(cname)
                .cloned()
                .ok_or_else(|| format!("unknown crate {cname}"))?;
            let crate_fns: Vec<String> = changed_fn_details
                .iter()
                .filter_map(|(q, _, _)| q.strip_prefix(&format!("{cname}::")).map(str::to_string))
                .collect();
            let crate_files: Vec<PathBuf> = updated_fps
                .iter()
                .filter(|(_, c, _)| c == cname)
                .map(|(p, _, _)| p.clone())
                .collect();
            let (ok, stderr) = self.check_single_crate(
                &cinfo,
                &scratch_dir,
                &crate_fns,
                &crate_files,
                &mut used_driver,
            )?;
            if !ok {
                return Ok(TestReport {
                    mode: if used_driver {
                        "daemon-driver-error".into()
                    } else {
                        "daemon-rustc-error".into()
                    },
                    elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                    gate_ms,
                    rustc_ms: rustc_t0.elapsed().as_secs_f64() * 1000.0,
                    cranelift_ms: 0.0,
                    patch_ms: 0.0,
                    run_ms: 0.0,
                    cache_hits: self.clif.hits,
                    cache_misses: self.clif.misses,
                    edited_crates,
                    changed_fns: changed_fn_names,
                    tests_run: Vec::new(),
                    tests_passed: Vec::new(),
                    tests_failed: Vec::new(),
                    tests_skipped: Vec::new(),
                    fallback_reason: None,
                    ok: false,
                    exit_code: 101,
                    stderr,
                });
            }
        }
        let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;

        // Step 2: Check if all changed functions are patchable and any open failures are registered.
        let can_hot_patch = self.hot_runner.as_ref().is_some_and(|hr| {
            changed_fn_details
                .iter()
                .all(|(q, _, _)| hr.patchable_fns.contains(q))
                && self
                    .test_session
                    .failed_tests
                    .iter()
                    .all(|t| hr.registered_tests.contains(t))
        });

        if can_hot_patch {
            let clif_t0 = Instant::now();
            let mut compiled_patches = Vec::new();
            let mut clif_ok = true;
            for (qual, path, body_hash) in &changed_fn_details {
                // Tier 1 (0.41 ms): in-process Cranelift scalar JIT.
                let tier1 = find_item_fn_in_file(path, qual)
                    .and_then(|item_fn| self.clif.compile_or_get(qual, body_hash, &item_fn))
                    .map(|o| o.entry.ptr);
                let ptr_res = match tier1 {
                    Ok(ptr) => Ok(ptr),
                    Err(_) => {
                        // Tier 2 (Path B): real rustc / rustc_codegen_cranelift single-crate dylib.
                        let cname = self
                            .state
                            .file_to_crate
                            .get(path)
                            .cloned()
                            .unwrap_or_default();
                        self.hot_runner
                            .as_mut()
                            .ok_or_else(|| "hot_runner unavailable".to_string())
                            .and_then(|hr| hr.compile_rustc_patch(&self.state, &cname, qual))
                    }
                };
                match ptr_res {
                    Ok(ptr) => compiled_patches.push((qual.clone(), ptr)),
                    Err(_) => {
                        clif_ok = false;
                        break;
                    }
                }
            }
            let cranelift_ms = clif_t0.elapsed().as_secs_f64() * 1000.0;

            if clif_ok {
                let patch_t0 = Instant::now();
                let hr = self.hot_runner.as_ref().unwrap();
                for (qual, ptr) in &compiled_patches {
                    hr.patch(qual, *ptr)?;
                }
                let patch_ms = patch_t0.elapsed().as_secs_f64() * 1000.0;

                // Step 3: Call-graph-scoped test execution in warm runner (plus any prior failures).
                // Fail closed for bin files (`main.rs` or `src/bin/*`) inside mixed lib+bin crates:
        // `--lib` would skip bin tests and could false-green if lib.rs defines a same-named test.
        for (path, cname, _) in &updated_fps {
            if let Some(cinfo) = self.state.crates.get(cname)
                && !cinfo.is_bin_only
            {
                let rel = path.strip_prefix(&cinfo.manifest_dir).unwrap_or(path);
                let is_bin_file = rel.file_name().and_then(|s| s.to_str()) == Some("main.rs")
                    || rel.components().any(|c| c.as_os_str() == "bin");
                if is_bin_file {
                    return self.full_cargo_test(
                        "test-only edit in bin target of mixed lib+bin crate".into(),
                        &[],
                        true,
                        total_t0,
                        gate_ms,
                    );
                }
            }
        }

        let run_t0 = Instant::now();
                let plan = self.callgraph.impacted_tests(&changed_fn_names);
                let mut tests_to_run: Vec<String> = plan
                    .impacted_tests
                    .iter()
                    .map(|t| t.qualified.clone())
                    .collect();
                for failed_test in &self.test_session.failed_tests {
                    if !tests_to_run.contains(failed_test) {
                        tests_to_run.push(failed_test.clone());
                    }
                }
                let mut tests_run = Vec::new();
                let mut tests_passed = Vec::new();
                let mut tests_failed = Vec::new();
                let tests_skipped: Vec<String> = plan
                    .skipped_tests
                    .iter()
                    .filter(|t| !tests_to_run.contains(&t.qualified))
                    .map(|t| t.qualified.clone())
                    .collect();

                for qualified in &tests_to_run {
                    if !hr.registered_tests.contains(qualified) {
                        continue;
                    }
                    tests_run.push(qualified.clone());
                    match hr.run_test(qualified)? {
                        true => tests_passed.push(qualified.clone()),
                        false => tests_failed.push(qualified.clone()),
                    }
                }
                let run_ms = run_t0.elapsed().as_secs_f64() * 1000.0;
                let ok = tests_failed.is_empty();

                // Update stamps/fingerprints so subsequent edits diff cleanly
                for (p, _, fp) in updated_fps {
                    if let Some(st) = read_stamp(&p) {
                        self.stamps.insert(p.clone(), st);
                    }
                    self.state.fingerprints.insert(p, fp);
                }
                self.edits_handled += 1;
                self.test_session
                    .record_hot_patch_test(ok, &tests_passed, &tests_failed);

                return Ok(TestReport {
                    mode: "daemon-hot-patch".into(),
                    elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                    gate_ms,
                    rustc_ms,
                    cranelift_ms,
                    patch_ms,
                    run_ms,
                    cache_hits: self.clif.hits,
                    cache_misses: self.clif.misses,
                    edited_crates,
                    changed_fns: changed_fn_names,
                    tests_run,
                    tests_passed,
                    tests_failed,
                    tests_skipped,
                    fallback_reason: None,
                    ok,
                    exit_code: if ok { 0 } else { 101 },
                    stderr: String::new(),
                });
            }
        }

        // Path B: Categorical symbol-scoped test fallback (Salsa-style early cutoff for `test`):
        // 1. Always include `edited_crates` (fail-fast local tests first).
        // 2. Add ONLY downstream crates that have at least one call-graph-impacted test
        //    (skipping unaffected transitive rdeps).
        let plan = self.callgraph.impacted_tests(&changed_fn_names);
        let mut scoped = edited_crates.clone();
        for pending in &self.test_session.pending_test_crates {
            if !scoped.contains(pending) {
                scoped.push(pending.clone());
            }
            for rdep in self.state.transitive_rdeps(pending) {
                if !scoped.contains(&rdep) {
                    scoped.push(rdep);
                }
            }
        }
        for t in &plan.impacted_tests {
            if !scoped.contains(&t.crate_name) {
                scoped.push(t.crate_name.clone());
            }
        }
        // Fail-fast: if there are downstream crates too, run `edited_crates` first (~1-2s)
        // so local test failures report immediately without compiling/linking rdeps.
        if scoped.len() > edited_crates.len() {
            let local_res = self.full_cargo_test(
                "fn body outside cranelift fast-path; fail-fast local crate test".into(),
                &edited_crates,
                true,
                total_t0,
                gate_ms,
            )?;
            if !local_res.ok {
                return Ok(local_res);
            }
        }
        self.full_cargo_test(
            "fn body outside cranelift fast-path; ran symbol-scoped cargo test".into(),
            &scoped,
            true,
            total_t0,
            gate_ms,
        )
    }

    fn run_test_only(
        &mut self,
        updated_fps: Vec<(PathBuf, String, crate::gate::FileFingerprint)>,
        edited_crates: Vec<String>,
        changed_tests: Vec<(String, String, String)>,
        total_t0: Instant,
        gate_ms: f64,
    ) -> Result<TestReport, String> {
        // Fail closed for bin files (`main.rs` or `src/bin/*`) inside mixed lib+bin crates:
        // `--lib` would skip bin tests and could false-green if lib.rs defines a same-named test.
        for (path, cname, _) in &updated_fps {
            if let Some(cinfo) = self.state.crates.get(cname)
                && !cinfo.is_bin_only
            {
                let rel = path.strip_prefix(&cinfo.manifest_dir).unwrap_or(path);
                let is_bin_file = rel.file_name().and_then(|s| s.to_str()) == Some("main.rs")
                    || rel.components().any(|c| c.as_os_str() == "bin");
                if is_bin_file {
                    return self.full_cargo_test(
                        "test-only edit in bin target of mixed lib+bin crate".into(),
                        &[],
                        true,
                        total_t0,
                        gate_ms,
                    );
                }
            }
        }

        let run_t0 = Instant::now();
        let mut by_crate: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut changed_cg_quals = std::collections::BTreeSet::new();
        let mut changed_names = Vec::new();
        for (cname, libtest_path, cg_qual) in &changed_tests {
            by_crate
                .entry(cname.clone())
                .or_default()
                .push(libtest_path.clone());
            changed_cg_quals.insert(cg_qual.clone());
            changed_names.push(cg_qual.clone());
        }

        let mut tests_run = Vec::new();
        let mut tests_passed = Vec::new();
        let mut tests_failed = Vec::new();
        let mut combined_out = Vec::new();
        let mut all_ok = true;
        let mut exit_code = 0;

        for (cname, libtest_paths) in &by_crate {
            let mut cmd = Command::new("cargo");
            cmd.arg("test").args(["-p", cname]);
            if self
                .state
                .crates
                .get(cname)
                .is_some_and(|c| c.is_bin_only)
            {
                cmd.arg("--bins");
            } else {
                cmd.arg("--lib");
            }
            for flag in crate::check::cargo_lock_offline_flags(&self.root) {
                cmd.arg(flag);
            }
            cmd.arg("--").arg("--exact");
            for p in libtest_paths {
                cmd.arg(p);
            }
            let out = cmd
                .current_dir(&self.root)
                .output()
                .map_err(|e| format!("cargo test (test-only): {e}"))?;
            let ok = out.status.success();
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            let stderr_raw = String::from_utf8_lossy(&out.stderr).into_owned();
            let (run, passed, failed) = parse_libtest_output(&stdout);

            // Fail closed if `libtest` exited 0 while executing fewer tests than edited
            // (e.g., `#[path = ...]` module layout mismatch).
            if ok && run.len() < libtest_paths.len() {
                return self.full_cargo_test(
                    "test-only filter matched fewer tests than edited".into(),
                    &[],
                    true,
                    total_t0,
                    gate_ms,
                );
            }

            if !ok {
                all_ok = false;
                exit_code = out.status.code().unwrap_or(101);
            }
            tests_run.extend(run);
            tests_passed.extend(passed);
            tests_failed.extend(failed);
            if !stdout.is_empty() {
                combined_out.push(stdout);
            }
            if !stderr_raw.is_empty() {
                combined_out.push(stderr_raw);
            }
        }

        let run_ms = run_t0.elapsed().as_secs_f64() * 1000.0;
        let tests_skipped: Vec<String> = self
            .callgraph
            .tests
            .iter()
            .filter(|t| !changed_cg_quals.contains(&t.qualified))
            .map(|t| t.qualified.clone())
            .collect();

        if all_ok || !tests_failed.is_empty() {
            for (p, _, fp) in updated_fps {
                if let Some(st) = read_stamp(&p) {
                    self.stamps.insert(p.clone(), st);
                }
                self.state.fingerprints.insert(p, fp);
            }
            self.edits_handled += 1;
        }
        self.test_session
            .record_hot_patch_test(all_ok, &tests_passed, &tests_failed);

        Ok(TestReport {
            mode: "daemon-test-only".into(),
            elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            gate_ms,
            rustc_ms: 0.0,
            cranelift_ms: 0.0,
            patch_ms: 0.0,
            run_ms,
            cache_hits: self.clif.hits,
            cache_misses: self.clif.misses,
            edited_crates,
            changed_fns: changed_names,
            tests_run,
            tests_passed,
            tests_failed,
            tests_skipped,
            fallback_reason: None,
            ok: all_ok,
            exit_code,
            stderr: combined_out.join("\n"),
        })
    }

    fn full_cargo_test(
        &mut self,
        reason: String,
        scoped_crates: &[String],
        refresh_state: bool,
        total_t0: Instant,
        gate_ms: f64,
    ) -> Result<TestReport, String> {
        let rustc_t0 = Instant::now();
        let mut cmd = Command::new("cargo");
        cmd.arg("test");
        if let Some(pkg) = &self.active_test_package {
            cmd.args(["-p", pkg]);
            if self
                .state
                .crates
                .get(pkg)
                .is_some_and(|info| !info.is_bin_only)
            {
                cmd.arg("--lib");
            }
        } else if scoped_crates.is_empty() {
            cmd.arg("--workspace");
        } else {
            let all_have_lib = scoped_crates.iter().all(|c| {
                self.state
                    .crates
                    .get(c)
                    .is_some_and(|info| !info.is_bin_only)
            });
            for c in scoped_crates {
                cmd.args(["-p", c]);
            }
            if all_have_lib {
                cmd.arg("--lib");
            }
        }
        for flag in crate::check::cargo_lock_offline_flags(&self.root) {
            cmd.arg(flag);
        }
        let out = cmd
            .current_dir(&self.root)
            .output()
            .map_err(|e| format!("cargo test: {e}"))?;
        let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;
        let ok = out.status.success();
        let exit_code = if ok {
            0
        } else {
            out.status.code().unwrap_or(101)
        };
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr_raw = String::from_utf8_lossy(&out.stderr).into_owned();
        let (tests_run, tests_passed, tests_failed) = parse_libtest_output(&stdout);
        let combined = if stdout.is_empty() {
            stderr_raw
        } else if stderr_raw.is_empty() {
            stdout
        } else {
            format!("{stdout}\n{stderr_raw}")
        };
        if ok && refresh_state {
            self.refresh_full()?;
        }
        self.test_session
            .record_full_test(ok, scoped_crates, &tests_failed);
        Ok(TestReport {
            mode: if scoped_crates.is_empty() {
                "fallback-full-test".into()
            } else {
                "fallback-scoped-test".into()
            },
            elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            gate_ms,
            rustc_ms,
            cranelift_ms: 0.0,
            patch_ms: 0.0,
            run_ms: 0.0,
            cache_hits: self.clif.hits,
            cache_misses: self.clif.misses,
            edited_crates: scoped_crates.to_vec(),
            changed_fns: Vec::new(),
            tests_run,
            tests_passed,
            tests_failed,
            tests_skipped: Vec::new(),
            fallback_reason: Some(reason),
            ok,
            exit_code,
            stderr: combined,
        })
    }

    fn check_single_crate(
        &mut self,
        cinfo: &crate::workspace::CrateInfo,
        scratch_dir: &Path,
        target_fns: &[String],
        edited_files: &[PathBuf],
        used_driver: &mut bool,
    ) -> Result<(bool, String), String> {
        if let (Some(drv), Some(cap)) = (
            self.driver.as_mut(),
            self.state.captured_rustc_for(cinfo),
        )
            && DriverClient::is_compatible(cap) && !target_fns.is_empty()
                && let Ok((resp, stderr)) =
                    drv.check_targeted(cap, &cinfo.lib_name, scratch_dir, target_fns, edited_files)
                    && resp.targeted {
                        *used_driver = true;
                        let err_msg = if !resp.ok && stderr.is_empty() {
                            resp.error
                                .unwrap_or_else(|| "carnage-driver reported error".into())
                        } else {
                            stderr
                        };
                        return Ok((resp.ok, err_msg));
                    }
        run_direct_rustc_check(&self.state, cinfo, scratch_dir)
    }

    fn status(&self) -> DaemonStatus {
        DaemonStatus {
            pid: std::process::id(),
            uptime_secs: self.started_at.elapsed().as_secs_f64(),
            edits_handled: self.edits_handled,
            clif_cache_entries: self.clif.len(),
            clif_cache_hits: self.clif.hits,
            clif_cache_misses: self.clif.misses,
            hot_runner_ready: self.hot_runner.is_some(),
            hot_runner_error: self.hot_runner_error.clone(),
            driver_ready: self.driver.is_some(),
            rss_mb: current_rss_mb(),
            crates: self.state.crates.len(),
            tracked_files: self.state.fingerprints.len(),
            binary_id: current_binary_id(),
        }
    }
}

fn collect_stamps(state: &WorkspaceState) -> BTreeMap<PathBuf, FileStamp> {
    let mut map = BTreeMap::new();
    for p in state.file_to_crate.keys() {
        if let Some(st) = read_stamp(p) {
            map.insert(p.clone(), st);
        }
    }
    map
}

pub fn serve(workspace_dir: &Path) -> Result<(), String> {
    let mut worker = ResidentWorker::new(workspace_dir)?;
    let sock = socket_path(workspace_dir);
    if sock.exists() {
        let _ = fs::remove_file(&sock);
    }
    let listener = UnixListener::bind(&sock).map_err(|e| format!("bind {}: {e}", sock.display()))?;
    worker.start_hot_runner_build();
    eprintln!(
        "carnage daemon listening on {} (pid={}, hot_runner=warming)",
        sock.display(),
        std::process::id(),
    );

    for stream_res in listener.incoming() {
        worker.poll_hot_runner();
        let Ok(mut stream) = stream_res else {
            continue;
        };
        let mut reader = BufReader::new(stream.try_clone().map_err(|e| format!("clone sock: {e}"))?);
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            continue;
        }
        let req: DaemonRequest = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let resp = DaemonResponse::Error(format!("bad request: {e}"));
                let _ = writeln!(stream, "{}", serde_json::to_string(&resp).unwrap());
                continue;
            }
        };

        let mut should_shutdown = false;
        let resp = match req {
            DaemonRequest::Check | DaemonRequest::CheckScoped { .. } => match worker.handle_check() {
                Ok(r) => DaemonResponse::Check(r),
                Err(e) => DaemonResponse::Error(e),
            },
            DaemonRequest::Test => match worker.handle_test(None) {
                Ok(r) => DaemonResponse::Test(r),
                Err(e) => DaemonResponse::Error(e),
            },
            DaemonRequest::TestScoped { package } => match worker.handle_test(Some(&package)) {
                Ok(r) => DaemonResponse::Test(r),
                Err(e) => DaemonResponse::Error(e),
            },
            DaemonRequest::Status => DaemonResponse::Status(worker.status()),
            DaemonRequest::Shutdown => {
                should_shutdown = true;
                DaemonResponse::Ack("shutting down".into())
            }
        };

        let encoded = serde_json::to_string(&resp).unwrap();
        let _ = writeln!(stream, "{encoded}");
        let _ = stream.flush();

        if should_shutdown {
            let _ = fs::remove_file(&sock);
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) struct TestDaemonHarness(ResidentWorker);

#[cfg(test)]
impl TestDaemonHarness {
    pub(crate) fn new(workspace_dir: &Path) -> Result<Self, String> {
        let root = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
        let state = WorkspaceState::discover(&root)?;
        let stamps = collect_stamps(&state);
        let callgraph = CallGraph::build(&state);
        let symbols = SymbolIndex::build(&state);
        let clif = CraneliftCache::new()?;
        Ok(Self(ResidentWorker {
            root,
            started_at: Instant::now(),
            state,
            stamps,
            callgraph,
            symbols,
            clif,
            hot_runner: None,
            hot_runner_error: None,
            hot_runner_rx: None,
            driver: None,
            edits_handled: 0,
            test_session: TestSession::default(),
            active_test_package: None,
        }))
    }

    pub(crate) fn check(&mut self) -> Result<CheckReport, String> {
        self.0.handle_check()
    }

    pub(crate) fn test(&mut self) -> Result<TestReport, String> {
        self.0.handle_test(None)
    }
}
