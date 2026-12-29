//! Historical git back-tester, soundness oracle, and opportunity finder.
//!
//! Works with or without Bazel and with or without `git-mq`.
//! Replays real commits from git history without mutating the target repository,
//! cross-checks `gate.rs` against `header.rs`, optionally runs live seed + check
//! soundness oracles in isolated temporary worktrees, and emits Google SRE
//! Golden 4 Metrics (Latency, Traffic, Errors, Saturation).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::gate::{GateDecision, evaluate_gate, fingerprint_source};
use crate::header::strip_concrete_bodies;
use crate::seed::{
    CloneMethod, RepoProfile, clone_and_verify_seed, clone_tree, detect_repo_profile,
    parse_lock_packages, sanitize_seed_dir_verified,
};
use crate::workspace::cache_base_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestConfig {
    pub max_commits: usize,
    pub seed_test: bool,
    pub live_check: bool,
    pub max_live_commits: usize,
}

impl Default for BacktestConfig {
    fn default() -> Self {
        Self {
            max_commits: 50,
            seed_test: false,
            live_check: false,
            max_live_commits: 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BugFinding {
    pub kind: String,
    pub commit: String,
    pub file: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpportunityItem {
    pub label: String,
    pub count: usize,
    pub share_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeedBacktestMetrics {
    pub cold_check_ms: f64,
    pub cold_units: usize,
    pub seed_clone_ms: f64,
    pub seed_method: CloneMethod,
    pub seed_bytes: u64,
    pub cow_saved_bytes: u64,
    pub seeded_check_ms: f64,
    pub seeded_units_rebuilt: usize,
    pub older_broken_worktree_caught: bool,
    pub immutable_kept: usize,
    pub mutable_stripped: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveCheckMetrics {
    pub commits_tested: usize,
    pub carnage_p50_ms: f64,
    pub cargo_p50_ms: f64,
    pub false_greens: usize,
    pub missed_injected_faults: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoldenLatency {
    pub gate_p50_ms: f64,
    pub gate_p95_ms: f64,
    pub seed_clone_ms: Option<f64>,
    pub cold_vs_seeded_speedup: Option<f64>,
    pub live_carnage_vs_cargo_speedup: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoldenTraffic {
    pub commits_replayed: usize,
    pub rust_commits: usize,
    pub non_rust_commits: usize,
    pub body_only_commits: usize,
    pub test_only_commits: usize,
    pub bazel_rbe_cutoff_commits: usize,
    pub fallback_commits: usize,
    pub fast_path_pct: f64,
    pub bazel_rbe_cutoff_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoldenErrors {
    pub false_greens: usize,
    pub seed_soundness_failures: usize,
    pub gate_header_divergences: usize,
    pub parse_errors: usize,
    pub asset_with_body_commits: usize,
    pub findings: Vec<BugFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoldenSaturation {
    pub seed_bytes: Option<u64>,
    pub cow_saved_bytes: Option<u64>,
    pub clone_method: Option<CloneMethod>,
    pub top_fallback_reasons: Vec<OpportunityItem>,
    pub top_hotspot_files: Vec<OpportunityItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestReport {
    pub repo_name: String,
    pub repo_path: PathBuf,
    pub profile: RepoProfile,
    pub elapsed_ms: f64,
    pub latency: GoldenLatency,
    pub traffic: GoldenTraffic,
    pub errors: GoldenErrors,
    pub saturation: GoldenSaturation,
    pub seed: Option<SeedBacktestMetrics>,
    pub live: Option<LiveCheckMetrics>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommitClass {
    BodyOnly,
    TestOnly,
    Fallback,
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn is_build_input_path(path: &str) -> bool {
    let fname = Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    matches!(
        fname,
        "Cargo.toml"
            | "Cargo.lock"
            | "build.rs"
            | "rust-toolchain"
            | "rust-toolchain.toml"
            | "MODULE.bazel"
            | "MODULE.bazel.lock"
            | "WORKSPACE"
            | "WORKSPACE.bazel"
            | "BUILD"
            | "BUILD.bazel"
    ) || path.ends_with(".cargo/config.toml")
        || path.ends_with(".cargo/config")
        || path.ends_with(".bzl")
}

fn is_integration_test_rs(path: &str) -> bool {
    path.ends_with(".rs") && (path.starts_with("tests/") || path.contains("/tests/"))
}

fn is_potential_embedded_asset(path: &str) -> bool {
    if path.ends_with(".rs") || is_build_input_path(path) {
        return false;
    }
    // Docs/markdown/CI files are rarely `include_str!`-embedded in prod Rust;
    // flag non-doc non-dotfile assets as potential `include_str!` / `build.rs` inputs.
    let lower = path.to_ascii_lowercase();
    !(lower.ends_with(".md")
        || lower.ends_with(".svg")
        || lower.ends_with(".png")
        || lower.ends_with(".gitignore")
        || lower.starts_with(".github/")
        || lower.starts_with("docs/"))
}

fn bucket_fallback_reason(reason: &str) -> String {
    if reason.contains("interface hash changed") {
        "signature/pub/generic/async/inline/macro".to_string()
    } else if reason.contains("new private function added") || reason.contains("set of private functions changed") {
        "private_fn_added_or_removed".to_string()
    } else if reason.contains("new test function added") || reason.contains("set of test functions changed") {
        "test_fn_added_or_removed".to_string()
    } else if reason.contains("both production and test bodies changed") {
        "prod_and_test_changed_together".to_string()
    } else if reason.contains("parse") {
        "syn_parse_error".to_string()
    } else {
        reason.to_string()
    }
}

fn git_stdout(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("spawn git {:?}: {e}", args))?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git_show_file(repo: &Path, rev: &str, path: &str) -> Option<String> {
    let spec = format!("{rev}:{path}");
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["show", &spec])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn rank_top(counts: &BTreeMap<String, usize>, total: usize, limit: usize) -> Vec<OpportunityItem> {
    let mut pairs: Vec<(&String, &usize)> = counts.iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    pairs
        .into_iter()
        .take(limit)
        .map(|(k, &v)| OpportunityItem {
            label: k.clone(),
            count: v,
            share_pct: if total == 0 {
                0.0
            } else {
                (v as f64 / total as f64) * 100.0
            },
        })
        .collect()
}

/// Run the full historical back-test + optional live seed & check soundness oracles.
pub fn run_backtest(repo_dir: &Path, cfg: &BacktestConfig) -> Result<BacktestReport, String> {
    let total_t0 = Instant::now();
    let root = fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
    let repo_name = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".to_string());
    let profile = detect_repo_profile(&root);

    let limit_arg = format!("-n{}", cfg.max_commits.max(1));
    let log_out = git_stdout(
        &root,
        &["log", "--no-merges", &limit_arg, "--format=%H %P"],
    )?;

    let mut gate_latencies_ms = Vec::new();
    let mut commits_replayed = 0usize;
    let mut rust_commits = 0usize;
    let mut non_rust_commits = 0usize;
    let mut body_only_commits = 0usize;
    let mut test_only_commits = 0usize;
    let mut bazel_rbe_cutoff_commits = 0usize;
    let mut fallback_commits = 0usize;

    let mut gate_header_divergences = 0usize;
    let mut parse_errors = 0usize;
    let mut asset_with_body_commits = 0usize;
    let mut findings: Vec<BugFinding> = Vec::new();

    let mut fallback_reasons: BTreeMap<String, usize> = BTreeMap::new();
    let mut hotspot_files: BTreeMap<String, usize> = BTreeMap::new();
    let mut body_only_candidates: Vec<(String, String, Vec<String>)> = Vec::new();

    for line in log_out.lines() {
        let mut parts = line.split_whitespace();
        let Some(commit) = parts.next() else {
            continue;
        };
        let Some(parent) = parts.next() else {
            // Root commit has no parent; skip.
            continue;
        };
        let short = &commit[..commit.len().min(8)];
        let diff_out = match git_stdout(
            &root,
            &["diff-tree", "--no-commit-id", "--name-status", "-r", parent, commit],
        ) {
            Ok(s) => s,
            Err(_) => continue,
        };

        commits_replayed += 1;

        let mut modified_rs = Vec::new();
        let mut added_or_deleted_rs = Vec::new();
        let mut build_input_touched = Vec::new();
        let mut embedded_assets = Vec::new();

        for dline in diff_out.lines() {
            let mut cols = dline.split('\t');
            let Some(status) = cols.next() else { continue };
            let Some(path) = cols.next() else { continue };
            if is_build_input_path(path) {
                build_input_touched.push(path.to_string());
            } else if path.ends_with(".rs") {
                if status == "M" {
                    modified_rs.push(path.to_string());
                } else {
                    added_or_deleted_rs.push(path.to_string());
                }
            } else if is_potential_embedded_asset(path) {
                embedded_assets.push(path.to_string());
            }
        }

        if modified_rs.is_empty() && added_or_deleted_rs.is_empty() && build_input_touched.is_empty()
        {
            non_rust_commits += 1;
            continue;
        }
        rust_commits += 1;

        let commit_class;
        let mut commit_fallback_reason: Option<String> = None;
        let non_test_added_or_deleted = added_or_deleted_rs
            .iter()
            .filter(|p| !is_integration_test_rs(p))
            .count();
        let mut all_headers_identical = non_test_added_or_deleted == 0
            && build_input_touched.is_empty()
            && !modified_rs.is_empty();

        if !build_input_touched.is_empty() {
            commit_class = CommitClass::Fallback;
            commit_fallback_reason = Some("build_input_changed".to_string());
            all_headers_identical = false;
            for p in &build_input_touched {
                *hotspot_files.entry(p.clone()).or_insert(0) += 1;
            }
        } else if !added_or_deleted_rs.is_empty() {
            commit_class = CommitClass::Fallback;
            commit_fallback_reason = Some("rs_file_added_or_deleted".to_string());
            all_headers_identical = false;
            for p in &added_or_deleted_rs {
                *hotspot_files.entry(p.clone()).or_insert(0) += 1;
            }
        } else {
            let mut saw_body = false;
            let mut saw_test = false;
            let mut saw_fallback = false;
            let mut first_reason = None;

            for path in &modified_rs {
                let (Some(old_src), Some(new_src)) =
                    (git_show_file(&root, parent, path), git_show_file(&root, commit, path))
                else {
                    saw_fallback = true;
                    first_reason.get_or_insert_with(|| "git_show_missing".to_string());
                    all_headers_identical = false;
                    continue;
                };

                let g_t0 = Instant::now();
                let old_fp = fingerprint_source(&old_src);
                let new_fp = fingerprint_source(&new_src);
                let gate_ms = g_t0.elapsed().as_secs_f64() * 1000.0;
                gate_latencies_ms.push(gate_ms);

                let (Ok(old_fp), Ok(new_fp)) = (old_fp, new_fp) else {
                    parse_errors += 1;
                    if findings.len() < 30 {
                        findings.push(BugFinding {
                            kind: "syn_parse_error".to_string(),
                            commit: short.to_string(),
                            file: path.clone(),
                            detail: "syn::parse_file failed on committed .rs source".to_string(),
                        });
                    }
                    saw_fallback = true;
                    first_reason.get_or_insert_with(|| "syn_parse_error".to_string());
                    all_headers_identical = false;
                    continue;
                };

                let decision = evaluate_gate(&old_fp, &new_fp);
                let hdr_same = if is_integration_test_rs(path) {
                    // Integration test targets (`tests/*.rs`) never enter `lib<crate>.rmeta`.
                    true
                } else {
                    let old_hdr = strip_concrete_bodies(&old_src);
                    let new_hdr = strip_concrete_bodies(&new_src);
                    old_hdr.is_some() && old_hdr == new_hdr
                };
                if !hdr_same {
                    all_headers_identical = false;
                }

                // Soundness cross-check: if gate.rs claims BodyOnly, header.rs MUST also see
                // an identical public header (otherwise gate.rs missed an interface change!).
                if matches!(decision, GateDecision::BodyOnly { .. }) && !hdr_same {
                    gate_header_divergences += 1;
                    if findings.len() < 30 {
                        findings.push(BugFinding {
                            kind: "gate_header_divergence".to_string(),
                            commit: short.to_string(),
                            file: path.clone(),
                            detail: "gate.rs returned BodyOnly while header::strip_concrete_bodies changed".to_string(),
                        });
                    }
                }

                match decision {
                    GateDecision::NoChange => {}
                    GateDecision::BodyOnly { .. } => saw_body = true,
                    GateDecision::TestOnly { .. } => saw_test = true,
                    GateDecision::Fallback { reason } => {
                        saw_fallback = true;
                        first_reason.get_or_insert_with(|| bucket_fallback_reason(&reason));
                        *hotspot_files.entry(path.clone()).or_insert(0) += 1;
                    }
                }
            }

            if saw_fallback {
                commit_class = CommitClass::Fallback;
                commit_fallback_reason = first_reason;
            } else if saw_body && saw_test {
                commit_class = CommitClass::Fallback;
                commit_fallback_reason = Some("prod_and_test_changed_together".to_string());
            } else if saw_body {
                commit_class = CommitClass::BodyOnly;
            } else if saw_test {
                commit_class = CommitClass::TestOnly;
            } else {
                // Comments / formatting only — treated as BodyOnly / zero-interface-change.
                commit_class = CommitClass::BodyOnly;
            }
        }

        if commit_class == CommitClass::BodyOnly && !embedded_assets.is_empty() {
            asset_with_body_commits += 1;
            if findings.len() < 30 {
                findings.push(BugFinding {
                    kind: "asset_edited_with_body".to_string(),
                    commit: short.to_string(),
                    file: embedded_assets[0].clone(),
                    detail: "non-.rs asset edited in same commit as BodyOnly .rs change (needs dep-info gate)".to_string(),
                });
            }
        }

        if all_headers_identical {
            bazel_rbe_cutoff_commits += 1;
        }

        match commit_class {
            CommitClass::BodyOnly => {
                body_only_commits += 1;
                if body_only_candidates.len() < cfg.max_live_commits {
                    body_only_candidates.push((
                        parent.to_string(),
                        commit.to_string(),
                        modified_rs,
                    ));
                }
            }
            CommitClass::TestOnly => test_only_commits += 1,
            CommitClass::Fallback => {
                fallback_commits += 1;
                let reason = commit_fallback_reason.unwrap_or_else(|| "unknown".to_string());
                *fallback_reasons.entry(reason).or_insert(0) += 1;
            }
        }
    }

    // Phase 2: Optional live Registry-Dep CoW Seed soundness + impact benchmark.
    let mut seed_metrics = None;
    let mut seed_soundness_failures = 0usize;
    if (cfg.seed_test || cfg.live_check) && profile.has_cargo && profile.has_cargo_lock {
        let sm = run_live_seed_oracle(&root, &repo_name);
        if !sm.older_broken_worktree_caught && sm.error.is_none() {
            seed_soundness_failures += 1;
            findings.push(BugFinding {
                kind: "seed_false_green".to_string(),
                commit: "HEAD".to_string(),
                file: "target/".to_string(),
                detail: "seeded worktree with older broken Rust code returned rc=0!".to_string(),
            });
        }
        seed_metrics = Some(sm);
    }

    // Phase 3: Optional live carnage vs cargo replay on real BodyOnly commits.
    let mut live_metrics = None;
    let mut live_false_greens = 0usize;
    if cfg.live_check && profile.has_cargo && !body_only_candidates.is_empty() {
        let lm = run_live_check_oracle(&root, &repo_name, &body_only_candidates);
        live_false_greens = lm.false_greens + lm.missed_injected_faults;
        if lm.false_greens > 0 {
            findings.push(BugFinding {
                kind: "live_false_green".to_string(),
                commit: "replay".to_string(),
                file: repo_name.clone(),
                detail: format!("{} live false green(s) vs ground-truth cargo", lm.false_greens),
            });
        }
        if lm.missed_injected_faults > 0 {
            findings.push(BugFinding {
                kind: "missed_injected_fault".to_string(),
                commit: "replay".to_string(),
                file: repo_name.clone(),
                detail: format!("{} injected type error(s) missed by carnage", lm.missed_injected_faults),
            });
        }
        live_metrics = Some(lm);
    }

    gate_latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let gate_p50_ms = percentile(&gate_latencies_ms, 0.50);
    let gate_p95_ms = percentile(&gate_latencies_ms, 0.95);

    let fast_path_total = body_only_commits + test_only_commits;
    let fast_path_pct = if rust_commits == 0 {
        0.0
    } else {
        (fast_path_total as f64 / rust_commits as f64) * 100.0
    };
    let bazel_rbe_cutoff_pct = if rust_commits == 0 {
        0.0
    } else {
        (bazel_rbe_cutoff_commits as f64 / rust_commits as f64) * 100.0
    };

    let cold_vs_seeded_speedup = seed_metrics.as_ref().and_then(|s| {
        let seeded_total = s.seed_clone_ms + s.seeded_check_ms;
        if s.cold_check_ms > 0.0 && seeded_total > 0.0 && s.error.is_none() {
            Some(s.cold_check_ms / seeded_total)
        } else {
            None
        }
    });

    let live_speedup = live_metrics.as_ref().and_then(|l| {
        if l.carnage_p50_ms > 0.0 && l.cargo_p50_ms > 0.0 {
            Some(l.cargo_p50_ms / l.carnage_p50_ms)
        } else {
            None
        }
    });

    Ok(BacktestReport {
        repo_name,
        repo_path: root,
        profile,
        elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        latency: GoldenLatency {
            gate_p50_ms,
            gate_p95_ms,
            seed_clone_ms: seed_metrics.as_ref().map(|s| s.seed_clone_ms),
            cold_vs_seeded_speedup,
            live_carnage_vs_cargo_speedup: live_speedup,
        },
        traffic: GoldenTraffic {
            commits_replayed,
            rust_commits,
            non_rust_commits,
            body_only_commits,
            test_only_commits,
            bazel_rbe_cutoff_commits,
            fallback_commits,
            fast_path_pct,
            bazel_rbe_cutoff_pct,
        },
        errors: GoldenErrors {
            false_greens: live_false_greens,
            seed_soundness_failures,
            gate_header_divergences,
            parse_errors,
            asset_with_body_commits,
            findings,
        },
        saturation: GoldenSaturation {
            seed_bytes: seed_metrics.as_ref().map(|s| s.seed_bytes),
            cow_saved_bytes: seed_metrics.as_ref().map(|s| s.cow_saved_bytes),
            clone_method: seed_metrics.as_ref().map(|s| s.seed_method),
            top_fallback_reasons: rank_top(&fallback_reasons, fallback_commits, 5),
            top_hotspot_files: rank_top(&hotspot_files, fallback_commits.max(1), 5),
        },
        seed: seed_metrics,
        live: live_metrics,
    })
}

fn count_cargo_units(stderr: &str) -> usize {
    stderr
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("Compiling ") || t.starts_with("Checking ")
        })
        .count()
}

fn cargo_check_cmd(cwd: &Path, target_dir: &Path) -> Command {
    let mut cmd = Command::new("cargo");
    cmd.arg("check");
    let is_member_only = fs::read_to_string(cwd.join("Cargo.toml"))
        .is_ok_and(|s| s.contains("[package]") && !s.contains("[workspace]"));
    if !is_member_only {
        cmd.arg("--workspace");
    }
    cmd.current_dir(cwd)
        .env("CARGO_TARGET_DIR", target_dir)
        .env("RUSTC_WRAPPER", "")
        .env("CARGO_BUILD_RUSTC_WRAPPER", "");
    cmd
}

fn find_first_workspace_rs(root: &Path) -> Option<PathBuf> {
    // Query `cargo metadata --no-deps` so we always pick a real workspace member target,
    // never an excluded directory (like `benchmarks/` or `fixtures/`).
    if let Ok(out) = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(root)
        .output()
        && out.status.success()
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout)
        && let Some(pkgs) = val.get("packages").and_then(|v| v.as_array())
    {
        for pkg in pkgs {
            if let Some(targets) = pkg.get("targets").and_then(|v| v.as_array()) {
                for t in targets {
                    let is_lib_or_bin = t
                        .get("kind")
                        .and_then(|v| v.as_array())
                        .is_some_and(|ks| {
                            ks.iter().any(|k| {
                                matches!(k.as_str(), Some("lib" | "rlib" | "bin"))
                            })
                        });
                    if is_lib_or_bin
                        && let Some(src) = t.get("src_path").and_then(|v| v.as_str())
                    {
                        let p = PathBuf::from(src);
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    let out = git_stdout(root, &["ls-files", "*.rs"]).ok()?;
    for rel in out.lines() {
        if rel.ends_with("/src/lib.rs") || rel == "src/lib.rs" || rel.ends_with("/src/main.rs") || rel == "src/main.rs" {
            let p = root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn remove_worktree(repo: &Path, wt: &Path) {
    let _ = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "remove", "--force"])
        .arg(wt)
        .output();
}

fn add_detached_worktree(repo: &Path, wt: &Path, rev: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["worktree", "add", "--detach", "--quiet"])
        .arg(wt)
        .arg(rev)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn backdate_file(path: &Path) {
    #[allow(clippy::disallowed_types)]
    if let Ok(f) = fs::OpenOptions::new().write(true).open(path) {
        let times = fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        let _ = f.set_times(times);
    }
}

fn cleanup_seed_worktrees(repo: &Path, wt_cold: &Path, wt_broken: &Path, wt_seeded: &Path, base: &Path) {
    remove_worktree(repo, wt_cold);
    remove_worktree(repo, wt_broken);
    remove_worktree(repo, wt_seeded);
    let _ = fs::remove_dir_all(base);
}

/// Live adversarial Registry-Dep CoW Seed oracle on a real git repository.
///
/// 1. Creates two isolated detached git worktrees (`wt_cold` and `wt_seeded`) plus a broken worktree (`wt_broken`).
/// 2. Backdates a broken `.rs` file in `wt_broken` BEFORE building `wt_cold` (adversarial mtime trap!).
/// 3. Measures cold `cargo check` in `wt_cold`, builds & sanitizes the immutable Registry-Dep CoW Seed.
/// 4. Clones seed into `wt_broken` and asserts `cargo check` FAILS (`rc != 0`, zero false greens!).
/// 5. Clones seed into `wt_seeded` and measures `seed_clone_ms`, `seeded_check_ms`, and `rebuilt_units`.
fn run_live_seed_oracle(repo: &Path, repo_name: &str) -> SeedBacktestMetrics {
    let mut out = SeedBacktestMetrics {
        cold_check_ms: 0.0,
        cold_units: 0,
        seed_clone_ms: 0.0,
        seed_method: CloneMethod::None,
        seed_bytes: 0,
        cow_saved_bytes: 0,
        seeded_check_ms: 0.0,
        seeded_units_rebuilt: 0,
        older_broken_worktree_caught: false,
        immutable_kept: 0,
        mutable_stripped: 0,
        error: None,
    };

    let base = cache_base_dir()
        .join("backtest-seed")
        .join(format!("{repo_name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    if let Err(e) = fs::create_dir_all(&base) {
        out.error = Some(format!("create backtest dir: {e}"));
        return out;
    }

    let wt_cold = base.join("wt_cold");
    let wt_broken = base.join("wt_broken");
    let wt_seeded = base.join("wt_seeded");
    let seed_dir = base.join("seed");

    if !add_detached_worktree(repo, &wt_cold, "HEAD")
        || !add_detached_worktree(repo, &wt_broken, "HEAD")
        || !add_detached_worktree(repo, &wt_seeded, "HEAD")
    {
        out.error = Some("git worktree add failed".to_string());
        cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
        return out;
    }

    // Inject a guaranteed syntax/type error into `wt_broken` with an older deterministic mtime
    // so it is strictly older than `wt_cold`'s build outputs!
    let Some(broken_rs) = find_first_workspace_rs(&wt_broken) else {
        out.error = Some("no workspace src/lib.rs or src/main.rs found".to_string());
        cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
        return out;
    };
    if let Ok(orig) = fs::read_to_string(&broken_rs) {
        let _ = fs::write(
            &broken_rs,
            format!("{orig}\nfn __carnage_seed_nemesis() -> i32 {{ \"BROKEN_SEED_CHECK\" }}\n"),
        );
        backdate_file(&broken_rs);
    }

    // 1. Cold build in wt_cold
    let cold_target = wt_cold.join("target");
    let t0 = Instant::now();
    let cold_res = cargo_check_cmd(&wt_cold, &cold_target).output();
    out.cold_check_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let Ok(cold_out) = cold_res else {
        out.error = Some("failed to run cold cargo check".to_string());
        cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
        return out;
    };
    let cold_stderr = String::from_utf8_lossy(&cold_out.stderr);
    out.cold_units = count_cargo_units(&cold_stderr);
    if !cold_out.status.success() {
        out.error = Some(format!(
            "cold cargo check failed at HEAD: {}",
            cold_stderr.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
        ));
        cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
        return out;
    }

    // 2. Build & sanitize immutable Registry-Dep CoW Seed from wt_cold/target
    let lock_str = fs::read_to_string(wt_cold.join("Cargo.lock")).unwrap_or_default();
    let pkgs = parse_lock_packages(&lock_str);
    if let Err(e) = clone_tree(&cold_target, &seed_dir) {
        out.error = Some(format!("clone seed staging failed: {e}"));
        cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
        return out;
    }
    match sanitize_seed_dir_verified(&seed_dir, &wt_cold, "debug", &pkgs) {
        Ok((kept, stripped, bytes, _files)) => {
            out.immutable_kept = kept;
            out.mutable_stripped = stripped;
            out.seed_bytes = bytes;
        }
        Err(e) => {
            out.error = Some(format!("sanitize seed failed: {e}"));
            cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
            return out;
        }
    }

    // 3. Adversarial soundness oracle: clone seed into wt_broken (older mtime broken code!)
    let broken_target = wt_broken.join("target");
    if let Err(e) = clone_and_verify_seed(&seed_dir, &wt_broken, &broken_target, "debug", &pkgs) {
        out.error = Some(format!("clone to broken wt failed: {e}"));
        cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
        return out;
    }
    let broken_res = cargo_check_cmd(&wt_broken, &broken_target).output();
    out.older_broken_worktree_caught = broken_res.is_ok_and(|o| !o.status.success());

    // 4. Clean new worktree impact measurement: clone seed into wt_seeded
    let seeded_target = wt_seeded.join("target");
    let c_t0 = Instant::now();
    match clone_and_verify_seed(&seed_dir, &wt_seeded, &seeded_target, "debug", &pkgs) {
        Ok((method, _, _)) => {
            out.seed_clone_ms = c_t0.elapsed().as_secs_f64() * 1000.0;
            out.seed_method = method;
            if method.is_cow() {
                out.cow_saved_bytes = out.seed_bytes;
            }
        }
        Err(e) => {
            out.error = Some(format!("clone to seeded wt failed: {e}"));
            cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
            return out;
        }
    }

    let s_t0 = Instant::now();
    let seeded_res = cargo_check_cmd(&wt_seeded, &seeded_target).output();
    out.seeded_check_ms = s_t0.elapsed().as_secs_f64() * 1000.0;
    if let Ok(so) = seeded_res {
        let stderr = String::from_utf8_lossy(&so.stderr);
        out.seeded_units_rebuilt = count_cargo_units(&stderr);
        if !so.status.success() {
            out.error = Some(format!(
                "seeded cargo check failed: {}",
                stderr.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
            ));
        }
    }

    cleanup_seed_worktrees(repo, &wt_cold, &wt_broken, &wt_seeded, &base);
    out
}

fn replay_one_live_commit(
    repo: &Path,
    wt: &Path,
    carnage_exe: &Path,
    parent: &str,
    commit: &str,
    rs_files: &[String],
) -> Result<Option<(f64, f64, bool, bool)>, String> {
    remove_worktree(repo, wt);
    if !add_detached_worktree(repo, wt, parent) {
        return Err(format!("worktree add failed for {}", &parent[..parent.len().min(8)]));
    }

    let warm_c = Command::new(carnage_exe)
        .args(["check", "-w"])
        .arg(wt)
        .output();
    let warm_cargo = cargo_check_cmd(wt, &wt.join("target")).output();
    if !warm_c.is_ok_and(|o| o.status.success()) || !warm_cargo.is_ok_and(|o| o.status.success()) {
        return Ok(None);
    }

    for rel in rs_files {
        let Some(new_src) = git_show_file(repo, commit, rel) else {
            return Ok(None);
        };
        if fs::write(wt.join(rel), new_src).is_err() {
            return Ok(None);
        }
    }

    let t0 = Instant::now();
    let c_out = Command::new(carnage_exe)
        .args(["check", "-w"])
        .arg(wt)
        .output();
    let c_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let g_out = cargo_check_cmd(wt, &wt.join("target")).output();
    let g_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let (Ok(co), Ok(go)) = (c_out, g_out) else {
        return Ok(None);
    };
    let false_green = co.status.success() && !go.status.success();
    let mut missed_fault = false;

    if let Some(first_rel) = rs_files.first() {
        let p = wt.join(first_rel);
        if let Ok(cur) = fs::read_to_string(&p) {
            let mut broken = String::with_capacity(cur.len() + 64);
            broken.push_str(&cur);
            broken.push_str("\nfn __carnage_live_fault() -> i32 { \"TYPE_ERR\" }\n");
            let _ = fs::write(&p, broken);
            let f_out = Command::new(carnage_exe)
                .args(["check", "-w"])
                .arg(wt)
                .output();
            if f_out.is_ok_and(|o| o.status.success()) {
                missed_fault = true;
            }
        }
    }

    Ok(Some((c_ms, g_ms, false_green, missed_fault)))
}

/// Live `carnage check` vs ground-truth `cargo check` replay on real `BodyOnly` commits.
fn run_live_check_oracle(
    repo: &Path,
    repo_name: &str,
    candidates: &[(String, String, Vec<String>)],
) -> LiveCheckMetrics {
    let mut m = LiveCheckMetrics {
        commits_tested: 0,
        carnage_p50_ms: 0.0,
        cargo_p50_ms: 0.0,
        false_greens: 0,
        missed_injected_faults: 0,
        errors: Vec::new(),
    };
    let Ok(carnage_exe) = std::env::current_exe() else {
        m.errors.push("current_exe unavailable".to_string());
        return m;
    };

    let wt = cache_base_dir()
        .join("backtest-live")
        .join(format!("{repo_name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&wt);

    let mut carnage_times = Vec::new();
    let mut cargo_times = Vec::new();

    for (parent, commit, rs_files) in candidates {
        match replay_one_live_commit(repo, &wt, &carnage_exe, parent, commit, rs_files) {
            Ok(Some((c_ms, g_ms, false_green, missed_fault))) => {
                m.commits_tested += 1;
                carnage_times.push(c_ms);
                cargo_times.push(g_ms);
                if false_green {
                    m.false_greens += 1;
                }
                if missed_fault {
                    m.missed_injected_faults += 1;
                }
            }
            Ok(None) => {}
            Err(e) => m.errors.push(e),
        }
    }

    remove_worktree(repo, &wt);
    let _ = fs::remove_dir_all(&wt);

    carnage_times.sort_by(|a, b| a.total_cmp(b));
    cargo_times.sort_by(|a, b| a.total_cmp(b));
    m.carnage_p50_ms = percentile(&carnage_times, 0.50);
    m.cargo_p50_ms = percentile(&cargo_times, 0.50);
    m
}

/// Render a compact sub-2 KB Google SRE Golden 4 Metrics card for `carnage backtest`.
pub fn format_backtest_card(r: &BacktestReport) -> String {
    let mut out = String::new();
    let mq = if r.profile.has_git_mq { "+git-mq" } else { "" };
    let _ = writeln!(
        out,
        "carnage _backtest: {} [{}{}] ({:.0} ms)",
        r.repo_name,
        r.profile.label(),
        mq,
        r.elapsed_ms
    );

    // 1. Latency
    let _ = write!(
        out,
        "  Latency:    gate p50={:.2} ms p95={:.2} ms",
        r.latency.gate_p50_ms, r.latency.gate_p95_ms
    );
    if let Some(s) = &r.seed {
        let _ = write!(
            out,
            " | seed clone={:.1} ms ({}) seeded={:.0} ms vs cold={:.0} ms",
            s.seed_clone_ms,
            s.seed_method.as_str(),
            s.seeded_check_ms,
            s.cold_check_ms
        );
        if let Some(sp) = r.latency.cold_vs_seeded_speedup {
            let _ = write!(out, " ({sp:.1}x)");
        }
    }
    if let Some(l) = &r.live
        && l.commits_tested > 0
    {
        let _ = write!(
            out,
            " | live check={:.0} ms vs cargo={:.0} ms",
            l.carnage_p50_ms, l.cargo_p50_ms
        );
        if let Some(sp) = r.latency.live_carnage_vs_cargo_speedup {
            let _ = write!(out, " ({sp:.1}x)");
        }
    }
    out.push('\n');

    // 2. Traffic
    let _ = writeln!(
        out,
        "  Traffic:    commits={} rust={} non_rust={} | fast_path={:.1}% (body={} test={}) bazel_rbe_cutoff={:.1}% ({}) fallback={}",
        r.traffic.commits_replayed,
        r.traffic.rust_commits,
        r.traffic.non_rust_commits,
        r.traffic.fast_path_pct,
        r.traffic.body_only_commits,
        r.traffic.test_only_commits,
        r.traffic.bazel_rbe_cutoff_pct,
        r.traffic.bazel_rbe_cutoff_commits,
        r.traffic.fallback_commits,
    );

    // 3. Errors
    let _ = writeln!(
        out,
        "  Errors:     false_greens={} seed_bugs={} gate_header_div={} parse_err={} asset_with_body={}",
        r.errors.false_greens,
        r.errors.seed_soundness_failures,
        r.errors.gate_header_divergences,
        r.errors.parse_errors,
        r.errors.asset_with_body_commits,
    );

    // 4. Saturation & Opportunities
    let _ = write!(out, "  Saturation:");
    if let Some(s) = &r.seed {
        let mb = s.seed_bytes as f64 / (1024.0 * 1024.0);
        let saved = s.cow_saved_bytes as f64 / (1024.0 * 1024.0);
        let _ = write!(
            out,
            " seed={mb:.1} MiB cow_saved={saved:.1} MiB units={}/{} broken_caught={}",
            s.seeded_units_rebuilt, s.cold_units, s.older_broken_worktree_caught
        );
    } else {
        let _ = write!(out, " history-only (pass --seed-test or --live for build saturation)");
    }
    out.push('\n');

    if !r.saturation.top_fallback_reasons.is_empty() {
        let reasons: Vec<String> = r
            .saturation
            .top_fallback_reasons
            .iter()
            .take(3)
            .map(|o| format!("{}={} ({:.0}%)", o.label, o.count, o.share_pct))
            .collect();
        let _ = writeln!(out, "  Fallbacks:  {}", reasons.join(", "));
    }
    if !r.saturation.top_hotspot_files.is_empty() {
        let files: Vec<String> = r
            .saturation
            .top_hotspot_files
            .iter()
            .take(3)
            .map(|o| format!("{} ({})", o.label, o.count))
            .collect();
        let _ = writeln!(out, "  Hotspots:   {}", files.join(", "));
    }
    for f in r.errors.findings.iter().take(5) {
        let _ = writeln!(
            out,
            "  Finding:    [{}] {} {} — {}",
            f.kind, f.commit, f.file, f.detail
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_input_and_asset_classifiers_match_expected_paths() {
        assert!(is_build_input_path("Cargo.toml"));
        assert!(is_build_input_path("crates/a/build.rs"));
        assert!(is_build_input_path("MODULE.bazel"));
        assert!(is_build_input_path("rules/rust.bzl"));
        assert!(!is_build_input_path("src/lib.rs"));

        assert!(is_potential_embedded_asset("src/schema.sql"));
        assert!(is_potential_embedded_asset("assets/template.json"));
        assert!(!is_potential_embedded_asset("README.md"));
        assert!(!is_potential_embedded_asset("docs/benchmarks.md"));
        assert!(!is_potential_embedded_asset("src/lib.rs"));
    }

    #[test]
    fn backtest_replays_mini_git_repo_and_detects_body_and_fallback_commits() {
        let base = std::env::temp_dir().join(format!("carnage_bt_unit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src")).unwrap();

        let run_git = |args: &[&str]| {
            let st = Command::new("git")
                .arg("-C")
                .arg(&base)
                .args(args)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(st.status.success(), "git {:?} failed", args);
        };

        run_git(&["init", "-q"]);
        fs::write(
            base.join("Cargo.toml"),
            "[package]\nname = \"bt\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            base.join("src/lib.rs"),
            "pub fn f(x: i32) -> i32 { x + 1 }\n",
        )
        .unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-q", "-m", "init"]);

        // Commit 2: concrete body-only edit
        fs::write(
            base.join("src/lib.rs"),
            "pub fn f(x: i32) -> i32 { x + 2 }\n",
        )
        .unwrap();
        run_git(&["commit", "-q", "-am", "body edit"]);

        // Commit 3: signature edit (fallback)
        fs::write(
            base.join("src/lib.rs"),
            "pub fn f(x: i64) -> i64 { x + 2 }\n",
        )
        .unwrap();
        run_git(&["commit", "-q", "-am", "sig edit"]);

        // Commit 4: non-Rust doc edit
        fs::write(base.join("README.md"), "# docs\n").unwrap();
        run_git(&["add", "README.md"]);
        run_git(&["commit", "-q", "-m", "docs"]);

        let report = run_backtest(
            &base,
            &BacktestConfig {
                max_commits: 10,
                seed_test: false,
                live_check: false,
                max_live_commits: 0,
            },
        )
        .unwrap();

        assert_eq!(report.traffic.commits_replayed, 3);
        assert_eq!(report.traffic.non_rust_commits, 1);
        assert_eq!(report.traffic.rust_commits, 2);
        assert_eq!(report.traffic.body_only_commits, 1);
        assert_eq!(report.traffic.fallback_commits, 1);
        assert_eq!(report.traffic.bazel_rbe_cutoff_commits, 1);
        assert_eq!(report.errors.gate_header_divergences, 0);
        assert_eq!(report.errors.parse_errors, 0);

        let _ = fs::remove_dir_all(&base);
    }
}
