mod check;
mod gate;
mod workspace;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: brs <check|status> [--workspace <dir>] [--json]");
        return ExitCode::from(2);
    }

    let cmd = args[1].as_str();
    let mut ws_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut json_out = false;

    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--workspace" | "-w" => {
                if let Some(p) = args.get(i + 1) {
                    ws_dir = PathBuf::from(p);
                    i += 2;
                } else {
                    eprintln!("missing path for --workspace");
                    return ExitCode::from(2);
                }
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            other => {
                eprintln!("unknown arg: {other}");
                return ExitCode::from(2);
            }
        }
    }

    match cmd {
        "check" => match check::run_check(&ws_dir) {
            Ok(report) => {
                if json_out {
                    println!("{}", serde_json::to_string(&report).unwrap());
                } else {
                    println!(
                        "brs check [{}] {:.2} ms (gate {:.2} ms, rustc {:.2} ms) ok={} skipped_rdeps={}",
                        report.mode,
                        report.elapsed_ms,
                        report.gate_ms,
                        report.rustc_ms,
                        report.ok,
                        report.skipped_rdeps.len()
                    );
                    if !report.ok && !report.stderr.is_empty() {
                        eprint!("{}", report.stderr);
                    }
                }
                if report.ok { ExitCode::SUCCESS } else { ExitCode::from(1) }
            }
            Err(e) => {
                eprintln!("brs check error: {e}");
                ExitCode::from(1)
            }
        },
        "status" => {
            match workspace::WorkspaceState::load_cached(&ws_dir) {
                Some(st) => {
                    println!(
                        "brs state: {} crates, {} tracked files",
                        st.crates.len(),
                        st.fingerprints.len()
                    );
                    ExitCode::SUCCESS
                }
                None => {
                    println!("brs state: cold (run `brs check` first)");
                    ExitCode::SUCCESS
                }
            }
        }
        other => {
            eprintln!("unknown command: {other}");
            ExitCode::from(2)
        }
    }
}
