use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::callgraph::{CallGraph, SymbolIndex, file_mod_prefix, impacted_crates_for_symbol_diff};
use crate::check::{
    CheckReport, run_cargo_check_with_capture, run_cargo_check_with_capture_with_color,
    run_direct_rustc_check_with_color,
};
use crate::cranelift_cache::CraneliftCache;
use crate::driver_client::DriverClient;
use crate::gate::{GateDecision, evaluate_gate, fingerprint_source};
use crate::hot_runner::{HotRunner, find_item_fn_in_file};
use crate::workspace::WorkspaceState;

#[derive(Debug, Serialize, Deserialize)]
pub enum DaemonRequest {
    Check {
        #[serde(default)]
        color: bool,
    },
    CheckScoped {
        package: String,
        #[serde(default)]
        color: bool,
    },
    Test {
        #[serde(default)]
        test_args: Vec<String>,
        #[serde(default)]
        stream: bool,
        #[serde(default)]
        color: bool,
    },
    TestScoped {
        package: String,
        #[serde(default)]
        test_args: Vec<String>,
        #[serde(default)]
        stream: bool,
        #[serde(default)]
        color: bool,
    },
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
    #[serde(default)]
    pub driver_issue: Option<String>,
    #[serde(default)]
    pub driver_path: Option<String>,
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
    StreamChunk { is_stderr: bool, data: String },
    Status(DaemonStatus),
    Ack(String),
    Error(String),
}

pub fn socket_path(workspace_dir: &Path) -> PathBuf {
    let short = crate::workspace::workspace_hash(workspace_dir);
    std::env::temp_dir().join(format!("carnage-{short}.sock"))
}

pub fn send_request(workspace_dir: &Path, req: &DaemonRequest) -> Result<DaemonResponse, String> {
    send_request_streaming(workspace_dir, req, |_, _| {})
}

pub fn send_request_streaming<F>(
    workspace_dir: &Path,
    req: &DaemonRequest,
    mut on_chunk: F,
) -> Result<DaemonResponse, String>
where
    F: FnMut(bool, &str),
{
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
    loop {
        resp_line.clear();
        let n = reader
            .read_line(&mut resp_line)
            .map_err(|e| format!("read resp: {e}"))?;
        if n == 0 {
            return Err("unexpected EOF from daemon before final response".into());
        }
        let resp: DaemonResponse =
            serde_json::from_str(&resp_line).map_err(|e| format!("decode resp: {e}"))?;
        match resp {
            DaemonResponse::StreamChunk { is_stderr, data } => {
                on_chunk(is_stderr, &data);
            }
            final_resp => return Ok(final_resp),
        }
    }
}

/// Format Cargo/libtest-like output for fast-path test modes (`daemon-hot-patch` and
/// `daemon-no-change`). Returns `None` for Cargo-backed modes that stream their own output.
pub fn format_fast_path_test_output(report: &TestReport, color: bool) -> Option<String> {
    let ok_word = if color { "\x1b[32mok\x1b[0m" } else { "ok" };
    let fail_word = if color {
        "\x1b[31mFAILED\x1b[0m"
    } else {
        "FAILED"
    };
    match report.mode.as_str() {
        "daemon-hot-patch" => {
            let mut out = String::new();
            for name in &report.tests_run {
                let status = if report.tests_failed.iter().any(|f| f == name) {
                    fail_word
                } else {
                    ok_word
                };
                let _ = writeln!(out, "test {name} ... {status}");
            }
            if !report.tests_run.is_empty() {
                out.push('\n');
            }
            let result_word = if report.ok { ok_word } else { fail_word };
            let secs = report.run_ms / 1000.0;
            let _ = writeln!(
                out,
                "test result: {result_word}. {} passed; {} failed; 0 ignored; 0 measured; {} filtered out; finished in {secs:.2}s",
                report.tests_passed.len(),
                report.tests_failed.len(),
                report.tests_skipped.len(),
            );
            Some(out)
        }
        "daemon-no-change" => {
            let cached = report.tests_skipped.len();
            Some(format!(
                "test result: {ok_word}. 0 run ({cached} cached); 0 failed; 0 ignored; finished in 0.00s\n"
            ))
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
struct StreamOptions<'a> {
    sink: Option<&'a Mutex<UnixStream>>,
    color: bool,
}

fn write_stream_chunk(sink: &Mutex<UnixStream>, is_stderr: bool, data: &str) {
    if data.is_empty() {
        return;
    }
    let chunk = DaemonResponse::StreamChunk {
        is_stderr,
        data: data.to_string(),
    };
    if let Ok(encoded) = serde_json::to_string(&chunk)
        && let Ok(mut sock) = sink.lock()
    {
        let _ = writeln!(sock, "{encoded}");
        let _ = sock.flush();
    }
}

fn has_color_arg(args: &[String]) -> bool {
    args.iter()
        .any(|a| a == "--color" || a.starts_with("--color="))
}

fn run_command_capturing(
    cmd: &mut Command,
    sink: Option<&Mutex<UnixStream>>,
    context: &str,
) -> Result<(ExitStatus, String, String), String> {
    let Some(sink) = sink else {
        let out = cmd.output().map_err(|e| format!("{context}: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        return Ok((out.status, stdout, stderr));
    };

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("{context}: {e}"))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{context}: missing piped stdout"))?;
    let child_stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("{context}: missing piped stderr"))?;

    let (stdout, stderr) = std::thread::scope(|s| {
        let t_out = s.spawn(move || {
            let mut reader = BufReader::new(child_stdout);
            let mut acc = String::new();
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf);
                        acc.push_str(&line);
                        write_stream_chunk(sink, false, &line);
                    }
                }
            }
            acc
        });

        let t_err = s.spawn(move || {
            let mut reader = BufReader::new(child_stderr);
            let mut acc = String::new();
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf);
                        acc.push_str(&line);
                        write_stream_chunk(sink, true, &line);
                    }
                }
            }
            acc
        });

        (
            t_out.join().unwrap_or_default(),
            t_err.join().unwrap_or_default(),
        )
    });

    let status = child.wait().map_err(|e| format!("{context}: {e}"))?;
    Ok((status, stdout, stderr))
}

fn strip_ansi_codes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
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
    /// (crate_name, test_target, libtest_path, callgraph_qualified)
    changed_tests: Vec<(String, Option<String>, String, String)>,
    fallback: Option<String>,
}

/// Compute the exact `libtest` filter path for a `#[test]` inside `path` of `cinfo`.
fn libtest_path_for_file(
    cinfo: Option<&crate::workspace::CrateInfo>,
    path: &Path,
    test_name: &str,
) -> String {
    let prefix = file_mod_prefix(cinfo, path);
    if prefix.is_empty() {
        test_name.to_string()
    } else {
        format!("{prefix}::{test_name}")
    }
}

fn read_stamp(p: &Path) -> Option<FileStamp> {
    let m = fs::metadata(p).ok()?;
    Some(FileStamp {
        mtime: m.modified().ok()?,
        len: m.len(),
    })
}

