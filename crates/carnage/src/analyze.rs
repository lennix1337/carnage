//! Static workspace analyzer (`carnage analyze -w <ws> [--json]`) that ranks
//! velocity and correctness (sans-IO) refactoring opportunities by impact.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use syn::{Item, ItemFn};

use crate::gate::check_sig_and_body_eligibility;
use crate::workspace::WorkspaceState;

#[derive(Debug, Clone, Serialize)]
pub struct VelocityHotspot {
    pub crate_name: String,
    pub file: String,
    pub fn_name: String,
    pub reason: String,
    pub rdeps: usize,
    pub body_lines: usize,
    pub score: usize,
    pub suggestion: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SansIoHotspot {
    pub crate_name: String,
    pub file: String,
    pub pattern: String,
    pub count: usize,
    pub suggestion: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnalyzeReport {
    pub workspace_crates: usize,
    pub isolated_fns: usize,
    pub velocity_hotspots: Vec<VelocityHotspot>,
    pub sans_io_hotspots: Vec<SansIoHotspot>,
}

const SANS_IO_PATTERNS: &[(&str, &str)] = &[
    ("std::fs::", "Pass a narrow `Fs` trait and enforce with `clippy.toml` (`disallowed-types`)"),
    ("std::net::", "Pass a narrow `Net` trait for deterministic sans-IO testing"),
    ("SystemTime::now", "Pass a `Clock` trait instead of reading wall-clock time"),
    ("thread::sleep", "Replace wall-clock sleeps with deterministic virtual clocks or `turmoil`"),
];

pub fn run_analyze(workspace: &Path) -> Result<AnalyzeReport, String> {
    let state = WorkspaceState::discover(workspace)?;
    let mut isolated_fns = 0usize;
    let mut velocity_hotspots = Vec::new();
    let mut sans_io_hotspots = Vec::new();

    for (crate_name, info) in &state.crates {
        let rdeps = info.rdeps.len();
        if info.rs_files.len() > 50 {
            let est_ms = (info.rs_files.len() as f64 * 0.35).round() as usize;
            velocity_hotspots.push(VelocityHotspot {
                crate_name: crate_name.clone(),
                file: info
                    .manifest_dir
                    .strip_prefix(workspace)
                    .unwrap_or(&info.manifest_dir)
                    .display()
                    .to_string(),
                fn_name: "<monolithic crate>".to_string(),
                reason: format!(
                    "monolithic crate ({} .rs files, ~{} ms serial rustc expand+resolve floor)",
                    info.rs_files.len(),
                    est_ms
                ),
                rdeps,
                body_lines: info.rs_files.len(),
                score: info.rs_files.len() * (rdeps + 1),
                suggestion: "Split top-level submodules into smaller workspace crates to unlock 12-15 ms warm checks".to_string(),
            });
        }
        for file_path in &info.rs_files {
            let Ok(src) = fs::read_to_string(file_path) else {
                continue;
            };
            let rel = file_path
                .strip_prefix(workspace)
                .unwrap_or(file_path)
                .display()
                .to_string();

            // 1. Correctness / sans-IO scan (skip test/bin files)
            if !rel.contains("/bin/") && !rel.ends_with("_test.rs") {
                for &(pat, suggestion) in SANS_IO_PATTERNS {
                    let count = src.matches(pat).count();
                    if count > 0 {
                        sans_io_hotspots.push(SansIoHotspot {
                            crate_name: crate_name.clone(),
                            file: rel.clone(),
                            pattern: pat.to_string(),
                            count,
                            suggestion: suggestion.to_string(),
                        });
                    }
                }
            }

            // 2. Velocity scan: find non-eligible functions with large bodies
            let Ok(parsed) = syn::parse_file(&src) else {
                continue;
            };
            for item in &parsed.items {
                if let Item::Fn(ItemFn {
                    vis,
                    attrs,
                    sig,
                    block,
                }) = item
                {
                    match check_sig_and_body_eligibility(vis, attrs, sig, block) {
                        Ok(()) => isolated_fns += 1,
                        Err(reason) => {
                            let body_lines = block.stmts.len();
                            if body_lines >= 4 {
                                let score = body_lines * (rdeps + 1);
                                velocity_hotspots.push(VelocityHotspot {
                                    crate_name: crate_name.clone(),
                                    file: rel.clone(),
                                    fn_name: sig.ident.to_string(),
                                    reason: reason.to_string(),
                                    rdeps,
                                    body_lines,
                                    score,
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
        }
    }

    velocity_hotspots.sort_by_key(|a| std::cmp::Reverse(a.score));
    velocity_hotspots.truncate(15);
    sans_io_hotspots.sort_by_key(|a| std::cmp::Reverse(a.count));
    sans_io_hotspots.truncate(15);

    Ok(AnalyzeReport {
        workspace_crates: state.crates.len(),
        isolated_fns,
        velocity_hotspots,
        sans_io_hotspots,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RatchetBaseline {
    pub velocity_hotspots: usize,
    pub max_velocity_score: usize,
    pub sans_io_hotspots: usize,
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
        }
    }
}

pub fn evaluate_ratchet(baseline: &RatchetBaseline, current: &RatchetBaseline) -> RatchetResult {
    let mut regressions = Vec::new();
    if current.velocity_hotspots > baseline.velocity_hotspots {
        regressions.push(format!(
            "velocity_hotspots regressed: {} -> {}",
            baseline.velocity_hotspots, current.velocity_hotspots
        ));
    }
    if current.max_velocity_score > baseline.max_velocity_score {
        regressions.push(format!(
            "max_velocity_score regressed: {} -> {}",
            baseline.max_velocity_score, current.max_velocity_score
        ));
    }
    if current.sans_io_hotspots > baseline.sans_io_hotspots {
        regressions.push(format!(
            "sans_io_hotspots regressed: {} -> {}",
            baseline.sans_io_hotspots, current.sans_io_hotspots
        ));
    }
    let ok = regressions.is_empty();
    let tightened = ok
        && (current.velocity_hotspots < baseline.velocity_hotspots
            || current.max_velocity_score < baseline.max_velocity_score
            || current.sans_io_hotspots < baseline.sans_io_hotspots);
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

    if update || !path.exists() {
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
    if res.tightened {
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
    fn ratchet_blocks_regressions_and_tightens_on_improvement() {
        let base = RatchetBaseline {
            velocity_hotspots: 5,
            max_velocity_score: 40,
            sans_io_hotspots: 3,
        };
        let same = evaluate_ratchet(&base, &base);
        assert!(same.ok && !same.tightened);

        let worse = RatchetBaseline {
            velocity_hotspots: 6,
            max_velocity_score: 40,
            sans_io_hotspots: 4,
        };
        let reg = evaluate_ratchet(&base, &worse);
        assert!(!reg.ok && reg.regressions.len() == 2);

        let better = RatchetBaseline {
            velocity_hotspots: 4,
            max_velocity_score: 30,
            sans_io_hotspots: 3,
        };
        let imp = evaluate_ratchet(&base, &better);
        assert!(imp.ok && imp.tightened);
    }
}
