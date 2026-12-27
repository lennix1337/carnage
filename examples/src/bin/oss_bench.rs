//! Rust-native OSS workspace benchmark + anti-troll soundness verifier:
//!   cargo run --release --bin oss_bench -- ripgrep
//!   cargo run --release --bin oss_bench -- clap
//!   cargo run --release --bin oss_bench -- ratatui
//!   cargo run --release --bin oss_bench -- tokio

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

struct OssTarget {
    name: &'static str,
    repo_url: &'static str,
    file: &'static str,
    needle: &'static str,
    replacement_prefix: &'static str,
    type_error: &'static str,
}

const TARGETS: &[OssTarget] = &[
    OssTarget {
        name: "ripgrep",
        repo_url: "https://github.com/BurntSushi/ripgrep.git",
        file: "crates/globset/src/glob.rs",
        needle: "pub fn new(glob: &str) -> Result<Glob, Error> {",
        replacement_prefix: "pub fn new(glob: &str) -> Result<Glob, Error> { let _brs_probe = ",
        type_error: "pub fn new(glob: &str) -> Result<Glob, Error> { let _brs_err: u32 = \"bad\";",
    },
    OssTarget {
        name: "clap",
        repo_url: "https://github.com/clap-rs/clap.git",
        file: "clap_lex/src/lib.rs",
        needle: "pub fn new(",
        replacement_prefix: "pub fn new(",
        type_error: "pub fn new(",
    },
    OssTarget {
        name: "ratatui",
        repo_url: "https://github.com/ratatui/ratatui.git",
        file: "ratatui-core/src/backend/test.rs",
        needle: "pub fn new(",
        replacement_prefix: "pub fn new(",
        type_error: "pub fn new(",
    },
    OssTarget {
        name: "tokio",
        repo_url: "https://github.com/tokio-rs/tokio.git",
        file: "tokio/src/util/rand.rs",
        needle: "pub(crate) fn new(",
        replacement_prefix: "pub(crate) fn new(",
        type_error: "pub(crate) fn new(",
    },
];

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn run_status(cmd: &mut Command) -> Result<(bool, f64), String> {
    let t0 = Instant::now();
    let status = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("failed to spawn: {e}"))?;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok((status.success(), ms))
}

fn time_cmd(cmd: &mut Command) -> Result<f64, String> {
    let (ok, ms) = run_status(cmd)?;
    if !ok {
        return Err("command exited non-zero".to_string());
    }
    Ok(ms)
}

fn find_brs() -> PathBuf {
    let local = PathBuf::from("target/release/brs");
    if local.exists() {
        return local;
    }
    PathBuf::from("brs")
}

fn ensure_clone(target: &OssTarget) -> Result<PathBuf, String> {
    let dir = PathBuf::from(".brs/oss").join(target.name);
    if dir.exists() {
        return Ok(dir);
    }
    fs::create_dir_all(".brs/oss").map_err(|e| e.to_string())?;
    println!("Cloning {} into {}...", target.repo_url, dir.display());
    time_cmd(Command::new("git").args([
        "clone",
        "--depth",
        "1",
        target.repo_url,
        dir.to_str().unwrap(),
    ]))?;
    Ok(dir)
}

fn bench_oss(target: &OssTarget, n: usize) -> Result<(), String> {
    let ws = ensure_clone(target)?;
    let file_path = ws.join(target.file);
    let orig = fs::read_to_string(&file_path)
        .map_err(|e| format!("failed to read {}: {e}", file_path.display()))?;
    let brs = find_brs();

    // Warmup cargo check --workspace
    time_cmd(
        Command::new("cargo")
            .args(["check", "--workspace"])
            .current_dir(&ws),
    )?;

    let mut cargo_times = Vec::with_capacity(n);
    for i in 0..n {
        let mutated = if target.name == "ripgrep" {
            orig.replacen(target.needle, &format!("{}{i};", target.replacement_prefix), 1)
        } else {
            format!("{orig}\n// brs-bench-iter-{i}\n")
        };
        fs::write(&file_path, &mutated).map_err(|e| e.to_string())?;
        cargo_times.push(time_cmd(
            Command::new("cargo")
                .args(["check", "--workspace"])
                .current_dir(&ws),
        )?);
    }
    fs::write(&file_path, &orig).map_err(|e| e.to_string())?;
    cargo_times.sort_by(|a, b| a.total_cmp(b));

    // Warmup brs check
    let ws_str = ws.to_str().unwrap();
    let _ = time_cmd(Command::new(&brs).args(["check", "-w", ws_str]));
    let mut brs_times = Vec::with_capacity(n);
    for i in 0..n {
        let mutated = if target.name == "ripgrep" {
            orig.replacen(
                target.needle,
                &format!("{}{};", target.replacement_prefix, i + 100),
                1,
            )
        } else {
            format!("{orig}\n// brs-bench-iter-{}\n", i + 100)
        };
        fs::write(&file_path, &mutated).map_err(|e| e.to_string())?;
        brs_times.push(time_cmd(Command::new(&brs).args(["check", "-w", ws_str]))?);
    }
    fs::write(&file_path, &orig).map_err(|e| e.to_string())?;
    brs_times.sort_by(|a, b| a.total_cmp(b));

    // Anti-troll check: inject a real syntax/type error and assert brs rejects it.
    let broken = if target.name == "ripgrep" {
        orig.replacen(target.needle, target.type_error, 1)
    } else {
        format!("{orig}\nconst _BRS_TYPE_ERR: u32 = \"not_a_u32\";\n")
    };
    fs::write(&file_path, &broken).map_err(|e| e.to_string())?;
    let (broken_ok, _) = run_status(Command::new(&brs).args(["check", "-w", ws_str]))?;
    fs::write(&file_path, &orig).map_err(|e| e.to_string())?;
    if broken_ok {
        return Err(format!("SOUNDNESS FAILURE: brs accepted a broken edit in {}", target.name));
    }

    let cargo_p50 = percentile(&cargo_times, 0.50);
    let brs_p50 = percentile(&brs_times, 0.50);
    println!("Warm 1-line edit check ({} / {}, n={n}):", target.name, target.file);
    println!("  cargo check --workspace : {:7.2} ms (p50)", cargo_p50);
    println!("  brs check               : {:7.2} ms (p50)  [{:.2}x]", brs_p50, cargo_p50 / brs_p50);
    println!("  verified                : fault rejected, speedup confirmed");
    if brs_p50 >= cargo_p50 {
        return Err(format!("SPEEDUP FAILURE: brs ({brs_p50:.2} ms) >= cargo ({cargo_p50:.2} ms)"));
    }
    Ok(())
}

fn main() {
    let name = env::args().nth(1).unwrap_or_else(|| "ripgrep".to_string());
    let n: usize = env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);

    let target = TARGETS
        .iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| {
            eprintln!("unknown target '{name}' (use: ripgrep | clap | ratatui | tokio)");
            std::process::exit(1);
        });

    if let Err(e) = bench_oss(target, n) {
        eprintln!("oss_bench error: {e}");
        std::process::exit(1);
    }
}