/// Parse standard Rust `libtest` stdout lines (`test <name> ... ok` / `FAILED`),
/// tolerating ANSI color escape codes emitted under `--color always`.
pub fn parse_libtest_output(stdout: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut run = Vec::new();
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    for line in stdout.lines() {
        let clean = if line.as_bytes().contains(&0x1b) {
            strip_ansi_codes(line)
        } else {
            line.to_string()
        };
        let trimmed = clean.trim();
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

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TestScope {
    pub package: Option<String>,
    pub test_args: Vec<String>,
}

impl TestScope {
    pub fn workspace() -> Self {
        Self {
            package: None,
            test_args: Vec::new(),
        }
    }

    pub fn new(package: Option<String>, test_args: Vec<String>) -> Self {
        Self { package, test_args }
    }
}

/// Parsed subset of Rust `libtest` CLI arguments passed after `--`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestFilter {
    pub include: Vec<String>,
    pub skip: Vec<String>,
    pub exact: bool,
    /// Non-filter `libtest` flags (e.g. `--nocapture`, `--test-threads=4`, `--color always`)
    /// preserved when invoking `cargo test -- --exact <tests...>`.
    pub passthrough_flags: Vec<String>,
    /// Flags that alter test discovery/execution semantics (e.g. `--ignored`, `--include-ignored`,
    /// `--list`, `--bench`) and must fail closed to `cargo test`.
    pub force_full: bool,
}

impl TestFilter {
    pub fn parse(args: &[String]) -> Self {
        let mut filter = Self::default();
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            match arg {
                "--skip" => {
                    if let Some(pat) = args.get(i + 1) {
                        filter.skip.push(pat.clone());
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                "--exact" => {
                    filter.exact = true;
                    i += 1;
                }
                "--ignored" | "--include-ignored" | "--list" | "--bench" => {
                    filter.force_full = true;
                    i += 1;
                }
                "--test-threads" | "--color" | "--format" | "--logfile" | "--shuffle-seed"
                | "--report-time" | "-Z" => {
                    filter.passthrough_flags.push(arg.to_string());
                    if let Some(val) = args.get(i + 1) {
                        filter.passthrough_flags.push(val.clone());
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                _ if arg.starts_with("--skip=") => {
                    if let Some(pat) = arg.strip_prefix("--skip=") {
                        filter.skip.push(pat.to_string());
                    }
                    i += 1;
                }
                _ if arg.starts_with('-') => {
                    filter.passthrough_flags.push(arg.to_string());
                    i += 1;
                }
                _ => {
                    filter.include.push(arg.to_string());
                    i += 1;
                }
            }
        }
        filter
    }

    /// Check whether a `libtest` test name (e.g. `gpu::render_ok`) is selected by this filter.
    pub fn matches(&self, libtest_name: &str) -> bool {
        let matched_include = if self.include.is_empty() {
            true
        } else if self.exact {
            self.include.iter().any(|pat| libtest_name == pat)
        } else {
            self.include.iter().any(|pat| libtest_name.contains(pat))
        };
        if !matched_include {
            return false;
        }
        let skipped = if self.exact {
            self.skip.iter().any(|pat| libtest_name == pat)
        } else {
            self.skip.iter().any(|pat| libtest_name.contains(pat))
        };
        !skipped
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TestBaselineState {
    /// No full test pass has been recorded for this scope since daemon start or demotion.
    #[default]
    Unverified,
    /// The last test run for this scope failed; cannot return `daemon-no-change` until it passes.
    Failed,
    /// A full test pass was recorded for this scope and all subsequent edits have been verified.
    Verified,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeBaseline {
    pub state: TestBaselineState,
    pub failed_tests: BTreeSet<String>,
    pub known_tests: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoChangeTestAction {
    ReuseGreen,
    FullScope(&'static str),
}

/// Pure, fail-closed per-scope state machine exhaustively verified in `nemesis_tests.rs`.
///
/// No separate `pending` queue is needed: absorbing edits into `state.json` demotes every
/// other `Verified` scope whose dependency closure intersects the absorbed crates back to
/// `Unverified`, while preserving `Failed` scopes so open failures are never forgotten.
#[derive(Debug, Clone, Default)]
pub struct TestSession {
    pub baselines: BTreeMap<TestScope, ScopeBaseline>,
}

impl TestSession {
    pub fn state_for(&self, scope: &TestScope) -> TestBaselineState {
        self.baselines
            .get(scope)
            .map(|b| b.state)
            .unwrap_or(TestBaselineState::Unverified)
    }

    pub fn failed_tests_for(&self, scope: &TestScope) -> BTreeSet<String> {
        self.baselines
            .get(scope)
            .map(|b| b.failed_tests.clone())
            .unwrap_or_default()
    }

    pub fn known_tests_for(&self, scope: &TestScope) -> BTreeSet<String> {
        self.baselines
            .get(scope)
            .map(|b| b.known_tests.clone())
            .unwrap_or_default()
    }

    /// Demote every `Verified` scope (except `keep_scope`) whose package is `None` (workspace)
    /// or in `affected_crates` (`absorbed ∪ transitive_rdeps(absorbed)`).
    pub fn demote_affected(
        &mut self,
        affected_crates: &BTreeSet<String>,
        keep_scope: Option<&TestScope>,
    ) {
        if affected_crates.is_empty() {
            return;
        }
        for (scope, entry) in &mut self.baselines {
            if keep_scope == Some(scope) {
                continue;
            }
            if entry.state != TestBaselineState::Verified {
                continue;
            }
            let is_affected = match &scope.package {
                None => true,
                Some(pkg) => affected_crates.contains(pkg),
            };
            if is_affected {
                entry.state = TestBaselineState::Unverified;
            }
        }
    }

    /// Demote every `Verified` scope to `Unverified` (e.g. after a full workspace check fallback).
    pub fn demote_all_verified(&mut self) {
        for entry in self.baselines.values_mut() {
            if entry.state == TestBaselineState::Verified {
                entry.state = TestBaselineState::Unverified;
            }
        }
    }

    pub fn no_change_action(&self, scope: &TestScope) -> NoChangeTestAction {
        match self.baselines.get(scope) {
            None => NoChangeTestAction::FullScope("initial test baseline not verified"),
            Some(entry) => match entry.state {
                TestBaselineState::Unverified => {
                    NoChangeTestAction::FullScope("initial test baseline not verified")
                }
                TestBaselineState::Failed => {
                    NoChangeTestAction::FullScope("previous test run failed")
                }
                TestBaselineState::Verified => {
                    if !entry.failed_tests.is_empty() {
                        NoChangeTestAction::FullScope("previous test failures still open")
                    } else {
                        NoChangeTestAction::ReuseGreen
                    }
                }
            },
        }
    }

    pub fn can_hot_patch(&self, scope: &TestScope) -> bool {
        match self.baselines.get(scope) {
            Some(entry) => match entry.state {
                TestBaselineState::Verified => true,
                TestBaselineState::Failed => !entry.failed_tests.is_empty(),
                TestBaselineState::Unverified => false,
            },
            None => false,
        }
    }

    pub fn can_test_only(&self, scope: &TestScope) -> bool {
        match self.baselines.get(scope) {
            Some(entry) => {
                entry.state == TestBaselineState::Verified && entry.failed_tests.is_empty()
            }
            None => false,
        }
    }

    pub fn record_full_test(
        &mut self,
        scope: &TestScope,
        ok: bool,
        is_full_for_scope: bool,
        tests_run: &[String],
        failed: &[String],
        affected_crates: &BTreeSet<String>,
    ) {
        self.demote_affected(affected_crates, Some(scope));
        let entry = self.baselines.entry(scope.clone()).or_default();
        if ok {
            if is_full_for_scope || entry.state == TestBaselineState::Verified {
                entry.state = TestBaselineState::Verified;
                entry.failed_tests.clear();
                if is_full_for_scope {
                    entry.known_tests = tests_run.iter().cloned().collect();
                } else {
                    entry.known_tests.extend(tests_run.iter().cloned());
                }
            }
        } else {
            entry.state = TestBaselineState::Failed;
            for f in failed {
                entry.failed_tests.insert(f.clone());
            }
        }
    }

    pub fn record_hot_patch_test(
        &mut self,
        scope: &TestScope,
        ok: bool,
        passed: &[String],
        failed: &[String],
        affected_crates: &BTreeSet<String>,
    ) {
        self.demote_affected(affected_crates, Some(scope));
        let entry = self.baselines.entry(scope.clone()).or_default();
        for p in passed {
            entry.failed_tests.remove(p);
        }
        for f in failed {
            entry.failed_tests.insert(f.clone());
        }
        if !ok {
            entry.state = TestBaselineState::Failed;
        } else if entry.state == TestBaselineState::Failed && entry.failed_tests.is_empty() {
            entry.state = TestBaselineState::Verified;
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
    hot_runner_thread: Option<std::thread::JoinHandle<()>>,
    driver: Option<DriverClient>,
    driver_issue: Option<String>,
    edits_handled: u64,
    /// Fail-closed per-scope test baseline and failure tracker.
    test_session: TestSession,
}

impl ResidentWorker {
    fn new(workspace_dir: &Path) -> Result<Self, String> {
        let root = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
        let scratch_dir = crate::workspace::ensure_cache_dir(&root)?.join("scratch");
        fs::create_dir_all(&scratch_dir).map_err(|e| format!("create scratch dir: {e}"))?;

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
        let (driver, driver_issue) = match DriverClient::spawn(&root, &scratch_dir) {
            Ok(driver) => (driver, None),
            Err(issue) => (None, Some(issue)),
        };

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
            hot_runner_thread: None,
            driver,
            driver_issue,
            edits_handled: 0,
            test_session: TestSession::default(),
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
        let scratch_dir = crate::workspace::cache_dir(&self.root).join("scratch");
        let _ = fs::create_dir_all(&scratch_dir);
        for (crate_name, cinfo) in &self.state.crates {
            let Some(cap) = self.state.captured_rustc_for(cinfo) else {
                continue;
            };
            if !drv.is_compatible(cap) {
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
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.hot_runner_rx = Some(rx);
        self.hot_runner_thread = Some(std::thread::spawn(move || {
            let res = HotRunner::build_and_load(&state_clone);
            let _ = tx.send(res);
        }));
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
                    if let Some(handle) = self.hot_runner_thread.take() {
                        let _ = handle.join();
                    }
                }
                Ok(Err(e)) => {
                    eprintln!("carnage daemon: hot_runner disabled: {e}");
                    self.hot_runner = None;
                    self.hot_runner_error = Some(e);
                    self.hot_runner_rx = None;
                    if let Some(handle) = self.hot_runner_thread.take() {
                        let _ = handle.join();
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.hot_runner_rx = None;
                    if let Some(handle) = self.hot_runner_thread.take() {
                        let _ = handle.join();
                    }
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
            if let Some(handle) = self.hot_runner_thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn affected_crates(&self, absorbed: &[String]) -> BTreeSet<String> {
        let mut affected = BTreeSet::new();
        for c in absorbed {
            affected.insert(c.clone());
            for rdep in self.state.transitive_rdeps(c) {
                affected.insert(rdep);
            }
        }
        affected
    }

    /// Transitive dependency closure of `scope` (`{pkg} ∪ transitive_deps(pkg)`),
    /// or `None` for workspace scope (or an unknown package).
    fn scope_closure(&self, scope: &TestScope) -> Option<BTreeSet<String>> {
        let pkg = scope.package.as_ref()?;
        if !self.state.crates.contains_key(pkg) {
            return None;
        }
        let mut closure = BTreeSet::new();
        closure.insert(pkg.clone());
        for dep in self.state.transitive_deps(pkg) {
            closure.insert(dep);
        }
        Some(closure)
    }

    /// Fast synchronous refresh after a fallback check/test when no files were
    /// added/deleted and Cargo manifests did not change: only re-fingerprints
    /// the files whose `(mtime, len)` actually changed, skipping `cargo metadata`
    /// and re-parsing all unchanged workspace files. Falls back to `refresh_full()`
    /// if any manifest changed, any file disappeared, or any parse fails.
    fn refresh_after_fallback(&mut self) -> Result<Vec<String>, String> {
        let mut changed_files: Vec<(PathBuf, String)> = Vec::new();
        for (path, crate_name) in &self.state.file_to_crate {
            let Some(new_stamp) = read_stamp(path) else {
                return self.refresh_full();
            };
            if self.stamps.get(path) != Some(&new_stamp) {
                changed_files.push((path.clone(), crate_name.clone()));
            }
        }
        // If no tracked .rs file changed (e.g. Cargo.toml edit or new file), do a full discovery.
        if changed_files.is_empty() {
            return self.refresh_full();
        }
        let mut changed_crates: Vec<String> = Vec::new();
        for (path, crate_name) in &changed_files {
            let Ok(src) = fs::read_to_string(path) else {
                return self.refresh_full();
            };
            let Ok(fp) = fingerprint_source(&src) else {
                return self.refresh_full();
            };
            let Some(stamp) = read_stamp(path) else {
                return self.refresh_full();
            };
            self.state.fingerprints.insert(path.clone(), fp);
            self.stamps.insert(path.clone(), stamp);
            if !changed_crates.contains(crate_name) {
                changed_crates.push(crate_name.clone());
            }
        }
        // Only rebuild lightweight callgraph/symbols when needed; hot_runner rebuilds async.
        self.callgraph = CallGraph::build(&self.state);
        self.symbols = SymbolIndex::build(&self.state);
        self.hot_runner = None;
        self.hot_runner_error = None;
        self.start_hot_runner_build();
        Ok(changed_crates)
    }

    fn refresh_full(&mut self) -> Result<Vec<String>, String> {
        let state = WorkspaceState::discover(&self.root)?;
        let changed_crates = diff_changed_crates(&self.state, &state);
        state.save()?;
        self.stamps = collect_stamps(&state);
        self.callgraph = CallGraph::build(&state);
        self.symbols = SymbolIndex::build(&state);
        self.hot_runner = None;
        self.hot_runner_error = None;
        self.state = state;
        self.enrich_callgraph_from_driver();
        self.start_hot_runner_build();
        Ok(changed_crates)
    }

    /// Scan ONLY files whose mtime/len changed since last check, then run T1 gate.
    /// When `scope_crates` is `Some`, only files belonging to crates in that closure are scanned
    /// so unrelated crates keep their unabsorbed disk edits intact.
    fn scan_changes_for(
        &self,
        scope_crates: Option<&BTreeSet<String>>,
    ) -> Result<ScanChanges, String> {
        let mut updated_fps = Vec::new();
        let mut edited_crates = Vec::new();
        // (qual_fn_name, file_path, new_body_hash)
        let mut changed_fn_details = Vec::new();
        // (crate_name, libtest_path, callgraph_qualified)
        let mut changed_tests = Vec::new();

        for (path, crate_name) in &self.state.file_to_crate {
            if let Some(allowed) = scope_crates
                && !allowed.contains(crate_name)
            {
                continue;
            }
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
                    if let Some(c) = cinfo
                        && c.is_integration_test_file(path)
                    {
                        let Some((target, mod_prefix)) = c.integration_test_target_and_prefix(path)
                        else {
                            return Ok(ScanChanges {
                                updated_fps: Vec::new(),
                                edited_crates: Vec::new(),
                                changed_fn_details: Vec::new(),
                                changed_tests: Vec::new(),
                                fallback: Some(format!(
                                    "test edit in integration helper module: {}",
                                    path.display()
                                )),
                            });
                        };
                        for t in tests {
                            let libtest_path = if mod_prefix.is_empty() {
                                t
                            } else {
                                format!("{mod_prefix}::{t}")
                            };
                            let cg_qual =
                                format!("{crate_name}::test::{target}::{libtest_path}");
                            changed_tests.push((
                                crate_name.clone(),
                                Some(target.clone()),
                                libtest_path,
                                cg_qual,
                            ));
                        }
                    } else {
                        for t in tests {
                            let libtest_path = libtest_path_for_file(cinfo, path, &t);
                            let cg_qual = format!("{crate_name}::{libtest_path}");
                            changed_tests.push((
                                crate_name.clone(),
                                None,
                                libtest_path,
                                cg_qual,
                            ));
                        }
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

    fn handle_check(&mut self, color: bool) -> Result<CheckReport, String> {
        let total_t0 = Instant::now();
        let gate_t0 = Instant::now();
        let ScanChanges {
            updated_fps,
            edited_crates,
            changed_fn_details,
            changed_tests,
            fallback,
        } = self.scan_changes_for(None)?;
        let gate_ms = gate_t0.elapsed().as_secs_f64() * 1000.0;
        let is_test_only = !changed_tests.is_empty() && changed_fn_details.is_empty();

        if let Some(reason) = fallback {
            // Salsa-style early cutoff (credit: https://salsa-rs.github.io/salsa/):
            // if only exported symbol signatures changed and a strict subset of downstream
            // crates reference them, run scoped `cargo check -p ...` instead of `--workspace`.
            // Skip full workspace SymbolIndex rebuild on single-crate workspaces.
            let (new_symbols, scoped) = if self.state.crates.len() > 1 {
                let ns = SymbolIndex::build(&self.state);
                let impacted = impacted_crates_for_symbol_diff(&self.symbols, &ns);
                let mut sc: Vec<String> = edited_crates.clone();
                for c in impacted {
                    if !sc.contains(&c) {
                        sc.push(c);
                    }
                }
                (Some(ns), sc)
            } else {
                (None, Vec::new())
            };
            if let Some(new_symbols) = new_symbols
                && !scoped.is_empty()
                && scoped.len() < self.state.crates.len()
            {
                let rustc_t0 = Instant::now();
                let (ok, stderr, mode) = if scoped.len() == 1
                    && let Some(cinfo) = self.state.crates.get(&scoped[0])
                    && self.state.captured_rustc_for(cinfo).is_some()
                {
                    // Single-crate signature edit with zero impacted downstream crates:
                    // bypass Cargo completely and run direct `rustc --emit=metadata` to scratch/.
                    let scratch_dir = crate::workspace::cache_dir(&self.root).join("scratch");
                    let _ = fs::create_dir_all(&scratch_dir);
                    let (ok, stderr) =
                        run_direct_rustc_check_with_color(&self.state, cinfo, &scratch_dir, color)?;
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
                    if color {
                        cmd.arg("--color=always");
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
                    let affected = self.affected_crates(&scoped);
                    self.test_session.demote_affected(&affected, None);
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
            let (ok, stderr) = run_cargo_check_with_capture_with_color(&self.root, color)?;
            let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;
            if ok {
                let _ = self.refresh_after_fallback()?;
                self.test_session.demote_all_verified();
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
        let scratch_dir = crate::workspace::ensure_cache_dir(&self.root)?.join("scratch");
        fs::create_dir_all(&scratch_dir).map_err(|e| format!("scratch dir: {e}"))?;

        let mut skipped_rdeps = Vec::new();
        let mut used_driver = false;
        let mut combined_stderr = String::new();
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
            let crate_files: Vec<PathBuf> = updated_fps
                .iter()
                .filter(|(p, c, _)| c == cname && !cinfo.is_integration_test_file(p))
                .map(|(p, _, _)| p.clone())
                .collect();
            let crate_fns: Vec<String> = changed_fn_details
                .iter()
                .filter(|(_, p, _)| !cinfo.is_integration_test_file(p))
                .filter_map(|(q, _, _)| q.strip_prefix(&format!("{cname}::")).map(str::to_string))
                .collect();

            let (ok, stderr) = self.check_single_crate(
                &cinfo,
                &scratch_dir,
                &crate_fns,
                &crate_files,
                &mut used_driver,
                color,
            )?;
            combined_stderr.push_str(&stderr);
            if !ok {
                let mut report_fns: Vec<String> =
                    changed_fn_details.into_iter().map(|(q, _, _)| q).collect();
                report_fns.extend(changed_tests.into_iter().map(|(_, _, _, q)| q));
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
                    stderr: combined_stderr,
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
        let affected = self.affected_crates(&edited_crates);
        self.test_session.demote_affected(&affected, None);

        let mut report_fns: Vec<String> =
            changed_fn_details.into_iter().map(|(q, _, _)| q).collect();
        report_fns.extend(changed_tests.into_iter().map(|(_, _, _, q)| q));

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
            stderr: combined_stderr,
        })
    }

    fn handle_test(&mut self, scope: TestScope, stream_opts: StreamOptions<'_>) -> Result<TestReport, String> {
        let total_t0 = Instant::now();
        let gate_t0 = Instant::now();
        let filter = TestFilter::parse(&scope.test_args);
        let scope_closure = self.scope_closure(&scope);
        let ScanChanges {
            updated_fps,
            edited_crates,
            changed_fn_details,
            changed_tests,
            fallback,
        } = self.scan_changes_for(scope_closure.as_ref())?;
        let gate_ms = gate_t0.elapsed().as_secs_f64() * 1000.0;

        if let Some(reason) = fallback {
            return self.full_cargo_test(
                &scope,
                reason,
                &[],
                true,
                true,
                total_t0,
                gate_ms,
                stream_opts,
            );
        }

        if !changed_tests.is_empty() && !changed_fn_details.is_empty() {
            return self.full_cargo_test(
                &scope,
                "both production and test bodies changed".into(),
                &[],
                true,
                false,
                total_t0,
                gate_ms,
                stream_opts,
            );
        }

        if !changed_tests.is_empty() {
            if filter.force_full || !self.test_session.can_test_only(&scope) {
                let reason = if filter.force_full {
                    "test args require full cargo test"
                } else {
                    match self.test_session.state_for(&scope) {
                        TestBaselineState::Unverified => "initial test baseline not verified",
                        TestBaselineState::Failed => "previous test run failed",
                        TestBaselineState::Verified => "previous test failures still open",
                    }
                };
                let rep = self.full_cargo_test(
                    &scope,
                    reason.into(),
                    &[],
                    true,
                    false,
                    total_t0,
                    gate_ms,
                    stream_opts,
                )?;
                if rep.ok {
                    self.wait_hot_runner();
                }
                return Ok(rep);
            }
            return self.run_test_only(
                &scope,
                &filter,
                updated_fps,
                edited_crates,
                changed_tests,
                total_t0,
                gate_ms,
                stream_opts,
            );
        }

        if edited_crates.is_empty() {
            match self.test_session.no_change_action(&scope) {
                NoChangeTestAction::FullScope(reason) => {
                    let rep = self.full_cargo_test(
                        &scope,
                        reason.into(),
                        &[],
                        false,
                        false,
                        total_t0,
                        gate_ms,
                        stream_opts,
                    )?;
                    if rep.ok {
                        self.wait_hot_runner();
                    }
                    return Ok(rep);
                }
                NoChangeTestAction::ReuseGreen => {
                    let tests_skipped = self
                        .callgraph
                        .tests
                        .iter()
                        .filter(|t| {
                            scope
                                .package
                                .as_ref()
                                .is_none_or(|pkg| pkg == &t.crate_name)
                                && filter.matches(&t.test_name)
                        })
                        .map(|t| t.qualified.clone())
                        .collect();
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
                        tests_skipped,
                        fallback_reason: None,
                        ok: true,
                        exit_code: 0,
                        stderr: String::new(),
                    });
                }
            }
        }

        if self.has_integration_test_edit(&updated_fps) {
            return self.full_cargo_test(
                &scope,
                "helper body changed in integration test".into(),
                &[],
                true,
                false,
                total_t0,
                gate_ms,
                stream_opts,
            );
        }

        if filter.force_full || !self.test_session.can_hot_patch(&scope) {
            let reason = if filter.force_full {
                "test args require full cargo test"
            } else {
                "initial test baseline not verified"
            };
            let rep = self.full_cargo_test(
                &scope,
                reason.into(),
                &[],
                true,
                false,
                total_t0,
                gate_ms,
                stream_opts,
            )?;
            if rep.ok {
                self.wait_hot_runner();
            }
            return Ok(rep);
        }

        // Step 1: Real rustc --emit=metadata (or resident carnage-driver) type/borrow check on ONLY the edited crate(s).
        let rustc_t0 = Instant::now();
        let scratch_dir = crate::workspace::ensure_cache_dir(&self.root)?.join("scratch");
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
                stream_opts.color,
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

        // Compute the call-graph-impacted tests for this scope & filter.
        let plan = self.callgraph.impacted_tests(&changed_fn_names);
        let mut scoped_tests_to_run: Vec<String> = plan
            .impacted_tests
            .iter()
            .filter(|t| {
                scope
                    .package
                    .as_ref()
                    .is_none_or(|pkg| pkg == &t.crate_name)
                    && filter.matches(&t.test_name)
            })
            .map(|t| t.qualified.clone())
            .collect();
        for failed_test in self.test_session.failed_tests_for(&scope) {
            if !scoped_tests_to_run.contains(&failed_test) {
                scoped_tests_to_run.push(failed_test);
            }
        }

        // Step 2: Check if all changed functions are patchable and every impacted/open test in
        // this scope is registered in HotRunner (fail closed to cargo test otherwise).
        // HotRunner only executes `--lib` unit tests, so any impacted integration test disables it.
        let has_impacted_integration_test = plan.impacted_tests.iter().any(|t| {
            t.test_target.is_some()
                && scope
                    .package
                    .as_ref()
                    .is_none_or(|pkg| pkg == &t.crate_name)
                && filter.matches(&t.test_name)
        }) || scoped_tests_to_run.iter().any(|t| t.contains("::test::"));
        let can_hot_patch = !has_impacted_integration_test
            && self.hot_runner.as_ref().is_some_and(|hr| {
                changed_fn_details
                    .iter()
                    .all(|(q, _, _)| hr.patchable_fns.contains(q))
                    && scoped_tests_to_run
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
                // Fail closed for bin files (`main.rs` or `src/bin/*`) inside mixed lib+bin crates:
                // `--lib` would skip bin tests and could false-green if lib.rs defines a same-named test.
                if self.has_mixed_bin_edit(&updated_fps) {
                    return self.full_cargo_test(
                        &scope,
                        "edit in bin target of mixed lib+bin crate".into(),
                        &[],
                        true,
                        false,
                        total_t0,
                        gate_ms,
                        stream_opts,
                    );
                }

                let patch_t0 = Instant::now();
                let hr = self.hot_runner.as_ref().unwrap();
                for (qual, ptr) in &compiled_patches {
                    hr.patch(qual, *ptr)?;
                }
                let patch_ms = patch_t0.elapsed().as_secs_f64() * 1000.0;

                // Step 3: Call-graph-scoped, filter-respecting test execution in warm runner.
                let run_t0 = Instant::now();
                let mut tests_run = Vec::new();
                let mut tests_passed = Vec::new();
                let mut tests_failed = Vec::new();
                let tests_skipped: Vec<String> = self
                    .callgraph
                    .tests
                    .iter()
                    .filter(|t| {
                        scope
                            .package
                            .as_ref()
                            .is_none_or(|pkg| pkg == &t.crate_name)
                            && !scoped_tests_to_run.contains(&t.qualified)
                    })
                    .map(|t| t.qualified.clone())
                    .collect();

                for qualified in &scoped_tests_to_run {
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
                let affected = self.affected_crates(&edited_crates);
                self.test_session.record_hot_patch_test(
                    &scope,
                    ok,
                    &tests_passed,
                    &tests_failed,
                    &affected,
                );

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

        // Path B: Categorical, zero-AST-rewriting call-graph test scoping.
        // When `scope` has a verified (or failed-with-open-tests) baseline and changed functions
        // were isolated, run only the call-graph-impacted + open failed tests via `cargo test -- --exact`.
        if self.test_session.can_hot_patch(&scope) && !changed_fn_names.is_empty() {
            let had_impacted_in_scope = plan.impacted_tests.iter().any(|t| {
                scope
                    .package
                    .as_ref()
                    .is_none_or(|pkg| pkg == &t.crate_name)
            });
            if let Some(report) = self.try_run_callgraph_scoped(
                &scope,
                &filter,
                &updated_fps,
                &edited_crates,
                &changed_fn_names,
                &scoped_tests_to_run,
                had_impacted_in_scope,
                total_t0,
                gate_ms,
                rustc_ms,
                stream_opts,
            )? {
                return Ok(report);
            }
        }

        // Fail-closed fallback: package or symbol-scoped full cargo test.
        if scope.package.is_some() {
            return self.full_cargo_test(
                &scope,
                "fn body outside cranelift fast-path; ran package cargo test".into(),
                &[],
                true,
                false,
                total_t0,
                gate_ms,
                stream_opts,
            );
        }

        let mut scoped = edited_crates.clone();
        for t in &plan.impacted_tests {
            if !scoped.contains(&t.crate_name) {
                scoped.push(t.crate_name.clone());
            }
        }
        // Fail-fast: if there are downstream crates too, run `edited_crates` first (~1-2s)
        // so local test failures report immediately without compiling/linking rdeps.
        if scoped.len() > edited_crates.len() {
            let local_res = self.full_cargo_test(
                &scope,
                "fn body outside cranelift fast-path; fail-fast local crate test".into(),
                &edited_crates,
                false,
                false,
                total_t0,
                gate_ms,
                stream_opts,
            )?;
            if !local_res.ok {
                return Ok(local_res);
            }
        }
        self.full_cargo_test(
            &scope,
            "fn body outside cranelift fast-path; ran symbol-scoped cargo test".into(),
            &scoped,
            true,
            false,
            total_t0,
            gate_ms,
            stream_opts,
        )
    }

    /// True if any edited file belongs to `<manifest_dir>/tests/`.
    fn has_integration_test_edit(
        &self,
        updated_fps: &[(PathBuf, String, crate::gate::FileFingerprint)],
    ) -> bool {
        updated_fps.iter().any(|(path, cname, _)| {
            self.state
                .crates
                .get(cname)
                .is_some_and(|cinfo| cinfo.is_integration_test_file(path))
        })
    }

    /// True if any edited file belongs to a `main.rs` or `src/bin/*` target of a mixed lib+bin crate.
    fn has_mixed_bin_edit(
        &self,
        updated_fps: &[(PathBuf, String, crate::gate::FileFingerprint)],
    ) -> bool {
        for (path, cname, _) in updated_fps {
            if let Some(cinfo) = self.state.crates.get(cname)
                && !cinfo.is_bin_only
                && !cinfo.is_integration_test_file(path)
            {
                let rel = path.strip_prefix(&cinfo.manifest_dir).unwrap_or(path);
                let is_bin_file = rel.file_name().and_then(|s| s.to_str()) == Some("main.rs")
                    || rel.components().any(|c| c.as_os_str() == "bin");
                if is_bin_file {
                    return true;
                }
            }
        }
        false
    }

    /// Resolve every entry in `scoped_tests` (either call-graph qualified `"crate::mod::t"` /
    /// `"crate::test::<target>::t"` or `libtest` path `"mod::t"`) to
    /// `((crate_name, test_target) -> BTreeSet<libtest_path>, resolved_qualifieds)`.
    /// Returns `None` if any entry cannot be resolved cleanly, so callers fail closed.
    #[allow(clippy::type_complexity)]
    fn resolve_scoped_tests(
        &self,
        scope: &TestScope,
        scoped_tests: &[String],
    ) -> Option<(
        BTreeMap<(String, Option<String>), BTreeSet<String>>,
        BTreeSet<String>,
    )> {
        let mut by_target: BTreeMap<(String, Option<String>), BTreeSet<String>> = BTreeMap::new();
        let mut resolved_quals = BTreeSet::new();

        for entry in scoped_tests {
            let mut matched = false;
            for t in &self.callgraph.tests {
                if scope
                    .package
                    .as_ref()
                    .is_some_and(|pkg| pkg != &t.crate_name)
                {
                    continue;
                }
                if t.qualified == *entry {
                    by_target
                        .entry((t.crate_name.clone(), t.test_target.clone()))
                        .or_default()
                        .insert(t.test_name.clone());
                    resolved_quals.insert(t.qualified.clone());
                    matched = true;
                }
            }
            if matched {
                continue;
            }
            for t in &self.callgraph.tests {
                if scope
                    .package
                    .as_ref()
                    .is_some_and(|pkg| pkg != &t.crate_name)
                {
                    continue;
                }
                if t.test_name == *entry {
                    by_target
                        .entry((t.crate_name.clone(), t.test_target.clone()))
                        .or_default()
                        .insert(t.test_name.clone());
                    resolved_quals.insert(t.qualified.clone());
                    matched = true;
                }
            }
            if !matched {
                return None;
            }
        }

        Some((by_target, resolved_quals))
    }

    /// Attempt Path B call-graph-scoped test execution via `cargo test -p <crate> -- --exact ...`.
    /// Returns `Ok(Some(report))` when handled soundly, or `Ok(None)` to fail closed to `full_cargo_test`.
    #[allow(clippy::too_many_arguments)]
    fn try_run_callgraph_scoped(
        &mut self,
        scope: &TestScope,
        filter: &TestFilter,
        updated_fps: &[(PathBuf, String, crate::gate::FileFingerprint)],
        edited_crates: &[String],
        changed_fn_names: &[String],
        scoped_tests_to_run: &[String],
        had_impacted_in_scope: bool,
        total_t0: Instant,
        gate_ms: f64,
        rustc_ms: f64,
        stream_opts: StreamOptions<'_>,
    ) -> Result<Option<TestReport>, String> {
        if self.has_mixed_bin_edit(updated_fps) {
            return Ok(None);
        }

        let open_failed = self.test_session.failed_tests_for(scope);
        let baseline_known_tests = self.test_session.known_tests_for(scope);

        let finish_zero_run = |worker: &mut Self| -> TestReport {
            for (p, _, fp) in updated_fps {
                if let Some(st) = read_stamp(p) {
                    worker.stamps.insert(p.clone(), st);
                }
                worker.state.fingerprints.insert(p.clone(), fp.clone());
            }
            let _ = worker.state.save();
            worker.edits_handled += 1;
            let affected = worker.affected_crates(edited_crates);
            worker
                .test_session
                .record_hot_patch_test(scope, true, &[], &[], &affected);
            let tests_skipped: Vec<String> = worker
                .callgraph
                .tests
                .iter()
                .filter(|t| {
                    scope
                        .package
                        .as_ref()
                        .is_none_or(|pkg| pkg == &t.crate_name)
                })
                .map(|t| t.qualified.clone())
                .collect();
            TestReport {
                mode: "daemon-callgraph-scoped".into(),
                elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                gate_ms,
                rustc_ms,
                cranelift_ms: 0.0,
                patch_ms: 0.0,
                run_ms: 0.0,
                cache_hits: worker.clif.hits,
                cache_misses: worker.clif.misses,
                edited_crates: edited_crates.to_vec(),
                changed_fns: changed_fn_names.to_vec(),
                tests_run: Vec::new(),
                tests_passed: Vec::new(),
                tests_failed: Vec::new(),
                tests_skipped,
                fallback_reason: None,
                ok: true,
                exit_code: 0,
                stderr: String::new(),
            }
        };

        // Case 2: Every impacted test in this scope was excluded by the user's filter (e.g. `--skip`),
        // and there are no open failed tests for this scope. If `plan.impacted_tests` had zero tests
        // in scope even before filtering, fail closed (0 false greens for macro/trait callers).
        if scoped_tests_to_run.is_empty() {
            if !open_failed.is_empty() || !had_impacted_in_scope {
                return Ok(None);
            }
            return Ok(Some(finish_zero_run(self)));
        }

        // Case 1: Resolve every entry in `scoped_tests_to_run` to `((crate_name, test_target), libtest_path)`.
        let Some((mut by_target, mut resolved_quals)) =
            self.resolve_scoped_tests(scope, scoped_tests_to_run)
        else {
            return Ok(None);
        };

        // Exclude `#[cfg]`-disabled or `--skip`'d tests not present in the verified baseline's
        // compiled test set (while keeping any open failed tests) so `run.len() < libtest_paths.len()`
        // does not false-trigger a `full_cargo_test` double-run.
        if !baseline_known_tests.is_empty() {
            for ((cname, target), libtest_paths) in &mut by_target {
                libtest_paths.retain(|p| {
                    let qual = match target {
                        Some(t) => format!("{cname}::test::{t}::{p}"),
                        None => format!("{cname}::{p}"),
                    };
                    let keep = baseline_known_tests.contains(p)
                        || open_failed.contains(p)
                        || open_failed.contains(&qual);
                    if !keep {
                        resolved_quals.remove(&qual);
                    }
                    keep
                });
            }
            by_target.retain(|_, paths| !paths.is_empty());
        }

        if by_target.is_empty() {
            if !open_failed.is_empty() || !had_impacted_in_scope {
                return Ok(None);
            }
            return Ok(Some(finish_zero_run(self)));
        }

        // Order edited crates first for fail-fast feedback before downstream crates.
        let mut ordered_targets: Vec<(String, Option<String>)> =
            Vec::with_capacity(by_target.len());
        for c in edited_crates {
            for key in by_target.keys() {
                if &key.0 == c && !ordered_targets.contains(key) {
                    ordered_targets.push(key.clone());
                }
            }
        }
        for key in by_target.keys() {
            if !ordered_targets.contains(key) {
                ordered_targets.push(key.clone());
            }
        }

        let run_t0 = Instant::now();
        let mut tests_run = Vec::new();
        let mut tests_passed = Vec::new();
        let mut tests_failed = Vec::new();
        let mut session_passed = Vec::new();
        let mut combined_out = Vec::new();
        let mut all_ok = true;
        let mut exit_code = 0;

        for (cname, target) in &ordered_targets {
            let libtest_paths = &by_target[&(cname.clone(), target.clone())];
            let mut cmd = Command::new("cargo");
            cmd.arg("test").args(["-p", cname]);
            match target {
                Some(t) => {
                    cmd.args(["--test", t]);
                }
                None => {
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
                }
            }
            for flag in crate::check::cargo_lock_offline_flags(&self.root) {
                cmd.arg(flag);
            }
            if stream_opts.color {
                cmd.arg("--color=always");
            }
            cmd.arg("--").arg("--exact");
            if stream_opts.color && !has_color_arg(&filter.passthrough_flags) {
                cmd.args(["--color", "always"]);
            }
            for flag in &filter.passthrough_flags {
                cmd.arg(flag);
            }
            for p in libtest_paths {
                cmd.arg(p);
            }
            cmd.current_dir(&self.root);
            let (status, stdout, stderr_raw) =
                run_command_capturing(&mut cmd, stream_opts.sink, "cargo test (callgraph-scoped)")?;
            let ok = status.success();
            let (run, passed, failed) = parse_libtest_output(&stdout);

            // Case 3: Fail closed on compile/link failure (no tests executed) or if `libtest`
            // exited 0 while executing fewer tests than requested (e.g. `#[path = ...]` mismatch).
            if !ok && run.is_empty() && failed.is_empty() {
                return Ok(None);
            }
            if ok && run.len() < libtest_paths.len() {
                return Ok(None);
            }

            if !ok {
                all_ok = false;
                exit_code = status.code().unwrap_or(101);
            }
            for p in &passed {
                session_passed.push(p.clone());
                match target {
                    Some(t) => session_passed.push(format!("{cname}::test::{t}::{p}")),
                    None => session_passed.push(format!("{cname}::{p}")),
                }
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
            .filter(|t| {
                scope
                    .package
                    .as_ref()
                    .is_none_or(|pkg| pkg == &t.crate_name)
                    && !resolved_quals.contains(&t.qualified)
            })
            .map(|t| t.qualified.clone())
            .collect();

        for (p, _, fp) in updated_fps {
            if let Some(st) = read_stamp(p) {
                self.stamps.insert(p.clone(), st);
            }
            self.state.fingerprints.insert(p.clone(), fp.clone());
        }
        let _ = self.state.save();
        self.edits_handled += 1;
        let affected = self.affected_crates(edited_crates);
        self.test_session.record_hot_patch_test(
            scope,
            all_ok,
            &session_passed,
            &tests_failed,
            &affected,
        );

        Ok(Some(TestReport {
            mode: "daemon-callgraph-scoped".into(),
            elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            gate_ms,
            rustc_ms,
            cranelift_ms: 0.0,
            patch_ms: 0.0,
            run_ms,
            cache_hits: self.clif.hits,
            cache_misses: self.clif.misses,
            edited_crates: edited_crates.to_vec(),
            changed_fns: changed_fn_names.to_vec(),
            tests_run,
            tests_passed,
            tests_failed,
            tests_skipped,
            fallback_reason: None,
            ok: all_ok,
            exit_code,
            stderr: combined_out.join("\n"),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_test_only(
        &mut self,
        scope: &TestScope,
        filter: &TestFilter,
        updated_fps: Vec<(PathBuf, String, crate::gate::FileFingerprint)>,
        edited_crates: Vec<String>,
        changed_tests: Vec<(String, Option<String>, String, String)>,
        total_t0: Instant,
        gate_ms: f64,
        stream_opts: StreamOptions<'_>,
    ) -> Result<TestReport, String> {
        // Fail closed for bin files (`main.rs` or `src/bin/*`) inside mixed lib+bin crates:
        // `--lib` would skip bin tests and could false-green if lib.rs defines a same-named test.
        if self.has_mixed_bin_edit(&updated_fps) {
            return self.full_cargo_test(
                scope,
                "test-only edit in bin target of mixed lib+bin crate".into(),
                &[],
                true,
                false,
                total_t0,
                gate_ms,
                stream_opts,
            );
        }

        let run_t0 = Instant::now();
        let mut by_target: BTreeMap<(String, Option<String>), Vec<String>> = BTreeMap::new();
        let mut changed_cg_quals = BTreeSet::new();
        let mut changed_names = Vec::new();
        for (cname, test_target, libtest_path, cg_qual) in &changed_tests {
            if scope.package.as_ref().is_some_and(|pkg| pkg != cname) {
                continue;
            }
            if !filter.matches(libtest_path) {
                continue;
            }
            by_target
                .entry((cname.clone(), test_target.clone()))
                .or_default()
                .push(libtest_path.clone());
            changed_cg_quals.insert(cg_qual.clone());
            changed_names.push(cg_qual.clone());
        }

        let mut tests_run = Vec::new();
        let mut tests_passed = Vec::new();
        let mut tests_failed = Vec::new();
        let mut session_passed = Vec::new();
        let mut combined_out = Vec::new();
        let mut all_ok = true;
        let mut exit_code = 0;

        for ((cname, target), libtest_paths) in &by_target {
            let mut cmd = Command::new("cargo");
            cmd.arg("test").args(["-p", cname]);
            match target {
                Some(t) => {
                    cmd.args(["--test", t]);
                }
                None => {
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
                }
            }
            for flag in crate::check::cargo_lock_offline_flags(&self.root) {
                cmd.arg(flag);
            }
            if stream_opts.color {
                cmd.arg("--color=always");
            }
            cmd.arg("--").arg("--exact");
            if stream_opts.color && !has_color_arg(&filter.passthrough_flags) {
                cmd.args(["--color", "always"]);
            }
            for flag in &filter.passthrough_flags {
                cmd.arg(flag);
            }
            for p in libtest_paths {
                cmd.arg(p);
            }
            cmd.current_dir(&self.root);
            let (status, stdout, stderr_raw) =
                run_command_capturing(&mut cmd, stream_opts.sink, "cargo test (test-only)")?;
            let ok = status.success();
            let (run, passed, failed) = parse_libtest_output(&stdout);

            // Fail closed if `libtest` exited 0 while executing fewer tests than edited
            // (e.g., `#[path = ...]` module layout mismatch).
            if ok && run.len() < libtest_paths.len() {
                return self.full_cargo_test(
                    scope,
                    "test-only filter matched fewer tests than edited".into(),
                    &[],
                    true,
                    false,
                    total_t0,
                    gate_ms,
                    stream_opts,
                );
            }

            if !ok {
                all_ok = false;
                exit_code = status.code().unwrap_or(101);
            }
            for p in &passed {
                session_passed.push(p.clone());
                match target {
                    Some(t) => session_passed.push(format!("{cname}::test::{t}::{p}")),
                    None => session_passed.push(format!("{cname}::{p}")),
                }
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
            .filter(|t| {
                scope
                    .package
                    .as_ref()
                    .is_none_or(|pkg| pkg == &t.crate_name)
                    && !changed_cg_quals.contains(&t.qualified)
            })
            .map(|t| t.qualified.clone())
            .collect();

        let absorbed = if all_ok || !tests_failed.is_empty() {
            for (p, _, fp) in updated_fps {
                if let Some(st) = read_stamp(&p) {
                    self.stamps.insert(p.clone(), st);
                }
                self.state.fingerprints.insert(p, fp);
            }
            self.edits_handled += 1;
            self.affected_crates(&edited_crates)
        } else {
            BTreeSet::new()
        };
        self.test_session.record_hot_patch_test(
            scope,
            all_ok,
            &session_passed,
            &tests_failed,
            &absorbed,
        );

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

    #[allow(clippy::too_many_arguments)]
    fn full_cargo_test(
        &mut self,
        scope: &TestScope,
        reason: String,
        scoped_crates: &[String],
        refresh_state: bool,
        was_fallback: bool,
        total_t0: Instant,
        gate_ms: f64,
        stream_opts: StreamOptions<'_>,
    ) -> Result<TestReport, String> {
        let rustc_t0 = Instant::now();
        let mut cmd = Command::new("cargo");
        cmd.arg("test");
        if let Some(pkg) = &scope.package {
            cmd.args(["-p", pkg, "--tests"]);
        } else if scoped_crates.is_empty() {
            cmd.arg("--workspace");
        } else {
            for c in scoped_crates {
                cmd.args(["-p", c]);
            }
            cmd.arg("--tests");
        }
        for flag in crate::check::cargo_lock_offline_flags(&self.root) {
            cmd.arg(flag);
        }
        if stream_opts.color {
            cmd.arg("--color=always");
        }
        let add_libtest_color = stream_opts.color && !has_color_arg(&scope.test_args);
        if !scope.test_args.is_empty() || add_libtest_color {
            cmd.arg("--");
            if add_libtest_color {
                cmd.args(["--color", "always"]);
            }
            cmd.args(&scope.test_args);
        }
        cmd.current_dir(&self.root);
        let (status, stdout, stderr_raw) =
            run_command_capturing(&mut cmd, stream_opts.sink, "cargo test")?;
        let rustc_ms = rustc_t0.elapsed().as_secs_f64() * 1000.0;
        let ok = status.success();
        let exit_code = if ok {
            0
        } else {
            status.code().unwrap_or(101)
        };
        let (tests_run, tests_passed, tests_failed) = parse_libtest_output(&stdout);
        let combined = if stdout.is_empty() {
            stderr_raw
        } else if stderr_raw.is_empty() {
            stdout
        } else {
            format!("{stdout}\n{stderr_raw}")
        };
        let affected = if ok && refresh_state {
            let changed = self.refresh_after_fallback()?;
            if was_fallback && changed.is_empty() {
                self.state.crates.keys().cloned().collect()
            } else {
                self.affected_crates(&changed)
            }
        } else {
            BTreeSet::new()
        };
        let is_full_for_scope = scope.package.is_some() || scoped_crates.is_empty();
        self.test_session.record_full_test(
            scope,
            ok,
            is_full_for_scope,
            &tests_run,
            &tests_failed,
            &affected,
        );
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
        color: bool,
    ) -> Result<(bool, String), String> {
        if let (Some(drv), Some(cap)) = (
            self.driver.as_mut(),
            self.state.captured_rustc_for(cinfo),
        )
            && !target_fns.is_empty() && drv.is_compatible(cap)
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
        run_direct_rustc_check_with_color(&self.state, cinfo, scratch_dir, color)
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
            driver_ready: self.driver.as_ref().is_some_and(|drv| !drv.has_incompatible_compiler()),
            driver_issue: self.driver_issue.clone(),
            driver_path: self
                .driver
                .as_ref()
                .map(|d| d.binary_path().display().to_string()),
            rss_mb: current_rss_mb(),
            crates: self.state.crates.len(),
            tracked_files: self.state.fingerprints.len(),
            binary_id: current_binary_id(),
        }
    }
}

fn diff_changed_crates(old: &WorkspaceState, new: &WorkspaceState) -> Vec<String> {
    let mut changed = BTreeSet::new();
    for (path, new_fp) in &new.fingerprints {
        if old.fingerprints.get(path) != Some(new_fp)
            && let Some(cname) = new.file_to_crate.get(path)
        {
            changed.insert(cname.clone());
        }
    }
    for (path, cname) in &old.file_to_crate {
        if !new.file_to_crate.contains_key(path) {
            changed.insert(cname.clone());
        }
    }
    changed.into_iter().collect()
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

        let sock_writer = stream.try_clone().map_err(|e| format!("clone sock: {e}"))?;
        let sink_mutex = Mutex::new(sock_writer);

        let mut should_shutdown = false;
        let resp = match req {
            DaemonRequest::Check { color } | DaemonRequest::CheckScoped { color, .. } => {
                match worker.handle_check(color) {
                    Ok(r) => DaemonResponse::Check(r),
                    Err(e) => DaemonResponse::Error(e),
                }
            }
            DaemonRequest::Test {
                test_args,
                stream: do_stream,
                color,
            } => {
                let opts = StreamOptions {
                    sink: do_stream.then_some(&sink_mutex),
                    color,
                };
                match worker.handle_test(TestScope::new(None, test_args), opts) {
                    Ok(r) => DaemonResponse::Test(r),
                    Err(e) => DaemonResponse::Error(e),
                }
            }
            DaemonRequest::TestScoped {
                package,
                test_args,
                stream: do_stream,
                color,
            } => {
                let opts = StreamOptions {
                    sink: do_stream.then_some(&sink_mutex),
                    color,
                };
                match worker.handle_test(TestScope::new(Some(package), test_args), opts) {
                    Ok(r) => DaemonResponse::Test(r),
                    Err(e) => DaemonResponse::Error(e),
                }
            }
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
            hot_runner_thread: None,
            driver: None,
            driver_issue: None,
            edits_handled: 0,
            test_session: TestSession::default(),
        }))
    }

    pub(crate) fn check(&mut self) -> Result<CheckReport, String> {
        self.0.handle_check(false)
    }

    pub(crate) fn test(&mut self) -> Result<TestReport, String> {
        self.0
            .handle_test(TestScope::workspace(), StreamOptions::default())
    }

    pub(crate) fn test_scoped(
        &mut self,
        package: Option<&str>,
        test_args: &[&str],
    ) -> Result<TestReport, String> {
        self.0.handle_test(
            TestScope::new(
                package.map(str::to_string),
                test_args.iter().map(|s| (*s).to_string()).collect(),
            ),
            StreamOptions::default(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(pkg: Option<&str>, args: &[&str]) -> TestScope {
        TestScope::new(
            pkg.map(str::to_string),
            args.iter().map(|s| (*s).to_string()).collect(),
        )
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_string()).collect()
    }

    /// TLA+ Hazard (a): Per-crate baseline (`-p A` verifies `A` independently of `B`).
    #[test]
    fn per_crate_baseline_verifies_a_independently_of_b() {
        let mut session = TestSession::default();
        let scope_a = scope(Some("A"), &[]);
        let scope_b = scope(Some("B"), &[]);
        let scope_ws = scope(None, &[]);

        session.record_full_test(&scope_a, true, true, &[], &[], &set(&[]));

        assert_eq!(session.state_for(&scope_a), TestBaselineState::Verified);
        assert_eq!(
            session.no_change_action(&scope_a),
            NoChangeTestAction::ReuseGreen
        );
        assert!(session.can_hot_patch(&scope_a));

        // B and workspace remain Unverified (no false-green).
        assert_eq!(session.state_for(&scope_b), TestBaselineState::Unverified);
        assert!(matches!(
            session.no_change_action(&scope_b),
            NoChangeTestAction::FullScope(_)
        ));
        assert_eq!(session.state_for(&scope_ws), TestBaselineState::Unverified);
        assert!(matches!(
            session.no_change_action(&scope_ws),
            NoChangeTestAction::FullScope(_)
        ));
    }

    /// TLA+ Hazard (b): Cross-filter isolation (`(A, --skip slow)` pass does not verify `(A, [])`
    /// and demotes `(A, [])` when `A` was edited).
    #[test]
    fn cross_filter_isolation_does_not_verify_and_demotes_on_edit() {
        let mut session = TestSession::default();
        let a_all = scope(Some("A"), &[]);
        let a_fast = scope(Some("A"), &["--skip", "slow"]);

        // Passing (A, --skip slow) does NOT verify (A, []).
        session.record_full_test(&a_fast, true, true, &[], &[], &set(&[]));
        assert_eq!(session.state_for(&a_fast), TestBaselineState::Verified);
        assert_eq!(session.state_for(&a_all), TestBaselineState::Unverified);

        // Now verify (A, []) as well.
        session.record_full_test(&a_all, true, true, &[], &[], &set(&[]));
        assert_eq!(session.state_for(&a_all), TestBaselineState::Verified);

        // Edit A and pass (A, --skip slow), absorbing A -> (A, []) MUST be demoted to Unverified!
        session.record_full_test(&a_fast, true, true, &[], &[], &set(&["A"]));
        assert_eq!(session.state_for(&a_fast), TestBaselineState::Verified);
        assert_eq!(session.state_for(&a_all), TestBaselineState::Unverified);
        assert!(matches!(
            session.no_change_action(&a_all),
            NoChangeTestAction::FullScope(_)
        ));
    }

    /// TLA+ Hazard (c): Transitive rdep demotion (`A -> B`: verifying `B`, then editing `A`
    /// and running `check` or `test -p A`, demotes `B` to `Unverified`).
    #[test]
    fn transitive_rdep_demotion_demotes_b_when_a_is_absorbed() {
        let mut session = TestSession::default();
        let scope_a = scope(Some("A"), &[]);
        let scope_b = scope(Some("B"), &[]);
        let scope_c = scope(Some("C"), &[]); // independent crate
        let scope_ws = scope(None, &[]);

        for s in [&scope_a, &scope_b, &scope_c, &scope_ws] {
            session.record_full_test(s, true, true, &[], &[], &set(&[]));
            assert_eq!(session.state_for(s), TestBaselineState::Verified);
        }

        // Case 1: `carnage test -p A` absorbs A (affected = {A, B}).
        session.record_full_test(&scope_a, true, true, &[], &[], &set(&["A", "B"]));
        assert_eq!(session.state_for(&scope_a), TestBaselineState::Verified);
        assert_eq!(session.state_for(&scope_b), TestBaselineState::Unverified);
        assert_eq!(session.state_for(&scope_ws), TestBaselineState::Unverified);
        assert_eq!(session.state_for(&scope_c), TestBaselineState::Verified);

        // Re-verify B and workspace, then run `carnage check` absorbing A (affected = {A, B}).
        session.record_full_test(&scope_b, true, true, &[], &[], &set(&[]));
        session.record_full_test(&scope_ws, true, true, &[], &[], &set(&[]));
        session.demote_affected(&set(&["A", "B"]), None);
        assert_eq!(session.state_for(&scope_a), TestBaselineState::Unverified);
        assert_eq!(session.state_for(&scope_b), TestBaselineState::Unverified);
        assert_eq!(session.state_for(&scope_ws), TestBaselineState::Unverified);
        assert_eq!(session.state_for(&scope_c), TestBaselineState::Verified);
    }

    /// TLA+ Hazard (d): Cross-filter failure preservation (`(A, [])` failure is not cleared
    /// by `(A, --skip slow)` pass).
    #[test]
    fn cross_filter_failure_preservation() {
        let mut session = TestSession::default();
        let a_all = scope(Some("A"), &[]);
        let a_fast = scope(Some("A"), &["--skip", "slow"]);

        // (A, []) fails on slow_test.
        session.record_full_test(
            &a_all,
            false,
            true,
            &[],
            &["A::tests::slow_test".into()],
            &set(&[]),
        );
        assert_eq!(session.state_for(&a_all), TestBaselineState::Failed);
        assert!(session.failed_tests_for(&a_all).contains("A::tests::slow_test"));

        // (A, --skip slow) passes (even absorbing edits to A) -> (A, []) MUST stay Failed!
        session.record_full_test(&a_fast, true, true, &[], &[], &set(&["A"]));
        assert_eq!(session.state_for(&a_fast), TestBaselineState::Verified);
        assert_eq!(session.state_for(&a_all), TestBaselineState::Failed);
        assert!(session.failed_tests_for(&a_all).contains("A::tests::slow_test"));
        assert!(matches!(
            session.no_change_action(&a_all),
            NoChangeTestAction::FullScope(_)
        ));
    }

    #[test]
    fn test_filter_parses_skip_positional_exact_and_force_full() {
        let args: Vec<String> = ["--skip", "gpu::", "--skip=bench::", "frame::"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let f = TestFilter::parse(&args);
        assert!(!f.force_full);
        assert!(f.matches("frame::tests::step_ok"));
        assert!(!f.matches("gpu::frame::render"));
        assert!(!f.matches("bench::frame::perf"));
        assert!(!f.matches("look::tests::retone"));

        let exact_args: Vec<String> = ["--exact", "tests::t_one"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let ef = TestFilter::parse(&exact_args);
        assert!(ef.matches("tests::t_one"));
        assert!(!ef.matches("tests::t_one_extra"));

        let ignored_args: Vec<String> = ["--ignored"].iter().map(|s| (*s).to_string()).collect();
        assert!(TestFilter::parse(&ignored_args).force_full);
    }

    #[test]
    fn daemon_request_check_deserializes_with_default_color() {
        let req: DaemonRequest = serde_json::from_str(r#"{"Check":{}}"#).unwrap();
        assert!(matches!(req, DaemonRequest::Check { color: false }));

        let req_colored: DaemonRequest =
            serde_json::from_str(r#"{"Check":{"color":true}}"#).unwrap();
        assert!(matches!(req_colored, DaemonRequest::Check { color: true }));

        let scoped: DaemonRequest =
            serde_json::from_str(r#"{"CheckScoped":{"package":"spacetime"}}"#).unwrap();
        assert!(matches!(
            scoped,
            DaemonRequest::CheckScoped {
                package,
                color: false,
            } if package == "spacetime"
        ));
    }

    #[test]
    fn daemon_request_test_deserializes_with_default_test_args() {
        let req: DaemonRequest = serde_json::from_str(r#"{"Test":{}}"#).unwrap();
        assert!(matches!(
            req,
            DaemonRequest::Test {
                test_args,
                stream: false,
                color: false,
            } if test_args.is_empty()
        ));

        let scoped: DaemonRequest =
            serde_json::from_str(r#"{"TestScoped":{"package":"spacetime"}}"#).unwrap();
        assert!(matches!(
            scoped,
            DaemonRequest::TestScoped {
                package,
                test_args,
                stream: false,
                color: false,
            } if package == "spacetime" && test_args.is_empty()
        ));

        let with_args: DaemonRequest = serde_json::from_str(
            r#"{"TestScoped":{"package":"spacetime","test_args":["--skip","gpu::"],"stream":true,"color":true}}"#,
        )
        .unwrap();
        assert!(matches!(
            with_args,
            DaemonRequest::TestScoped {
                package,
                test_args,
                stream: true,
                color: true,
            } if package == "spacetime" && test_args == vec!["--skip", "gpu::"]
        ));
    }

    #[test]
    fn stream_chunk_serde_roundtrip() {
        let out_chunk = DaemonResponse::StreamChunk {
            is_stderr: false,
            data: "test a::b ... \x1b[32mok\x1b[0m\n".into(),
        };
        let encoded = serde_json::to_string(&out_chunk).unwrap();
        let decoded: DaemonResponse = serde_json::from_str(&encoded).unwrap();
        assert!(matches!(
            decoded,
            DaemonResponse::StreamChunk {
                is_stderr: false,
                data,
            } if data == "test a::b ... \x1b[32mok\x1b[0m\n"
        ));

        let err_chunk = DaemonResponse::StreamChunk {
            is_stderr: true,
            data: "   Compiling app v0.1.0\n".into(),
        };
        let encoded_err = serde_json::to_string(&err_chunk).unwrap();
        let decoded_err: DaemonResponse = serde_json::from_str(&encoded_err).unwrap();
        assert!(matches!(
            decoded_err,
            DaemonResponse::StreamChunk {
                is_stderr: true,
                data,
            } if data == "   Compiling app v0.1.0\n"
        ));
    }

    #[test]
    fn send_request_streaming_receives_chunks_then_final_response() {
        #[allow(clippy::disallowed_types)]
        let uniq = format!(
            "carnage_stream_sock_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let ws = std::env::temp_dir().join(&uniq);
        fs::create_dir_all(&ws).unwrap();
        let sock = socket_path(&ws);
        let _ = fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();

        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let req: DaemonRequest = serde_json::from_str(&req_line).unwrap();
            assert!(matches!(
                req,
                DaemonRequest::Test {
                    stream: true,
                    color: true,
                    ..
                }
            ));

            let chunks = [
                DaemonResponse::StreamChunk {
                    is_stderr: true,
                    data: "   Compiling demo v0.1.0\n".into(),
                },
                DaemonResponse::StreamChunk {
                    is_stderr: false,
                    data: "test demo::ok ... ok\n".into(),
                },
                DaemonResponse::Ack("done".into()),
            ];
            for msg in &chunks {
                writeln!(conn, "{}", serde_json::to_string(msg).unwrap()).unwrap();
                conn.flush().unwrap();
            }
        });

        let mut received: Vec<(bool, String)> = Vec::new();
        let final_resp = send_request_streaming(
            &ws,
            &DaemonRequest::Test {
                test_args: Vec::new(),
                stream: true,
                color: true,
            },
            |is_stderr, data| {
                received.push((is_stderr, data.to_string()));
            },
        )
        .unwrap();

        server.join().unwrap();
        assert_eq!(
            received,
            vec![
                (true, "   Compiling demo v0.1.0\n".to_string()),
                (false, "test demo::ok ... ok\n".to_string()),
            ]
        );
        assert!(matches!(final_resp, DaemonResponse::Ack(msg) if msg == "done"));

        let _ = fs::remove_file(&sock);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn parse_libtest_output_strips_ansi_colors() {
        let stdout = "\
running 2 tests
test sub::tests::alpha ... \x1b[32mok\x1b[0m
test sub::tests::beta ... \x1b[31mFAILED\x1b[0m
";
        let (run, passed, failed) = parse_libtest_output(stdout);
        assert_eq!(run, vec!["sub::tests::alpha", "sub::tests::beta"]);
        assert_eq!(passed, vec!["sub::tests::alpha"]);
        assert_eq!(failed, vec!["sub::tests::beta"]);
    }

    #[test]
    fn format_fast_path_output_no_change_and_hot_patch() {
        let no_change = TestReport {
            mode: "daemon-no-change".into(),
            elapsed_ms: 1.2,
            gate_ms: 1.0,
            rustc_ms: 0.0,
            cranelift_ms: 0.0,
            patch_ms: 0.0,
            run_ms: 0.0,
            cache_hits: 0,
            cache_misses: 0,
            edited_crates: Vec::new(),
            changed_fns: Vec::new(),
            tests_run: Vec::new(),
            tests_passed: Vec::new(),
            tests_failed: Vec::new(),
            tests_skipped: vec!["a::t1".into(), "a::t2".into(), "a::t3".into()],
            fallback_reason: None,
            ok: true,
            exit_code: 0,
            stderr: String::new(),
        };
        assert_eq!(
            format_fast_path_test_output(&no_change, false).as_deref(),
            Some("test result: ok. 0 run (3 cached); 0 failed; 0 ignored; finished in 0.00s\n")
        );
        assert_eq!(
            format_fast_path_test_output(&no_change, true).as_deref(),
            Some("test result: \x1b[32mok\x1b[0m. 0 run (3 cached); 0 failed; 0 ignored; finished in 0.00s\n")
        );

        let hot_patch_ok = TestReport {
            mode: "daemon-hot-patch".into(),
            elapsed_ms: 48.0,
            gate_ms: 2.0,
            rustc_ms: 35.0,
            cranelift_ms: 0.5,
            patch_ms: 0.01,
            run_ms: 10.0,
            cache_hits: 1,
            cache_misses: 0,
            edited_crates: vec!["a".into()],
            changed_fns: vec!["a::f".into()],
            tests_run: vec!["a::tests::t1".into(), "a::tests::t2".into()],
            tests_passed: vec!["a::tests::t1".into(), "a::tests::t2".into()],
            tests_failed: Vec::new(),
            tests_skipped: vec!["a::tests::t3".into(), "a::tests::t4".into()],
            fallback_reason: None,
            ok: true,
            exit_code: 0,
            stderr: String::new(),
        };
        assert_eq!(
            format_fast_path_test_output(&hot_patch_ok, false).as_deref(),
            Some(
                "test a::tests::t1 ... ok\n\
                 test a::tests::t2 ... ok\n\
                 \n\
                 test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.01s\n"
            )
        );
        assert_eq!(
            format_fast_path_test_output(&hot_patch_ok, true).as_deref(),
            Some(
                "test a::tests::t1 ... \x1b[32mok\x1b[0m\n\
                 test a::tests::t2 ... \x1b[32mok\x1b[0m\n\
                 \n\
                 test result: \x1b[32mok\x1b[0m. 2 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.01s\n"
            )
        );

        let hot_patch_fail = TestReport {
            tests_passed: vec!["a::tests::t1".into()],
            tests_failed: vec!["a::tests::t2".into()],
            ok: false,
            exit_code: 101,
            ..hot_patch_ok
        };
        assert_eq!(
            format_fast_path_test_output(&hot_patch_fail, true).as_deref(),
            Some(
                "test a::tests::t1 ... \x1b[32mok\x1b[0m\n\
                 test a::tests::t2 ... \x1b[31mFAILED\x1b[0m\n\
                 \n\
                 test result: \x1b[31mFAILED\x1b[0m. 1 passed; 1 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.01s\n"
            )
        );

        let cargo_mode = TestReport {
            mode: "fallback-full-test".into(),
            ..no_change
        };
        assert!(format_fast_path_test_output(&cargo_mode, false).is_none());
    }

    #[test]
    fn e2e_per_scope_test_args_forwarding_and_demotion() {
        let ws = std::env::temp_dir().join(format!(
            "carnage_e2e_per_scope_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("crate_a/src")).unwrap();
        fs::create_dir_all(ws.join("crate_b/src")).unwrap();

        fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crate_a\", \"crate_b\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            ws.join("crate_a/Cargo.toml"),
            "[package]\nname = \"crate_a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            ws.join("crate_b/Cargo.toml"),
            "[package]\nname = \"crate_b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ncrate_a = { path = \"../crate_a\" }\n",
        )
        .unwrap();

        let a_lib = ws.join("crate_a/src/lib.rs");
        let a_src = r#"pub fn val() -> i64 { 1 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fast_ok() { assert_eq!(val(), 1); }
    #[test]
    fn slow_ok() { assert_eq!(val(), 1); }
}
"#;
        fs::write(&a_lib, a_src).unwrap();
        fs::write(
            ws.join("crate_b/src/lib.rs"),
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn b_uses_a() { assert_eq!(crate_a::val(), 1); }\n}\n",
        )
        .unwrap();

        let mut daemon = TestDaemonHarness::new(&ws).unwrap();

        // 1. `-p crate_a -- --skip slow_` runs only `fast_ok` and verifies that scope.
        let r1 = daemon
            .test_scoped(Some("crate_a"), &["--skip", "slow_"])
            .unwrap();
        assert!(r1.ok, "r1 failed: {}", r1.stderr);
        assert_eq!(r1.tests_run, vec!["tests::fast_ok"]);

        // 2. Repeating the same scope with no edits returns ReuseGreen (`daemon-no-change`).
        let r2 = daemon
            .test_scoped(Some("crate_a"), &["--skip", "slow_"])
            .unwrap();
        assert!(r2.ok);
        assert_eq!(r2.mode, "daemon-no-change");

        // 3. Running `-p crate_a` (unfiltered) does NOT reuse green — runs both tests.
        let r3 = daemon.test_scoped(Some("crate_a"), &[]).unwrap();
        assert!(r3.ok, "r3 failed: {}", r3.stderr);
        assert_eq!(r3.mode, "fallback-full-test");
        assert_eq!(r3.tests_run.len(), 2);

        // 4. Verify `crate_b`, then edit `crate_a` and run `check` -> `crate_b` is demoted.
        let rb = daemon.test_scoped(Some("crate_b"), &[]).unwrap();
        assert!(rb.ok, "rb failed: {}", rb.stderr);
        assert_eq!(
            daemon.test_scoped(Some("crate_b"), &[]).unwrap().mode,
            "daemon-no-change"
        );

        let a_edited = a_src.replace("pub fn val() -> i64 { 1 }", "pub fn val() -> i64 { 2 }");
        fs::write(&a_lib, &a_edited).unwrap();
        // `test -p crate_b` must NOT return ReuseGreen (sees unabsorbed edit in dep crate_a).
        let rb_after = daemon.test_scoped(Some("crate_b"), &[]).unwrap();
        assert!(!rb_after.ok, "crate_b must fail when crate_a::val() changed to 2");
        assert_ne!(rb_after.mode, "daemon-no-change");

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn test_filter_preserves_passthrough_flags() {
        let args: Vec<String> = [
            "--skip",
            "gpu::",
            "--nocapture",
            "--test-threads",
            "1",
            "--color=never",
            "sub::",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let f = TestFilter::parse(&args);
        assert!(!f.force_full);
        assert_eq!(f.include, vec!["sub::"]);
        assert_eq!(f.skip, vec!["gpu::"]);
        assert_eq!(
            f.passthrough_flags,
            vec!["--nocapture", "--test-threads", "1", "--color=never"]
        );
    }

    #[test]
    fn e2e_path_b_callgraph_scoped_submodule_pass_fail_and_skip_demotion() {
        let ws = std::env::temp_dir().join(format!(
            "carnage_e2e_path_b_scoped_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("app/src")).unwrap();

        fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"app\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            ws.join("app/Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();

        fs::write(
            ws.join("app/src/lib.rs"),
            r#"pub mod sub;

pub fn unrelated_val() -> i64 { 7 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_ok() { assert_eq!(unrelated_val(), 7); }
}
"#,
        )
        .unwrap();

        let sub_rs = ws.join("app/src/sub.rs");
        let sub_src = r#"pub struct Foo {
    pub x: i64,
}

impl Foo {
    pub fn bar(&self) -> i64 {
        self.x + 1
    }

    pub fn gpu_only(&self) -> i64 {
        self.x * 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_works() {
        let f = Foo { x: 41 };
        assert_eq!(f.bar(), 42);
    }

    #[test]
    fn gpu_render_works() {
        let f = Foo { x: 21 };
        assert_eq!(f.gpu_only(), 42);
    }
}
"#;
        fs::write(&sub_rs, sub_src).unwrap();

        let mut daemon = TestDaemonHarness::new(&ws).unwrap();

        // 1. Establish Verified baseline for unfiltered `-p app` (runs all 3 tests).
        let base = daemon.test_scoped(Some("app"), &[]).unwrap();
        assert!(base.ok, "baseline failed: {}", base.stderr);
        assert_eq!(base.mode, "fallback-full-test");
        assert_eq!(base.tests_run.len(), 3);

        // 2. Submodule production body edit (`impl Foo { pub fn bar() }` in `src/sub.rs`)
        //    must run ONLY `sub::tests::bar_works` via `daemon-callgraph-scoped`, skipping
        //    `tests::unrelated_ok` and `sub::tests::gpu_render_works`.
        let sub_pass_edit = sub_src.replace("self.x + 1", "self.x + (2 - 1)");
        fs::write(&sub_rs, &sub_pass_edit).unwrap();
        let r_pass = daemon.test_scoped(Some("app"), &[]).unwrap();
        assert!(r_pass.ok, "scoped pass failed: {}", r_pass.stderr);
        assert_eq!(r_pass.mode, "daemon-callgraph-scoped");
        assert_eq!(r_pass.tests_run, vec!["sub::tests::bar_works"]);
        assert_eq!(r_pass.tests_passed, vec!["sub::tests::bar_works"]);
        assert!(r_pass.tests_failed.is_empty());
        assert!(r_pass
            .tests_skipped
            .iter()
            .any(|t| t == "app::tests::unrelated_ok"));
        assert!(r_pass
            .tests_skipped
            .iter()
            .any(|t| t == "app::sub::tests::gpu_render_works"));

        // 3. Breaking `Foo::bar()` must fail in `daemon-callgraph-scoped` with 0 false greens.
        let sub_break_edit = sub_src.replace("self.x + 1", "self.x + 9999");
        fs::write(&sub_rs, &sub_break_edit).unwrap();
        let r_fail = daemon.test_scoped(Some("app"), &[]).unwrap();
        assert!(!r_fail.ok, "broken Foo::bar() must fail");
        assert_eq!(r_fail.mode, "daemon-callgraph-scoped");
        assert_eq!(r_fail.tests_failed, vec!["sub::tests::bar_works"]);

        // Fixing `Foo::bar()` re-runs the open failed test via `daemon-callgraph-scoped` and
        // transitions the scope back to Verified.
        let sub_fix_edit = sub_src.replace("self.x + 1", "self.x + (3 - 2)");
        fs::write(&sub_rs, &sub_fix_edit).unwrap();
        let r_fix = daemon.test_scoped(Some("app"), &[]).unwrap();
        assert!(r_fix.ok, "fixed Foo::bar() failed: {}", r_fix.stderr);
        assert_eq!(r_fix.mode, "daemon-callgraph-scoped");
        assert_eq!(r_fix.tests_passed, vec!["sub::tests::bar_works"]);

        // 4. Verify `--skip gpu_` scope as well, then edit `Foo::gpu_only()` (only called by
        //    the skipped test `sub::tests::gpu_render_works`).
        let skip_base = daemon
            .test_scoped(Some("app"), &["--skip", "gpu_"])
            .unwrap();
        assert!(skip_base.ok, "skip_base failed: {}", skip_base.stderr);
        assert_eq!(skip_base.tests_run.len(), 2);

        let sub_gpu_edit = sub_fix_edit.replace("self.x * 2", "self.x * 999");
        fs::write(&sub_rs, &sub_gpu_edit).unwrap();

        // Under `--skip gpu_`, `daemon-callgraph-scoped` runs 0 tests and succeeds,
        // while demoting the unfiltered `(app, [])` scope to Unverified!
        let r_skip = daemon
            .test_scoped(Some("app"), &["--skip", "gpu_"])
            .unwrap();
        assert!(r_skip.ok, "r_skip failed: {}", r_skip.stderr);
        assert_eq!(r_skip.mode, "daemon-callgraph-scoped");
        assert!(r_skip.tests_run.is_empty());

        // Unfiltered `(app, [])` MUST be demoted to Unverified and catch the broken `gpu_only()`!
        let r_unfiltered = daemon.test_scoped(Some("app"), &[]).unwrap();
        assert!(
            !r_unfiltered.ok,
            "unfiltered scope must fail on broken gpu_only()"
        );
        assert_eq!(r_unfiltered.mode, "fallback-full-test");
        assert_eq!(r_unfiltered.tests_failed, vec!["sub::tests::gpu_render_works"]);

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn e2e_path_b_skips_cfg_disabled_phantom_tests_without_double_run() {
        let ws = std::env::temp_dir().join(format!(
            "carnage_e2e_path_b_cfg_phantom_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("phantom_app/src")).unwrap();

        fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"phantom_app\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            ws.join("phantom_app/Cargo.toml"),
            "[package]\nname = \"phantom_app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();

        fs::write(
            ws.join("phantom_app/src/lib.rs"),
            r#"pub mod sub;

pub fn unrelated_val() -> i64 { 7 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrelated_ok() { assert_eq!(unrelated_val(), 7); }
}
"#,
        )
        .unwrap();

        let sub_rs = ws.join("phantom_app/src/sub.rs");
        let sub_src = r#"pub struct Calc {
    pub x: i64,
}

impl Calc {
    pub fn compute(&self) -> i64 {
        self.x + 1
    }

    pub fn phantom_only(&self) -> i64 {
        self.x * 3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_test() {
        let c = Calc { x: 41 };
        assert_eq!(c.compute(), 42);
    }

    #[allow(unexpected_cfgs)]
    #[cfg(never_enabled)]
    #[test]
    fn phantom_test() {
        let c = Calc { x: 41 };
        assert_eq!(c.compute(), 42);
    }

    #[allow(unexpected_cfgs)]
    #[cfg(never_enabled)]
    #[test]
    fn phantom_only_test() {
        let c = Calc { x: 14 };
        assert_eq!(c.phantom_only(), 42);
    }
}
"#;
        fs::write(&sub_rs, sub_src).unwrap();

        let mut daemon = TestDaemonHarness::new(&ws).unwrap();

        // 1. Establish Verified baseline: only the 2 compiled tests (`unrelated_ok`, `real_test`) run.
        let base = daemon.test_scoped(Some("phantom_app"), &[]).unwrap();
        assert!(base.ok, "baseline failed: {}", base.stderr);
        assert_eq!(base.mode, "fallback-full-test");
        assert_eq!(base.tests_run.len(), 2);

        // 2. Edit `Calc::compute()`, which is called by both compiled `real_test` and
        //    `#[cfg(never_enabled)] phantom_test`. Path B must filter out `phantom_test`
        //    using `baseline_known_tests` and succeed in `daemon-callgraph-scoped` without
        //    falling back to `full_cargo_test`.
        let sub_edit = sub_src.replace("self.x + 1", "self.x + (2 - 1)");
        fs::write(&sub_rs, &sub_edit).unwrap();
        let r = daemon.test_scoped(Some("phantom_app"), &[]).unwrap();
        assert!(r.ok, "scoped run failed: {}", r.stderr);
        assert_eq!(r.mode, "daemon-callgraph-scoped");
        assert!(r.fallback_reason.is_none());
        assert_eq!(r.tests_run, vec!["sub::tests::real_test"]);
        assert_eq!(r.tests_passed, vec!["sub::tests::real_test"]);
        assert!(r.tests_failed.is_empty());

        // 3. Edit `Calc::phantom_only()`, which is called ONLY by `#[cfg(never_enabled)] phantom_only_test`.
        //    Filtering removes all tests from `by_crate`; with no open failures and an impacted test
        //    in scope, Path B returns a 0-run `daemon-callgraph-scoped` pass.
        let sub_edit2 = sub_edit.replace("self.x * 3", "self.x * (6 / 2)");
        fs::write(&sub_rs, &sub_edit2).unwrap();
        let r2 = daemon.test_scoped(Some("phantom_app"), &[]).unwrap();
        assert!(r2.ok, "phantom-only scoped run failed: {}", r2.stderr);
        assert_eq!(r2.mode, "daemon-callgraph-scoped");
        assert!(r2.fallback_reason.is_none());
        assert!(r2.tests_run.is_empty());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn check_and_test_write_zero_files_to_workspace_dot_carnage() {
        #[allow(clippy::disallowed_types)]
        let uniq = format!(
            "carnage-no-repo-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let ws = std::env::temp_dir().join(&uniq);
        let crate_dir = ws.join("sample");
        fs::create_dir_all(crate_dir.join("src")).unwrap();
        fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nresolver = \"2\"\nmembers = [\"sample\"]\n",
        )
        .unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let lib_rs = crate_dir.join("src/lib.rs");
        let orig = r#"pub fn add_one(x: i32) -> i32 {
    x + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn works() {
        assert_eq!(add_one(41), 42);
    }
}
"#;
        fs::write(&lib_rs, orig).unwrap();

        let mut daemon = TestDaemonHarness::new(&ws).unwrap();

        // 1. Baseline test run.
        let t0 = daemon.test().unwrap();
        assert!(t0.ok, "baseline test failed: {}", t0.stderr);
        assert!(
            !ws.join(".carnage").exists(),
            "daemon test must not create ws/.carnage"
        );

        // 2. Concrete body edit -> daemon check + daemon test.
        let edit1 = orig.replace("x + 1", "x + (2 - 1)");
        fs::write(&lib_rs, &edit1).unwrap();
        let c1 = daemon.check().unwrap();
        assert!(c1.ok, "daemon check failed: {}", c1.stderr);
        assert!(
            !ws.join(".carnage").exists(),
            "daemon check must not create ws/.carnage"
        );

        let edit2 = orig.replace("x + 1", "x + (3 - 2)");
        fs::write(&lib_rs, &edit2).unwrap();
        let t1 = daemon.test().unwrap();
        assert!(t1.ok, "daemon scoped test failed: {}", t1.stderr);
        assert!(
            !ws.join(".carnage").exists(),
            "daemon scoped test must not create ws/.carnage"
        );

        // 3. Direct `check::run_check` warm fast-path (writes state.json + scratch/ into cache_dir).
        let state = WorkspaceState::discover(&ws).unwrap();
        state.save().unwrap();
        let edit3 = orig.replace("x + 1", "x + (4 - 3)");
        fs::write(&lib_rs, &edit3).unwrap();
        let c2 = crate::check::run_check(&ws).unwrap();
        assert!(c2.ok, "run_check failed: {}", c2.stderr);
        assert_eq!(c2.mode, "body-only");

        // Zero files in ws/.carnage/; cache artifacts live strictly under cache_dir(&ws).
        assert!(
            !ws.join(".carnage").exists(),
            "ws/.carnage must not exist after check and test"
        );
        let cache = crate::workspace::cache_dir(&ws);
        assert!(cache.join("state.json").is_file());
        assert!(cache.join("scratch").is_dir());

        let _ = fs::remove_dir_all(&cache);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn e2e_integration_tests_discovered_scoped_and_never_false_green() {
        #[allow(clippy::disallowed_types)]
        let uniq = format!(
            "carnage_e2e_integration_tests_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let ws = std::env::temp_dir().join(&uniq);
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join("calc_crate/src")).unwrap();
        fs::create_dir_all(ws.join("calc_crate/tests")).unwrap();

        fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"calc_crate\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            ws.join("calc_crate/Cargo.toml"),
            "[package]\nname = \"calc_crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();

        let lib_rs = ws.join("calc_crate/src/lib.rs");
        let lib_src = r#"pub fn calc(x: i64) -> i64 {
    x + 1
}

pub fn unrelated() -> i64 {
    7
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_unrelated_ok() {
        assert_eq!(unrelated(), 7);
    }
}
"#;
        fs::write(&lib_rs, lib_src).unwrap();

        let integ_rs = ws.join("calc_crate/tests/integration.rs");
        let integ_src = r#"#[test]
fn integration_calc_works() {
    assert_eq!(calc_crate::calc(41), 42);
}
"#;
        fs::write(&integ_rs, integ_src).unwrap();

        let other_rs = ws.join("calc_crate/tests/other.rs");
        fs::write(
            &other_rs,
            r#"#[test]
fn other_unrelated_works() {
    assert_eq!(calc_crate::unrelated(), 7);
}
"#,
        )
        .unwrap();

        let mut daemon = TestDaemonHarness::new(&ws).unwrap();

        // (a) Baseline `carnage test -p calc_crate` runs unit tests + tests/integration.rs + tests/other.rs.
        let base = daemon.test_scoped(Some("calc_crate"), &[]).unwrap();
        assert!(base.ok, "baseline failed: {}", base.stderr);
        assert_eq!(base.mode, "fallback-full-test");
        assert!(
            base.tests_run.iter().any(|t| t == "tests::unit_unrelated_ok"),
            "missing unit test in baseline: {:?}",
            base.tests_run
        );
        assert!(
            base.tests_run.iter().any(|t| t == "integration_calc_works"),
            "missing integration.rs test in baseline: {:?}",
            base.tests_run
        );
        assert!(
            base.tests_run.iter().any(|t| t == "other_unrelated_works"),
            "missing other.rs test in baseline: {:?}",
            base.tests_run
        );
        assert_eq!(base.tests_run.len(), 3);

        // (b) Breaking `calc()` in `src/lib.rs` MUST FAIL and report `integration_calc_works`
        //     (0 false greens!), while callgraph-scoping skips `tests/other.rs`.
        let lib_broken = lib_src.replace("x + 1", "x + 999");
        fs::write(&lib_rs, &lib_broken).unwrap();
        let r_fail = daemon.test_scoped(Some("calc_crate"), &[]).unwrap();
        assert!(!r_fail.ok, "broken calc() must fail integration test!");
        assert_eq!(r_fail.mode, "daemon-callgraph-scoped");
        assert_eq!(r_fail.tests_failed, vec!["integration_calc_works"]);
        assert!(
            !r_fail
                .tests_run
                .iter()
                .any(|t| t == "other_unrelated_works"),
            "unrelated tests/other.rs should be skipped, ran: {:?}",
            r_fail.tests_run
        );
        assert!(
            r_fail
                .tests_skipped
                .iter()
                .any(|t| t == "calc_crate::test::other::other_unrelated_works"),
            "tests/other.rs should be in tests_skipped: {:?}",
            r_fail.tests_skipped
        );

        // (c) Fixing `calc()` recovers green and enables ReuseGreen.
        let lib_fixed = lib_src.replace("x + 1", "x + (2 - 1)");
        fs::write(&lib_rs, &lib_fixed).unwrap();
        let r_fix = daemon.test_scoped(Some("calc_crate"), &[]).unwrap();
        assert!(r_fix.ok, "fixed calc() failed: {}", r_fix.stderr);
        assert_eq!(r_fix.mode, "daemon-callgraph-scoped");
        assert_eq!(r_fix.tests_passed, vec!["integration_calc_works"]);

        let r_reuse = daemon.test_scoped(Some("calc_crate"), &[]).unwrap();
        assert!(r_reuse.ok);
        assert_eq!(r_reuse.mode, "daemon-no-change");

        // (d) Breaking an assertion inside `tests/integration.rs` invalidates ReuseGreen
        //     and fails `carnage test`.
        let integ_broken = integ_src.replace("42", "999");
        fs::write(&integ_rs, &integ_broken).unwrap();
        let r_integ_fail = daemon.test_scoped(Some("calc_crate"), &[]).unwrap();
        assert!(
            !r_integ_fail.ok,
            "broken assertion in tests/integration.rs must fail!"
        );
        assert_ne!(r_integ_fail.mode, "daemon-no-change");
        assert_eq!(r_integ_fail.tests_failed, vec!["integration_calc_works"]);

        // Re-running with no further edits must NOT return ReuseGreen while failed.
        let r_still_fail = daemon.test_scoped(Some("calc_crate"), &[]).unwrap();
        assert!(!r_still_fail.ok);
        assert_ne!(r_still_fail.mode, "daemon-no-change");

        let _ = fs::remove_dir_all(crate::workspace::cache_dir(&ws));
        let _ = fs::remove_dir_all(&ws);
    }
}
