//! Static workspace analyzer (`carnage analyze -w <ws> [--json]`) that ranks
//! velocity and correctness (sans-IO) refactoring opportunities by impact.

use std::fs;
use std::path::Path;

use serde::Serialize;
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

    velocity_hotspots.sort_by(|a, b| b.score.cmp(&a.score));
    velocity_hotspots.truncate(15);
    sans_io_hotspots.sort_by(|a, b| b.count.cmp(&a.count));
    sans_io_hotspots.truncate(15);

    Ok(AnalyzeReport {
        workspace_crates: state.crates.len(),
        isolated_fns,
        velocity_hotspots,
        sans_io_hotspots,
    })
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
}
