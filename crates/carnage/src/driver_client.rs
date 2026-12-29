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
    bin_path: PathBuf,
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

fn driver_exe_name() -> &'static str {
    if cfg!(windows) {
        "carnage-driver.exe"
    } else {
        "carnage-driver"
    }
}

pub fn locate_driver_binary() -> Option<PathBuf> {
    let exe_name = driver_exe_name();
    if let Ok(p) = env::var("CARNAGE_DRIVER_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(exe_name);
        if sibling.is_file() {
            return Some(sibling);
        }
        // Repo layout: target/release/carnage -> crates/carnage-driver/target/release/carnage-driver
        if let Some(repo_root) = dir.parent().and_then(|p| p.parent()) {
            let candidate = repo_root
                .join("crates/carnage-driver/target/release")
                .join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if let Some(cargo_home) = env::var_os("CARGO_HOME") {
        let candidate = PathBuf::from(cargo_home).join("bin").join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    } else if let Some(home) = env::var_os("HOME") {
        let candidate = PathBuf::from(home).join(".cargo/bin").join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn compiler_version(output: &str) -> Option<(&str, &str)> {
    let version = output.trim().strip_prefix("rustc ")?;
    let release = version.split_whitespace().next()?;
    let mut parts = release.split('-').next()?.split('.');
    for _ in 0..3 {
        parts.next()?.parse::<u32>().ok()?;
    }
    parts.next().is_none().then_some((release, version))
}

fn compare_versions(driver: &str, rustc: &str) -> Result<(), String> {
    let driver = compiler_version(driver);
    let rustc = compiler_version(rustc);
    if driver.is_some() && driver == rustc {
        return Ok(());
    }
    let (driver, driver_build) = driver.unwrap_or(("unknown", "unknown"));
    let (rustc, rustc_build) = rustc.unwrap_or(("unknown", "unknown"));
    // Keep the commit IDs when two nightlies share a release number.
    let (driver, rustc) = if driver == rustc {
        (driver_build, rustc_build)
    } else {
        (driver, rustc)
    };
    Err(format!(
        "driver: abi-mismatch (driver={driver}, rustc={rustc})"
    ))
}

pub fn driver_abi_check(bin: &Path, workspace: &Path) -> Result<(), String> {
    fn probe(command: &mut Command) -> String {
        command
            .arg("--version")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .unwrap_or_default()
    }
    // The rustup proxy inherits RUSTUP_TOOLCHAIN and resolves directory overrides here.
    let driver = probe(&mut Command::new(bin));
    let rustc = probe(Command::new("rustc").current_dir(workspace));
    compare_versions(&driver, &rustc)
}

/// Format a human-readable driver status line for `carnage status` / `carnage doctor`.
pub fn format_driver_status_hint(driver_path: Option<&Path>) -> String {
    match driver_path {
        Some(path) => format!("driver: ready ({})", path.display()),
        None => "driver: missing (run `carnage install-driver` for 15-30 ms RAM checks + compiler call graph)".to_string(),
    }
}

fn driver_crate_dir_from_root(root: &Path) -> Option<PathBuf> {
    let nested = root.join("crates/carnage-driver");
    if nested.join("Cargo.toml").is_file() {
        return Some(nested);
    }
    if root.file_name().and_then(|n| n.to_str()) == Some("carnage-driver")
        && root.join("Cargo.toml").is_file()
    {
        return Some(root.to_path_buf());
    }
    None
}

/// Locate a local `crates/carnage-driver` checkout if one exists on disk.
pub fn resolve_local_driver_dir(
    repo_env: Option<&Path>,
    cwd: Option<&Path>,
    manifest_dir: Option<&Path>,
    exe_path: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = repo_env
        && let Some(found) = driver_crate_dir_from_root(dir)
    {
        return Some(found);
    }
    if let Some(dir) = cwd {
        for ancestor in dir.ancestors() {
            if let Some(found) = driver_crate_dir_from_root(ancestor) {
                return Some(found);
            }
        }
    }
    if let Some(dir) = manifest_dir {
        if let Some(found) = driver_crate_dir_from_root(dir) {
            return Some(found);
        }
        // `CARGO_MANIFEST_DIR` for `crates/carnage` is `<repo>/crates/carnage`.
        if let Some(repo_root) = dir.parent().and_then(Path::parent)
            && let Some(found) = driver_crate_dir_from_root(repo_root)
        {
            return Some(found);
        }
    }
    if let Some(exe) = exe_path
        && let Some(repo_root) = exe
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
        && let Some(found) = driver_crate_dir_from_root(repo_root)
    {
        return Some(found);
    }
    None
}

/// Construct `RUSTFLAGS` required to link and run `carnage-driver` against nightly `rustc_private`.
pub fn install_driver_rustflags(sysroot: &Path) -> String {
    let lib_dir = sysroot.join("lib");
    let lib = lib_dir.display();
    format!("-L {lib} -C link-arg=-Wl,-rpath,{lib}")
}

/// Install the optional nightly `carnage-driver` binary and verify it runs.
pub fn install_driver() -> Result<PathBuf, String> {
    let rustup_check = Command::new("rustup").arg("--version").output();
    match rustup_check {
        Ok(out) if out.status.success() => {}
        _ => {
            return Err(
                "`rustup` was not found on PATH; install rustup from https://rustup.rs first"
                    .to_string(),
            );
        }
    }

    let has_nightly = Command::new("rustc")
        .args(["+nightly", "--print", "sysroot"])
        .output()
        .is_ok_and(|o| o.status.success());

    if has_nightly {
        let status = Command::new("rustup")
            .args(["component", "add", "rustc-dev", "--toolchain", "nightly"])
            .status()
            .map_err(|e| format!("failed to run rustup component add: {e}"))?;
        if !status.success() {
            return Err(format!(
                "`rustup component add rustc-dev --toolchain nightly` failed ({status})"
            ));
        }
    } else {
        let status = Command::new("rustup")
            .args([
                "toolchain",
                "install",
                "nightly",
                "--profile",
                "minimal",
                "--component",
                "rustc-dev",
            ])
            .status()
            .map_err(|e| format!("failed to run rustup toolchain install: {e}"))?;
        if !status.success() {
            return Err(format!(
                "`rustup toolchain install nightly --profile minimal --component rustc-dev` failed ({status})"
            ));
        }
    }

    let sysroot_out = Command::new("rustc")
        .args(["+nightly", "--print", "sysroot"])
        .output()
        .map_err(|e| format!("failed to query nightly sysroot: {e}"))?;
    if !sysroot_out.status.success() {
        return Err(format!(
            "`rustc +nightly --print sysroot` failed: {}",
            String::from_utf8_lossy(&sysroot_out.stderr).trim()
        ));
    }
    let sysroot_str = String::from_utf8_lossy(&sysroot_out.stdout)
        .trim()
        .to_string();
    if sysroot_str.is_empty() {
        return Err("`rustc +nightly --print sysroot` returned an empty path".to_string());
    }
    let sysroot = PathBuf::from(&sysroot_str);
    let rustflags = install_driver_rustflags(&sysroot);

    let repo_env = env::var_os("CARNAGE_REPO_DIR").map(PathBuf::from);
    let cwd = env::current_dir().ok();
    let manifest_dir = option_env!("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let exe_path = env::current_exe().ok();
    let local_driver_dir = resolve_local_driver_dir(
        repo_env.as_deref(),
        cwd.as_deref(),
        manifest_dir.as_deref(),
        exe_path.as_deref(),
    );

    let mut install_cmd = Command::new("cargo");
    install_cmd.arg("+nightly").arg("install");
    if let Some(ref local_dir) = local_driver_dir {
        install_cmd.arg("--path").arg(local_dir).arg("--force");
    } else {
        install_cmd.args([
            "--git",
            "https://github.com/stefanpenner/carnage",
            "carnage-driver",
            "--force",
        ]);
    }
    install_cmd
        .env("RUSTFLAGS", &rustflags)
        .env("CARGO_BUILD_RUSTC_WRAPPER", "")
        .env("RUSTC_WRAPPER", "");

    let status = install_cmd
        .status()
        .map_err(|e| format!("failed to run cargo +nightly install: {e}"))?;
    if !status.success() {
        return Err(format!("`cargo +nightly install` failed ({status})"));
    }

    let driver_bin = locate_driver_binary().unwrap_or_else(|| PathBuf::from(driver_exe_name()));
    let verify = Command::new(&driver_bin)
        .arg("--version")
        .output()
        .map_err(|e| format!("failed to execute `{}`: {e}", driver_bin.display()))?;
    if !verify.status.success() {
        return Err(format!(
            "`{} --version` failed ({}): {}",
            driver_bin.display(),
            verify.status,
            String::from_utf8_lossy(&verify.stderr).trim()
        ));
    }

    Ok(driver_bin)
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
    pub fn spawn(workspace: &Path, scratch_dir: &Path) -> Result<Option<Self>, String> {
        let Some(bin) = locate_driver_binary() else {
            return Ok(None);
        };
        driver_abi_check(&bin, workspace)?;
        Ok(Self::spawn_checked(bin, scratch_dir))
    }

    fn spawn_checked(bin: PathBuf, scratch_dir: &Path) -> Option<Self> {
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
            bin_path: bin,
            child,
            stdin,
            stdout,
            stderr_log,
        })
    }

    pub fn binary_path(&self) -> &Path {
        &self.bin_path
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn driver_version_match() {
        let version = "rustc 1.99.0-nightly (3659db0d3 2026-07-05)";
        assert_eq!(compare_versions(&format!("{version}\n"), version), Ok(()));
        assert_eq!(compare_versions("rustc 1.93.0", "rustc 1.93.0"), Ok(()));
    }

    #[test]
    fn driver_abi_mismatch() {
        let driver = "rustc 1.99.0-nightly (3659db0d3 2026-07-05)";
        assert_eq!(
            compare_versions(driver, "rustc 1.93.0").unwrap_err(),
            "driver: abi-mismatch (driver=1.99.0-nightly, rustc=1.93.0)"
        );
        assert!(compare_versions(driver, "rustc 1.99.0").is_err());
        assert!(compare_versions(driver, "rustc 1.99.0-nightly (abcdef123 2026-07-06)").is_err());
        assert!(compare_versions("", "").is_err());
    }

    #[test]
    fn format_driver_status_hint_ready_and_missing() {
        let ready = format_driver_status_hint(Some(Path::new("/usr/local/bin/carnage-driver")));
        assert_eq!(ready, "driver: ready (/usr/local/bin/carnage-driver)");

        let missing = format_driver_status_hint(None);
        assert_eq!(
            missing,
            "driver: missing (run `carnage install-driver` for 15-30 ms RAM checks + compiler call graph)"
        );
    }

    #[test]
    fn install_driver_rustflags_sets_lib_and_rpath() {
        let flags = install_driver_rustflags(Path::new("/opt/rust/nightly"));
        assert_eq!(
            flags,
            "-L /opt/rust/nightly/lib -C link-arg=-Wl,-rpath,/opt/rust/nightly/lib"
        );
    }

    #[test]
    fn resolve_local_driver_dir_prefers_repo_env_and_finds_manifest() {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "carnage-driver-loc-test-{}-{id}",
            std::process::id()
        ));
        let drv_dir = root.join("crates/carnage-driver");
        let crate_dir = root.join("crates/carnage");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&drv_dir).unwrap();
        fs::create_dir_all(&crate_dir).unwrap();
        fs::write(drv_dir.join("Cargo.toml"), "[package]\nname = \"carnage-driver\"\n").unwrap();

        assert_eq!(
            resolve_local_driver_dir(Some(&root), None, None, None),
            Some(drv_dir.clone())
        );
        assert_eq!(
            resolve_local_driver_dir(None, Some(&crate_dir), None, None),
            Some(drv_dir.clone())
        );
        assert_eq!(
            resolve_local_driver_dir(None, None, Some(&crate_dir), None),
            Some(drv_dir.clone())
        );
        let nonexistent = root.join("nope");
        assert_eq!(
            resolve_local_driver_dir(Some(&nonexistent), None, None, None),
            None
        );

        let _ = fs::remove_dir_all(&root);
    }
}
