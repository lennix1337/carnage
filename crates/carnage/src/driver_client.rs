use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::workspace::CapturedRustc;

#[derive(Debug, Serialize)]
struct DriverRequest<'a> {
    args: &'a [String],
    env: &'a BTreeMap<String, String>,
    cwd: &'a Path,
    target_fns: &'a [String],
    edited_files: &'a [PathBuf],
    stub_siblings: bool,
    query_graph: bool,
}

#[derive(Debug, Deserialize)]
pub struct DriverResponse {
    pub ok: bool,
    pub targeted: bool,
    pub error: Option<String>,
    #[serde(default)]
    pub call_edges: Vec<(String, String)>,
    #[serde(default)]
    pub sig_hashes: BTreeMap<String, String>,
}

/// Persistent client for the optional nightly `carnage-driver` in-process `rustc_driver` worker.
/// Redirects child stderr to a scratch log file per session so OS pipe deadlocks are impossible.
pub struct DriverClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr_log: PathBuf,
}

impl Drop for DriverClient {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "QUIT");
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn locate_driver_binary() -> Option<PathBuf> {
    if let Ok(p) = env::var("CARNAGE_DRIVER_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent() {
            let sibling = dir.join("carnage-driver");
            if sibling.is_file() {
                return Some(sibling);
            }
            // Repo layout: target/release/carnage -> crates/carnage-driver/target/release/carnage-driver
            if let Some(repo_root) = dir.parent().and_then(|p| p.parent()) {
                let candidate =
                    repo_root.join("crates/carnage-driver/target/release/carnage-driver");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    None
}

fn build_driver_args(cap: &CapturedRustc, lib_name: &str, scratch_dir: &Path) -> Vec<String> {
    let mut args = Vec::with_capacity(cap.args.len() + 4);
    args.push(cap.rustc.clone());
    let mut i = 0;
    while i < cap.args.len() {
        let a = &cap.args[i];
        if a == "--out-dir" || a == "-o" {
            i += 2;
            continue;
        }
        if a == "-C"
            && let Some(next) = cap.args.get(i + 1)
            && (next.starts_with("incremental=") || next.starts_with("extra-filename="))
        {
            i += 2;
            continue;
        }
        if a.starts_with("--emit=")
            || a.starts_with("--error-format=")
            || a.starts_with("--json=")
            || a.starts_with("-Cincremental=")
            || a.starts_with("-Cextra-filename=")
        {
            i += 1;
            continue;
        }
        args.push(a.clone());
        i += 1;
    }
    args.push("--emit=metadata".into());
    args.push("-o".into());
    args.push(
        scratch_dir
            .join(format!("lib{lib_name}_drv.rmeta"))
            .to_string_lossy()
            .into_owned(),
    );
    args
}

impl DriverClient {
    pub fn spawn(scratch_dir: &Path) -> Option<Self> {
        let bin = locate_driver_binary()?;
        let _ = fs::create_dir_all(scratch_dir);
        let stderr_log = scratch_dir.join("carnage-driver.stderr.log");
        #[allow(clippy::disallowed_types)]
        let err_file = File::create(&stderr_log).ok()?;

        let mut child = Command::new(&bin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(err_file))
            .spawn()
            .ok()?;
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        Some(Self {
            child,
            stdin,
            stdout,
            stderr_log,
        })
    }

    /// Check whether a captured `rustc` invocation is ABI-compatible with nightly `carnage-driver`.
    pub fn is_compatible(cap: &CapturedRustc) -> bool {
        cap.rustc.contains("nightly")
    }

    pub fn check_targeted(
        &mut self,
        cap: &CapturedRustc,
        lib_name: &str,
        scratch_dir: &Path,
        target_fns: &[String],
        edited_files: &[PathBuf],
    ) -> Result<(DriverResponse, String), String> {
        let args = build_driver_args(cap, lib_name, scratch_dir);

        let stderr_offset = fs::metadata(&self.stderr_log).map(|m| m.len()).unwrap_or(0);
        let req = DriverRequest {
            args: &args,
            env: &cap.env,
            cwd: &cap.cwd,
            target_fns,
            edited_files,
            stub_siblings: true,
            query_graph: false,
        };
        let line = serde_json::to_string(&req).map_err(|e| format!("encode driver req: {e}"))?;
        writeln!(self.stdin, "{line}").map_err(|e| format!("write driver req: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("flush driver req: {e}"))?;

        let mut resp_line = String::new();
        self.stdout
            .read_line(&mut resp_line)
            .map_err(|e| format!("read driver resp: {e}"))?;
        let resp: DriverResponse =
            serde_json::from_str(&resp_line).map_err(|e| format!("decode driver resp: {e}"))?;

        let stderr_delta = fs::read(&self.stderr_log)
            .ok()
            .and_then(|bytes| {
                let start = (stderr_offset as usize).min(bytes.len());
                String::from_utf8(bytes[start..].to_vec()).ok()
            })
            .unwrap_or_default();

        Ok((resp, stderr_delta))
    }

    pub fn query_crate_graph(
        &mut self,
        cap: &CapturedRustc,
        lib_name: &str,
        scratch_dir: &Path,
    ) -> Result<DriverResponse, String> {
        let args = build_driver_args(cap, lib_name, scratch_dir);
        let req = DriverRequest {
            args: &args,
            env: &cap.env,
            cwd: &cap.cwd,
            target_fns: &[],
            edited_files: &[],
            stub_siblings: false,
            query_graph: true,
        };
        let line = serde_json::to_string(&req).map_err(|e| format!("encode driver req: {e}"))?;
        writeln!(self.stdin, "{line}").map_err(|e| format!("write driver req: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("flush driver req: {e}"))?;

        let mut resp_line = String::new();
        self.stdout
            .read_line(&mut resp_line)
            .map_err(|e| format!("read driver resp: {e}"))?;
        serde_json::from_str(&resp_line).map_err(|e| format!("decode driver resp: {e}"))
    }
}
