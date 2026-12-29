use std::env;
use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use carnage::{analyze, check, daemon, driver_client, header, init, workspace};
use daemon::{DaemonRequest, DaemonResponse};

fn strip_ansi(s: &str) -> String {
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

fn stderr_ends_with_error_summary(stderr: &str) -> bool {
    stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|line| {
            let clean = if line.as_bytes().contains(&0x1b) {
                strip_ansi(line)
            } else {
                line.to_string()
            };
            let trimmed = clean.trim();
            trimmed.starts_with("error: could not compile")
                || trimmed.starts_with("error: aborting due to")
        })
}

fn format_check_verbose_footer(report: &check::CheckReport, driver_missing: bool) -> String {
    let mut line = format!(
        "carnage check [{}] {:.2} ms (gate {:.2} ms, rustc {:.2} ms) ok={} skipped_rdeps={}",
        report.mode,
        report.elapsed_ms,
        report.gate_ms,
        report.rustc_ms,
        report.ok,
        report.skipped_rdeps.len()
    );
    if driver_missing && !report.mode.contains("driver") {
        line.push_str(" driver=missing (run 'carnage install-driver')");
    }
    line
}

fn format_check_output(report: &check::CheckReport, color: bool, verbose: bool) -> String {
    let driver_missing = verbose && driver_client::locate_driver_binary().is_none();
    format_check_output_with_driver(report, color, verbose, driver_missing)
}

fn format_check_output_with_driver(
    report: &check::CheckReport,
    color: bool,
    verbose: bool,
    driver_missing: bool,
) -> String {
    let mut out = String::new();
    if report.mode == "fallback-full" || report.mode == "daemon-symbol-scoped" {
        out.push_str(&report.stderr);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    } else {
        let checking_verb = if color {
            "\x1b[1;32m    Checking\x1b[0m"
        } else {
            "    Checking"
        };
        let finished_verb = if color {
            "\x1b[1;32m    Finished\x1b[0m"
        } else {
            "    Finished"
        };
        let error_prefix = if color {
            "\x1b[1;31merror\x1b[0m"
        } else {
            "error"
        };

        for crate_name in &report.edited_crates {
            let _ = writeln!(out, "{checking_verb} {crate_name}");
        }
        if !report.stderr.is_empty() {
            out.push_str(&report.stderr);
            if !report.stderr.ends_with('\n') {
                out.push('\n');
            }
        }
        if report.ok {
            let secs = report.elapsed_ms / 1000.0;
            let _ = writeln!(
                out,
                "{finished_verb} `dev` profile [unoptimized + debuginfo] target(s) in {secs:.2}s"
            );
        } else if !stderr_ends_with_error_summary(&report.stderr) {
            if report.edited_crates.len() == 1 {
                let _ = writeln!(
                    out,
                    "{error_prefix}: could not compile `{}`",
                    report.edited_crates[0]
                );
            } else if !report.edited_crates.is_empty() {
                let _ = writeln!(
                    out,
                    "{error_prefix}: could not compile {}",
                    report.edited_crates.join(", ")
                );
            } else {
                let _ = writeln!(out, "{error_prefix}: check failed");
            }
        }
    }

    if verbose {
        let _ = writeln!(out, "{}", format_check_verbose_footer(report, driver_missing));
    }
    out
}

fn format_test_verbose_footer(report: &daemon::TestReport) -> String {
    format!(
        "carnage test [{}] {:.2} ms (gate {:.2}, rustc {:.2}, clif {:.2}, patch {:.3}, run {:.2}) ok={} run={} pass={} fail={} skip={}",
        report.mode,
        report.elapsed_ms,
        report.gate_ms,
        report.rustc_ms,
        report.cranelift_ms,
        report.patch_ms,
        report.run_ms,
        report.ok,
        report.tests_run.len(),
        report.tests_passed.len(),
        report.tests_failed.len(),
        report.tests_skipped.len(),
    )
}

fn format_fast_path_test_output(
    report: &daemon::TestReport,
    color: bool,
    verbose: bool,
) -> String {
    let mut out = daemon::format_fast_path_test_output(report, color).unwrap_or_default();
    if verbose {
        let _ = writeln!(out, "{}", format_test_verbose_footer(report));
    }
    out
}

fn print_usage() {
    eprintln!("carnage — sub-second Rust check, hot-patched test, and velocity ratchet");
    eprintln!();
    eprintln!("Usage: carnage <command> [-w <dir>] [-p <pkg>] [-v|--verbose] [--json] [-- <test_args>...]");
    eprintln!();
    eprintln!("Commands:");
    eprintln!("  check          Fast concrete-body check (auto-uses daemon if running)");
    eprintln!("  test           Hot-patched, call-graph-scoped tests (auto-starts daemon)");
    eprintln!("  run            Fast fail-fast / cached dev binary runner (falls back to cargo run)");
    eprintln!("  clippy         Run cargo clippy with workspace sans-IO clippy.toml (-D warnings)");
    eprintln!("  status         Show daemon cache stats and driver status (driver=ready)");
    eprintln!("  install-driver Install nightly carnage-driver (15-30 ms RAM checks + call graph)");
    eprintln!("  compare        Benchmark cargo vs carnage side-by-side on this workspace");
    eprintln!("  classify-diff  Classify git diff blast_radius as `isolated` or `pub-interface`");
    eprintln!("  ratchet        Rank hotspots, lock/tighten .carnage/ratchet.txt (--init, --update, --check)");
}

fn ensure_daemon(ws_dir: &std::path::Path) -> Result<(), String> {
    if let Ok(DaemonResponse::Status(st)) = daemon::send_request(ws_dir, &DaemonRequest::Status) {
        if st.binary_id == daemon::current_binary_id() {
            return Ok(());
        }
        // Stale daemon binary detected after upgrade: shut it down and restart cleanly.
        let _ = daemon::send_request(ws_dir, &DaemonRequest::Shutdown);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let exe = env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let log_dir = workspace::ensure_cache_dir(ws_dir)
        .unwrap_or_else(|_| workspace::cache_dir(ws_dir));
    let log_path = log_dir.join("daemon.log");
    #[allow(clippy::disallowed_types)]
    let stderr_stdio = std::fs::File::create(&log_path)
        .map(std::process::Stdio::from)
        .unwrap_or_else(|_| std::process::Stdio::null());
    let mut child = Command::new(exe)
        .arg("daemon")
        .arg("-w")
        .arg(ws_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(stderr_stdio)
        .spawn()
        .map_err(|e| format!("spawn daemon: {e}"))?;
    for _ in 0..600 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if daemon::send_request(ws_dir, &DaemonRequest::Status).is_ok() {
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!(
                "daemon exited early ({status}); see {}:\n{}",
                log_path.display(),
                log.trim()
            ));
        }
    }
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    Err(format!(
        "daemon did not become ready within 60s; see {}:\n{}",
        log_path.display(),
        log.trim()
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedCli {
    Version,
    Help { exit_code: u8 },
    Header(Vec<String>),
    Command(CliOptions),
}

#[derive(Debug, PartialEq, Eq)]
struct CliOptions {
    cmd: String,
    ws_dir: PathBuf,
    package: Option<String>,
    json_out: bool,
    verbose: bool,
    force: bool,
    do_init: bool,
    do_update: bool,
    check_only: bool,
    test_args: Vec<String>,
    bin_name: Option<String>,
    base_ref: String,
    head_ref: String,
    old_files: Vec<PathBuf>,
    new_files: Vec<PathBuf>,
    passthrough_args: Vec<String>,
    cargo_extra_args: Vec<String>,
}

fn parse_cli_args(raw_args: &[String], default_ws_dir: PathBuf, default_verbose: bool) -> Result<ParsedCli, String> {
    let mut args: Vec<String> = raw_args.to_vec();
    // Support `cargo carnage <subcommand>` invocation seamlessly.
    if args.get(1).map(String::as_str) == Some("carnage") {
        args.remove(1);
    }
    if args.len() >= 2 && (args[1] == "--version" || args[1] == "-V") {
        return Ok(ParsedCli::Version);
    }
    if args.len() >= 2 && args[1] == "header" {
        return Ok(ParsedCli::Header(args[2..].to_vec()));
    }
    if args.len() < 2 || args[1] == "-h" || args[1] == "--help" {
        return Ok(ParsedCli::Help {
            exit_code: if args.len() < 2 { 2 } else { 0 },
        });
    }

    let cmd = args[1].clone();
    let mut opts = CliOptions {
        cmd: cmd.clone(),
        ws_dir: default_ws_dir,
        package: None,
        json_out: false,
        verbose: default_verbose,
        force: false,
        do_init: false,
        do_update: false,
        check_only: false,
        test_args: Vec::new(),
        bin_name: None,
        base_ref: String::from("HEAD~1"),
        head_ref: String::from("HEAD"),
        old_files: Vec::new(),
        new_files: Vec::new(),
        passthrough_args: Vec::new(),
        cargo_extra_args: Vec::new(),
    };

    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--" => {
                opts.test_args.extend(args[i + 1..].iter().cloned());
                opts.passthrough_args.extend_from_slice(&args[i + 1..]);
                break;
            }
            "--old" => {
                if let Some(p) = args.get(i + 1) {
                    opts.old_files.push(PathBuf::from(p));
                    i += 2;
                } else {
                    return Err("missing path for --old".into());
                }
            }
            "--new" => {
                if let Some(p) = args.get(i + 1) {
                    opts.new_files.push(PathBuf::from(p));
                    i += 2;
                } else {
                    return Err("missing path for --new".into());
                }
            }
            "--head" => {
                if let Some(h) = args.get(i + 1) {
                    opts.head_ref = h.clone();
                    i += 2;
                } else {
                    return Err("missing git ref for --head".into());
                }
            }
            "--base" => {
                if let Some(b) = args.get(i + 1) {
                    opts.base_ref = b.clone();
                    i += 2;
                } else {
                    return Err("missing git ref for --base".into());
                }
            }
            "--bin" => {
                if let Some(b) = args.get(i + 1) {
                    opts.bin_name = Some(b.clone());
                    i += 2;
                } else {
                    return Err("missing name for --bin".into());
                }
            }
            "--workspace" | "-w" => {
                if let Some(p) = args.get(i + 1) {
                    opts.ws_dir = PathBuf::from(p);
                    i += 2;
                } else {
                    return Err("missing path for --workspace".into());
                }
            }
            "--package" | "-p" => {
                if let Some(pkg) = args.get(i + 1) {
                    opts.package = Some(pkg.clone());
                    i += 2;
                } else {
                    return Err("missing crate name for --package".into());
                }
            }
            "--json" => {
                opts.json_out = true;
                i += 1;
            }
            "-v" | "--verbose" => {
                opts.verbose = true;
                i += 1;
            }
            "--force" => {
                opts.force = true;
                i += 1;
            }
            "--update" => {
                opts.do_update = true;
                i += 1;
            }
            "--init" => {
                opts.do_init = true;
                i += 1;
            }
            "--check" => {
                opts.check_only = true;
                i += 1;
            }
            "-h" | "--help" => {
                return Ok(ParsedCli::Help { exit_code: 0 });
            }
            other => {
                if cmd == "run" || cmd == "clippy" {
                    opts.cargo_extra_args.push(other.to_string());
                    i += 1;
                } else {
                    return Err(format!("unknown arg: {other}"));
                }
            }
        }
    }

    Ok(ParsedCli::Command(opts))
}

fn main() -> ExitCode {
    if let Some(code) = check::maybe_run_rustc_wrapper() {
        return code;
    }
    let raw_args: Vec<String> = env::args().collect();
    let default_ws_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let default_verbose = env::var("CARNAGE_VERBOSE")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    let opts = match parse_cli_args(&raw_args, default_ws_dir, default_verbose) {
        Ok(ParsedCli::Version) => {
            println!("carnage {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Ok(ParsedCli::Header(header_args)) => {
            return header::run_header_wrapper(&header_args);
        }
        Ok(ParsedCli::Help { exit_code }) => {
            print_usage();
            return ExitCode::from(exit_code);
        }
        Ok(ParsedCli::Command(opts)) => opts,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    if let Some(ref pkg) = opts.package {
        // SAFETY: single-threaded CLI arg parsing before any threads spawn.
        unsafe { env::set_var("CARNAGE_PACKAGE", pkg) };
    }

    let CliOptions {
        cmd,
        ws_dir,
        package: _,
        json_out,
        verbose,
        force,
        do_init,
        do_update,
        check_only,
        test_args,
        bin_name,
        base_ref,
        head_ref,
        old_files,
        new_files,
        passthrough_args,
        cargo_extra_args,
    } = opts;
    let cmd = cmd.as_str();

    if verbose
        && matches!(cmd, "check" | "test")
        && let Some(bin) = driver_client::locate_driver_binary()
        && let Err(issue) = driver_client::driver_abi_check(&bin, &ws_dir)
    {
        eprintln!("{issue}");
    }

    match cmd {
        "ratchet" => {
            if do_init
                && let Err(e) = init::run_init(&ws_dir, force)
            {
                eprintln!("carnage ratchet --init error: {e}");
                return ExitCode::from(1);
            }
            match analyze::run_ratchet(&ws_dir, do_init || do_update || force, check_only) {
                Ok(res) => {
                    if json_out {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap());
                    } else if res.ok {
                        let breakdown = analyze::format_category_breakdown(&res.category_counts);
                        if res.tightened {
                            if check_only {
                                if breakdown.is_empty() {
                                    println!(
                                        "carnage ratchet: OK ({} -> {}, {} fixed; --check read-only)",
                                        res.baseline_count,
                                        res.current_count,
                                        res.fixed.len()
                                    );
                                } else {
                                    println!(
                                        "carnage ratchet: OK ({} -> {}, {} fixed; --check read-only: {breakdown})",
                                        res.baseline_count,
                                        res.current_count,
                                        res.fixed.len()
                                    );
                                }
                            } else if breakdown.is_empty() {
                                println!(
                                    "carnage ratchet: TIGHTENED ({} -> {}, {} fixed)",
                                    res.baseline_count,
                                    res.current_count,
                                    res.fixed.len()
                                );
                            } else {
                                println!(
                                    "carnage ratchet: TIGHTENED ({} -> {}, {} fixed: {breakdown})",
                                    res.baseline_count,
                                    res.current_count,
                                    res.fixed.len()
                                );
                            }
                        } else if breakdown.is_empty() {
                            println!("carnage ratchet: OK ({} entries)", res.current_count);
                        } else {
                            println!(
                                "carnage ratchet: OK ({} entries: {breakdown})",
                                res.current_count
                            );
                        }
                    } else {
                        eprintln!(
                            "carnage ratchet: REGRESSION ({} new)",
                            res.regressions.len()
                        );
                        for r in &res.regressions {
                            eprintln!("  + {r}");
                        }
                    }
                    if res.ok {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                Err(e) => {
                    eprintln!("carnage ratchet error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "analyze" => match analyze::run_analyze(&ws_dir) {
            Ok(report) => {
                if json_out {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                } else {
                    println!(
                        "Workspace: {} crates, {} isolated concrete fns, {} deps ({} proc-macro), {} unsafe, {} panic sites",
                        report.workspace_crates,
                        report.isolated_fns,
                        report.dep_count,
                        report.proc_macro_deps,
                        report.unsafe_blocks,
                        report.panic_sites
                    );
                    if driver_client::locate_driver_binary().is_none() {
                        println!("Driver: missing -> run `carnage install-driver`");
                    }
                    for h in &report.velocity_hotspots {
                        if h.blast_radius == "pub-fanout" {
                            println!(
                                "pub_fanout {} ({} pub items x {} rdeps = {})",
                                h.crate_name, h.body_lines, h.rdeps, h.score
                            );
                        }
                    }
                    let mut hotspots = report
                        .velocity_hotspots
                        .iter()
                        .filter(|h| h.blast_radius != "pub-fanout")
                        .peekable();
                    if hotspots.peek().is_some() {
                        println!("\nTop Velocity Refactoring Hotspots (.rmeta leaks):");
                        for h in hotspots.take(15) {
                            println!(
                                "  [score {:>3}] {}:{}-{} [{}] `{}` ({}, {} rdeps, {} stmts) -> {}",
                                h.score,
                                h.file,
                                h.start_line,
                                h.end_line,
                                h.blast_radius,
                                h.fn_name,
                                h.reason,
                                h.rdeps,
                                h.body_lines,
                                h.suggestion
                            );
                        }
                    }
                    if !report.sans_io_hotspots.is_empty() {
                        println!("\nTop Correctness / Sans-IO Hotspots:");
                        for h in report.sans_io_hotspots.iter().take(15) {
                            println!(
                                "  [{}x] {}:{}-{} `{}` -> {}",
                                h.count, h.file, h.start_line, h.end_line, h.pattern, h.suggestion
                            );
                        }
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("carnage analyze error: {e}");
                ExitCode::from(1)
            }
        },
        "init" => match init::run_init(&ws_dir, force) {
            Ok(report) => {
                if json_out {
                    println!(
                        "{}",
                        serde_json::json!({
                            "created": report.created,
                            "overwritten": report.overwritten,
                            "skipped": report.skipped,
                        })
                    );
                } else {
                    for p in &report.created {
                        println!("created:     {}", p.display());
                    }
                    for p in &report.overwritten {
                        println!("overwritten: {}", p.display());
                    }
                    for p in &report.skipped {
                        println!("skipped:     {}", p.display());
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("carnage init error: {e}");
                ExitCode::from(1)
            }
        },
        "install-driver" => match driver_client::install_driver() {
            Ok(path) => {
                if json_out {
                    println!(
                        "{}",
                        serde_json::json!({
                            "ok": true,
                            "driver_path": path,
                        })
                    );
                } else {
                    println!("carnage-driver installed and ready ({})", path.display());
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("carnage install-driver error: {e}");
                ExitCode::from(1)
            }
        },
        "doctor" => {
            let rustc_ver = Command::new("rustc")
                .arg("--version")
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_else(|_| "missing".into());
            let driver_path = driver_client::locate_driver_binary();
            let driver_bin = driver_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "missing (run `carnage install-driver`)".into());
            let daemon_up = daemon::send_request(&ws_dir, &DaemonRequest::Status).is_ok();
            if json_out {
                let info = serde_json::json!({
                    "rustc": rustc_ver,
                    "carnage_driver": driver_bin,
                    "daemon_running": daemon_up,
                    "workspace": ws_dir,
                });
                println!("{}", serde_json::to_string(&info).unwrap());
            } else {
                println!("rustc:          {rustc_ver}");
                println!("carnage-driver: {driver_bin}");
                println!("daemon_running: {daemon_up}");
                println!("workspace:      {}", ws_dir.display());
            }
            ExitCode::SUCCESS
        }
        "daemon" => match daemon::serve(&ws_dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("carnage daemon error: {e}");
                ExitCode::from(1)
            }
        },
        "stop" => match daemon::send_request(&ws_dir, &DaemonRequest::Shutdown) {
            Ok(DaemonResponse::Ack(msg)) => {
                if !json_out {
                    println!("carnage daemon: {msg}");
                }
                ExitCode::SUCCESS
            }
            Ok(other) => {
                eprintln!("unexpected response: {other:?}");
                ExitCode::from(1)
            }
            Err(e) => {
                eprintln!("carnage stop error: {e}");
                ExitCode::from(1)
            }
        },
        "check" => {
            let is_tty = std::io::stderr().is_terminal();
            let color = !json_out && is_tty;
            let req = match env::var("CARNAGE_PACKAGE") {
                Ok(pkg) if !pkg.is_empty() => DaemonRequest::CheckScoped {
                    package: pkg,
                    color,
                },
                _ => DaemonRequest::Check { color },
            };
            let report_res = match daemon::send_request(&ws_dir, &req) {
                Ok(DaemonResponse::Check(rep)) => Ok(rep),
                Ok(DaemonResponse::Error(e)) => Err(e),
                _ => check::run_check_with_color(&ws_dir, color),
            };
            match report_res {
                Ok(report) => {
                    if json_out {
                        println!("{}", serde_json::to_string(&report).unwrap());
                    } else {
                        let out = format_check_output(&report, color, verbose);
                        if !out.is_empty() {
                            eprint!("{out}");
                        }
                    }
                    if report.ok {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(1)
                    }
                }
                Err(e) => {
                    eprintln!("carnage check error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "test" => {
            if let Err(e) = ensure_daemon(&ws_dir) {
                eprintln!("carnage test error: {e}");
                return ExitCode::from(1);
            }
            let is_tty = std::io::stdout().is_terminal();
            let stream = !json_out;
            let color = !json_out && is_tty;
            let req = match env::var("CARNAGE_PACKAGE") {
                Ok(pkg) if !pkg.is_empty() => DaemonRequest::TestScoped {
                    package: pkg,
                    test_args,
                    stream,
                    color,
                },
                _ => DaemonRequest::Test {
                    test_args,
                    stream,
                    color,
                },
            };
            let mut streamed_any = false;
            let resp = if stream {
                daemon::send_request_streaming(&ws_dir, &req, |is_stderr, data| {
                    streamed_any = true;
                    if is_stderr {
                        let mut err = std::io::stderr().lock();
                        let _ = err.write_all(data.as_bytes());
                        let _ = err.flush();
                    } else {
                        let mut out = std::io::stdout().lock();
                        let _ = out.write_all(data.as_bytes());
                        let _ = out.flush();
                    }
                })
            } else {
                daemon::send_request(&ws_dir, &req)
            };
            match resp {
                Ok(DaemonResponse::Test(report)) => {
                    if json_out {
                        println!("{}", serde_json::to_string(&report).unwrap());
                    } else {
                        let out = format_fast_path_test_output(&report, color, verbose);
                        if !out.is_empty() {
                            print!("{out}");
                        }
                        if !report.ok && !streamed_any {
                            if !report.tests_failed.is_empty() {
                                eprintln!("FAILED tests: {:?}", report.tests_failed);
                            }
                            if !report.stderr.is_empty() {
                                eprint!("{}", report.stderr);
                            }
                        }
                    }
                    if report.ok {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(report.exit_code.clamp(1, 255) as u8)
                    }
                }
                Ok(DaemonResponse::Error(e)) => {
                    eprintln!("carnage test error: {e}");
                    ExitCode::from(1)
                }
                Err(e) => {
                    eprintln!("carnage test requires running daemon (`carnage daemon -w <dir>`): {e}");
                    ExitCode::from(1)
                }
                _ => ExitCode::from(1),
            }
        }
        "run" => {
            let pkg = env::var("CARNAGE_PACKAGE").ok().filter(|s| !s.is_empty());
            let target_bin = bin_name.clone().or_else(|| pkg.clone());
            let bypass_debug_shortcut = cargo_extra_args.iter().any(|a| {
                a == "--release"
                    || a == "-r"
                    || a == "--profile"
                    || a.starts_with("--profile=")
                    || a == "--example"
                    || a.starts_with("--example=")
                    || a == "--features"
                    || a.starts_with("--features=")
                    || a == "-F"
                    || a == "--all-features"
                    || a == "--no-default-features"
                    || a == "--target"
                    || a.starts_with("--target=")
            });
            // Fast path when daemon is already warm: fail fast in 12-60ms on compile errors,
            // or execute the cached debug binary directly on no-change (~2-5ms, zero cargo overhead).
            let color = std::io::stderr().is_terminal();
            let req = match &pkg {
                Some(p) => DaemonRequest::CheckScoped {
                    package: p.clone(),
                    color,
                },
                None => DaemonRequest::Check { color },
            };
            if !bypass_debug_shortcut
                && let Ok(DaemonResponse::Check(res)) = daemon::send_request(&ws_dir, &req)
            {
                if !res.ok {
                    eprintln!(
                        "carnage run [{}] FAIL ({:.2}ms)",
                        res.mode, res.elapsed_ms
                    );
                    if !res.stderr.is_empty() {
                        eprintln!("{}", res.stderr);
                    }
                    return ExitCode::from(1);
                }
                if res.mode == "daemon-no-change"
                    && let Some(ref bname) = target_bin
                {
                    let bin_path = ws_dir.join("target").join("debug").join(bname);
                    if bin_path.is_file() {
                        let status = Command::new(&bin_path)
                            .args(&passthrough_args)
                            .current_dir(&ws_dir)
                            .status();
                        return match status {
                            Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
                            Err(e) => {
                                eprintln!("carnage run exec error: {e}");
                                ExitCode::from(1)
                            }
                        };
                    }
                }
            }
            // Fallback / rebuild path: invoke `cargo run` with all forwarded flags and inherited stdio.
            let mut cmd = Command::new("cargo");
            cmd.arg("run").current_dir(&ws_dir);
            if let Some(ref p) = pkg {
                cmd.arg("-p").arg(p);
            }
            if let Some(ref b) = bin_name {
                cmd.arg("--bin").arg(b);
            }
            cmd.args(&cargo_extra_args);
            if !passthrough_args.is_empty() {
                cmd.arg("--").args(&passthrough_args);
            }
            match cmd.status() {
                Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
                Err(e) => {
                    eprintln!("carnage run cargo error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "clippy" => {
            let pkg = env::var("CARNAGE_PACKAGE").ok().filter(|s| !s.is_empty());
            let mut cmd = Command::new("cargo");
            cmd.arg("clippy").current_dir(&ws_dir);
            if let Some(ref p) = pkg {
                cmd.arg("-p").arg(p);
            }
            if cargo_extra_args.is_empty() {
                cmd.arg("--all-targets");
            } else {
                cmd.args(&cargo_extra_args);
            }
            if passthrough_args.is_empty() {
                cmd.args(["--", "-D", "warnings"]);
            } else {
                cmd.arg("--").args(&passthrough_args);
            }
            match cmd.status() {
                Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
                Err(e) => {
                    eprintln!("carnage clippy error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "compare" => {
            let pkg = env::var("CARNAGE_PACKAGE").ok().filter(|s| !s.is_empty());
            let state = match workspace::WorkspaceState::discover(&ws_dir) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("carnage compare discover error: {e}");
                    return ExitCode::from(1);
                }
            };
            // Warm up cargo + carnage once so both start from warm caches.
            let mut warm_cargo = Command::new("cargo");
            warm_cargo.arg("check").current_dir(&ws_dir);
            if let Some(ref p) = pkg {
                warm_cargo.arg("-p").arg(p);
            }
            let _ = warm_cargo.output();
            let _ = ensure_daemon(&ws_dir);

            // Scenario 1: No-change check
            let t0 = std::time::Instant::now();
            let mut c1 = Command::new("cargo");
            c1.arg("check").current_dir(&ws_dir);
            if let Some(ref p) = pkg {
                c1.arg("-p").arg(p);
            }
            let _ = c1.output();
            let cargo_nochange_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let req = match &pkg {
                Some(p) => DaemonRequest::CheckScoped {
                    package: p.clone(),
                    color: false,
                },
                None => DaemonRequest::Check { color: false },
            };
            let t1 = std::time::Instant::now();
            let _ = daemon::send_request(&ws_dir, &req);
            let carnage_nochange_ms = t1.elapsed().as_secs_f64() * 1000.0;

            // Scenario 2: Find an eligible concrete fn body, inject `let _ = 0;`, measure both, restore.
            let mut target_edit: Option<(PathBuf, String, String)> = None;
            'find_fn: for (cname, cinfo) in &state.crates {
                if let Some(ref p) = pkg
                    && cname != p
                {
                    continue;
                }
                for fpath in &cinfo.rs_files {
                    let Ok(orig) = std::fs::read_to_string(fpath) else {
                        continue;
                    };
                    let search_region = orig.split("#[cfg(test)]").next().unwrap_or(&orig);
                    if let Some(fn_pos) = search_region.find("pub fn ")
                        && let Some(rel_brace) = search_region[fn_pos..].find("{\n")
                    {
                        let pos = fn_pos + rel_brace;
                        let mut edited = String::with_capacity(orig.len() + 16);
                        edited.push_str(&orig[..pos + 2]);
                        edited.push_str("    let _ = 0;\n");
                        edited.push_str(&orig[pos + 2..]);
                        if let (Ok(fp1), Ok(fp2)) = (
                            carnage::gate::fingerprint_source(&orig),
                            carnage::gate::fingerprint_source(&edited),
                        ) && matches!(
                            carnage::gate::evaluate_gate(&fp1, &fp2),
                            carnage::gate::GateDecision::BodyOnly { .. }
                        ) {
                            target_edit = Some((fpath.clone(), orig, edited));
                            break 'find_fn;
                        }
                    }
                }
            }

            let (
                cargo_body_ms,
                carnage_body_ms,
                cargo_err_ms,
                carnage_err_ms,
                err_caught,
                cargo_unused_sig_ms,
                carnage_unused_sig_ms,
                cargo_used_sig_ms,
                carnage_used_sig_ms,
            ) = if let Some((fpath, orig, edited)) = target_edit {
                    let _ = std::fs::write(&fpath, &edited);
                    let tb0 = std::time::Instant::now();
                    let _ = daemon::send_request(&ws_dir, &req);
                    let cr_ms = tb0.elapsed().as_secs_f64() * 1000.0;

                    // Re-write edited file so cargo sees a fresh mtime.
                    let _ = std::fs::write(&fpath, &edited);
                    let tb1 = std::time::Instant::now();
                    let mut c2 = Command::new("cargo");
                    c2.arg("check").current_dir(&ws_dir);
                    if let Some(ref p) = pkg {
                        c2.arg("-p").arg(p);
                    }
                    let _ = c2.output();
                    let cg_ms = tb1.elapsed().as_secs_f64() * 1000.0;

                    // Scenario 3: Real type error (E0308) inside the same concrete fn body.
                    let err_src = edited.replacen(
                        "    let _ = 0;\n",
                        "    let _: usize = \"carnage_type_error\";\n",
                        1,
                    );
                    let _ = std::fs::write(&fpath, &err_src);
                    let te0 = std::time::Instant::now();
                    let cr_err_res = daemon::send_request(&ws_dir, &req);
                    let cr_err_ms = te0.elapsed().as_secs_f64() * 1000.0;
                    let caught = matches!(cr_err_res, Ok(DaemonResponse::Check(r)) if !r.ok);

                    let _ = std::fs::write(&fpath, &err_src);
                    let te1 = std::time::Instant::now();
                    let mut c3 = Command::new("cargo");
                    c3.arg("check").current_dir(&ws_dir);
                    if let Some(ref p) = pkg {
                        c3.arg("-p").arg(p);
                    }
                    let _ = c3.output();
                    let cg_err_ms = te1.elapsed().as_secs_f64() * 1000.0;

                    // Scenario 4: Unused pub fn signature edit (cutoff helps: skips unrelated rdeps).
                    let unused_sig_src = format!(
                        "{orig}\n#[allow(dead_code)]\npub fn __carnage_cmp_unused(x: i32) -> i32 {{ x + 1 }}\n"
                    );
                    let _ = std::fs::write(&fpath, &unused_sig_src);
                    let tu0 = std::time::Instant::now();
                    let _ = daemon::send_request(&ws_dir, &req);
                    let cr_unused_ms = tu0.elapsed().as_secs_f64() * 1000.0;

                    let _ = std::fs::write(&fpath, &unused_sig_src);
                    let tu1 = std::time::Instant::now();
                    let mut c4 = Command::new("cargo");
                    c4.arg("check").current_dir(&ws_dir);
                    if let Some(ref p) = pkg {
                        c4.arg("-p").arg(p);
                    }
                    let _ = c4.output();
                    let cg_unused_ms = tu1.elapsed().as_secs_f64() * 1000.0;

                    // Scenario 5: Used pub fn signature edit (cutoff fails closed -> full check).
                    let used_sig_src = orig.replacen("pub fn ", "#[inline]\npub fn ", 1);
                    let _ = std::fs::write(&fpath, &used_sig_src);
                    let ts0 = std::time::Instant::now();
                    let _ = daemon::send_request(&ws_dir, &req);
                    let cr_used_ms = ts0.elapsed().as_secs_f64() * 1000.0;

                    let _ = std::fs::write(&fpath, &used_sig_src);
                    let ts1 = std::time::Instant::now();
                    let mut c5 = Command::new("cargo");
                    c5.arg("check").current_dir(&ws_dir);
                    if let Some(ref p) = pkg {
                        c5.arg("-p").arg(p);
                    }
                    let _ = c5.output();
                    let cg_used_ms = ts1.elapsed().as_secs_f64() * 1000.0;

                    // Always restore original file bytes.
                    let _ = std::fs::write(&fpath, &orig);
                    (
                        Some(cg_ms),
                        Some(cr_ms),
                        Some(cg_err_ms),
                        Some(cr_err_ms),
                        caught,
                        Some(cg_unused_ms),
                        Some(cr_unused_ms),
                        Some(cg_used_ms),
                        Some(cr_used_ms),
                    )
                } else {
                    (None, None, None, None, false, None, None, None, None)
                };

            if json_out {
                println!(
                    "{{\"no_change\":{{\"cargo_ms\":{:.2},\"carnage_ms\":{:.2},\"speedup\":{:.2}}},\"body_edit\":{{\"cargo_ms\":{},\"carnage_ms\":{}}},\"type_error\":{{\"cargo_ms\":{},\"carnage_ms\":{},\"caught\":{}}},\"unused_pub_sig\":{{\"cargo_ms\":{},\"carnage_ms\":{}}},\"used_pub_sig\":{{\"cargo_ms\":{},\"carnage_ms\":{}}}}}",
                    cargo_nochange_ms,
                    carnage_nochange_ms,
                    cargo_nochange_ms / carnage_nochange_ms.max(0.01),
                    cargo_body_ms
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "null".into()),
                    carnage_body_ms
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "null".into()),
                    cargo_err_ms
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "null".into()),
                    carnage_err_ms
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "null".into()),
                    err_caught,
                    cargo_unused_sig_ms
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "null".into()),
                    carnage_unused_sig_ms
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "null".into()),
                    cargo_used_sig_ms
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "null".into()),
                    carnage_used_sig_ms
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "null".into()),
                );
            } else {
                println!("=== carnage compare ({}) ===", ws_dir.display());
                println!("| Scenario                          | cargo check | carnage check | Speedup |");
                println!("|-----------------------------------|------------:|--------------:|--------:|");
                println!(
                    "| No-change check                   | {:>8.1} ms | {:>10.1} ms | {:>6.1}x |",
                    cargo_nochange_ms,
                    carnage_nochange_ms,
                    cargo_nochange_ms / carnage_nochange_ms.max(0.01),
                );
                if let (Some(cg), Some(cr)) = (cargo_body_ms, carnage_body_ms) {
                    println!(
                        "| 1-line fn-body edit               | {:>8.1} ms | {:>10.1} ms | {:>6.1}x |",
                        cg,
                        cr,
                        cg / cr.max(0.01),
                    );
                }
                if let (Some(cg), Some(cr)) = (cargo_err_ms, carnage_err_ms) {
                    let badge = if err_caught { "caught" } else { "MISSED" };
                    println!(
                        "| Type-error E0308 ({badge:<6})         | {:>8.1} ms | {:>10.1} ms | {:>6.1}x |",
                        cg,
                        cr,
                        cg / cr.max(0.01),
                    );
                }
                if let (Some(cg), Some(cr)) = (cargo_unused_sig_ms, carnage_unused_sig_ms) {
                    println!(
                        "| Unused pub sig (cutoff helps)     | {:>8.1} ms | {:>10.1} ms | {:>6.1}x |",
                        cg,
                        cr,
                        cg / cr.max(0.01),
                    );
                }
                if let (Some(cg), Some(cr)) = (cargo_used_sig_ms, carnage_used_sig_ms) {
                    println!(
                        "| Used pub sig (fails closed)       | {:>8.1} ms | {:>10.1} ms | {:>6.1}x |",
                        cg,
                        cr,
                        cg / cr.max(0.01),
                    );
                }
            }
            ExitCode::SUCCESS
        }
        "classify-diff" => {
            if !old_files.is_empty() || !new_files.is_empty() {
                if old_files.len() != new_files.len() {
                    eprintln!("--old and --new must be passed in matching pairs");
                    return ExitCode::from(2);
                }
                let mut is_body_only = true;
                for (old_p, new_p) in old_files.iter().zip(new_files.iter()) {
                    let (Ok(old_src), Ok(new_src)) =
                        (std::fs::read_to_string(old_p), std::fs::read_to_string(new_p))
                    else {
                        is_body_only = false;
                        break;
                    };
                    let (Some(old_hdr), Some(new_hdr)) = (
                        carnage::header::strip_concrete_bodies(&old_src),
                        carnage::header::strip_concrete_bodies(&new_src),
                    ) else {
                        is_body_only = false;
                        break;
                    };
                    if old_hdr != new_hdr {
                        is_body_only = false;
                        break;
                    }
                }
                let blast_radius = if is_body_only { "isolated" } else { "pub-interface" };
                if json_out {
                    println!(
                        "{{\"blast_radius\":\"{blast_radius}\",\"files\":{}}}",
                        old_files.len()
                    );
                } else {
                    println!("{blast_radius}");
                }
                return ExitCode::SUCCESS;
            }
            let out = Command::new("git")
                .args(["diff", "--name-only", &format!("{base_ref}..{head_ref}")])
                .current_dir(&ws_dir)
                .output();
            let Ok(out) = out else {
                println!("pub-interface");
                return ExitCode::SUCCESS;
            };
            if !out.status.success() {
                println!("pub-interface");
                return ExitCode::SUCCESS;
            }
            let files: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect();
            let mut is_body_only = !files.is_empty();
            for f in &files {
                // Docs-only `.md` files never affect `.rmeta`.
                if f.ends_with(".md") {
                    continue;
                }
                // Fail closed on any other non-.rs file (C, Python, Bazel, Cargo.toml, etc.).
                if !f.ends_with(".rs") {
                    is_body_only = false;
                    break;
                }
                // Separate test files (tests/*.rs, src/**/tests/**, **/tests.rs, *_test.rs)
                // are never part of a library's `.rmeta` interface.
                if f.starts_with("tests/")
                    || f.contains("/tests/")
                    || f.ends_with("/tests.rs")
                    || f.ends_with("_test.rs")
                    || f.ends_with("_tests.rs")
                {
                    continue;
                }
                let old_out = Command::new("git")
                    .args(["show", &format!("{base_ref}:{f}")])
                    .current_dir(&ws_dir)
                    .output();
                let new_out = Command::new("git")
                    .args(["show", &format!("{head_ref}:{f}")])
                    .current_dir(&ws_dir)
                    .output();
                let (Ok(old_out), Ok(new_out)) = (old_out, new_out) else {
                    is_body_only = false;
                    break;
                };
                if !old_out.status.success() || !new_out.status.success() {
                    is_body_only = false;
                    break;
                }
                let old_src = String::from_utf8_lossy(&old_out.stdout);
                let new_src = String::from_utf8_lossy(&new_out.stdout);
                let (Some(old_hdr), Some(new_hdr)) = (
                    carnage::header::strip_concrete_bodies(&old_src),
                    carnage::header::strip_concrete_bodies(&new_src),
                ) else {
                    is_body_only = false;
                    break;
                };
                if old_hdr != new_hdr {
                    is_body_only = false;
                    break;
                }
            }
            let blast_radius = if is_body_only { "isolated" } else { "pub-interface" };
            if json_out {
                println!("{{\"blast_radius\":\"{blast_radius}\",\"files\":{}}}", files.len());
            } else {
                println!("{blast_radius}");
            }
            ExitCode::SUCCESS
        }
        "status" => {
            if let Ok(DaemonResponse::Status(st)) =
                daemon::send_request(&ws_dir, &DaemonRequest::Status)
            {
                if json_out {
                    println!("{}", serde_json::to_string(&st).unwrap());
                } else {
                    let driver_state = if st.driver_issue.is_some() {
                        "abi-mismatch"
                    } else if st.driver_ready {
                        "ready"
                    } else {
                        "missing"
                    };
                    println!(
                        "carnage daemon pid={} up={:.1}s edits={} clif_cache={} (hits={} miss={}) hot_runner={} driver={} rss={:.2} MB",
                        st.pid,
                        st.uptime_secs,
                        st.edits_handled,
                        st.clif_cache_entries,
                        st.clif_cache_hits,
                        st.clif_cache_misses,
                        st.hot_runner_ready,
                        driver_state,
                        st.rss_mb
                    );
                    if let Some(issue) = st.driver_issue {
                        println!("{issue}");
                    } else {
                        let path = st.driver_path.as_deref().map(PathBuf::from);
                        println!(
                            "{}",
                            driver_client::format_driver_status_hint(path.as_deref())
                        );
                    }
                }
                return ExitCode::SUCCESS;
            }
            let path = driver_client::locate_driver_binary();
            let driver_hint = path
                .as_deref()
                .and_then(|bin| driver_client::driver_abi_check(bin, &ws_dir).err())
                .unwrap_or_else(|| driver_client::format_driver_status_hint(path.as_deref()));
            match workspace::WorkspaceState::load_cached(&ws_dir) {
                Some(st) => {
                    println!(
                        "carnage state: {} crates, {} tracked files (daemon stopped)",
                        st.crates.len(),
                        st.fingerprints.len()
                    );
                    println!("{driver_hint}");
                    ExitCode::SUCCESS
                }
                None => {
                    println!("carnage state: cold (run `carnage check` or `carnage daemon` first)");
                    println!("{driver_hint}");
                    ExitCode::SUCCESS
                }
            }
        }
        other => {
            eprintln!("unknown command: {other}");
            print_usage();
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_check_report(mode: &str) -> check::CheckReport {
        check::CheckReport {
            mode: mode.into(),
            elapsed_ms: 42.0,
            gate_ms: 1.5,
            rustc_ms: 40.5,
            edited_crates: Vec::new(),
            skipped_rdeps: Vec::new(),
            changed_fns: Vec::new(),
            fallback_reason: None,
            ok: true,
            stderr: String::new(),
        }
    }

    fn sample_test_report(mode: &str) -> daemon::TestReport {
        daemon::TestReport {
            mode: mode.into(),
            elapsed_ms: 12.34,
            gate_ms: 1.0,
            rustc_ms: 5.0,
            cranelift_ms: 0.5,
            patch_ms: 0.01,
            run_ms: 10.0,
            cache_hits: 1,
            cache_misses: 0,
            edited_crates: vec!["demo".into()],
            changed_fns: vec!["demo::f".into()],
            tests_run: vec!["demo::tests::t1".into()],
            tests_passed: vec!["demo::tests::t1".into()],
            tests_failed: Vec::new(),
            tests_skipped: vec!["demo::tests::t2".into()],
            fallback_reason: None,
            ok: true,
            exit_code: 0,
            stderr: String::new(),
        }
    }

    #[test]
    fn format_check_output_no_change_plain_and_colored() {
        let rep = sample_check_report("daemon-no-change");
        assert_eq!(
            format_check_output(&rep, false, false),
            "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.04s\n"
        );
        assert_eq!(
            format_check_output(&rep, true, false),
            "\x1b[1;32m    Finished\x1b[0m `dev` profile [unoptimized + debuginfo] target(s) in 0.04s\n"
        );
        let verbose_out = format_check_output(&rep, false, true);
        assert!(verbose_out.contains("Finished `dev` profile"));
        assert!(verbose_out.contains("carnage check [daemon-no-change] 42.00 ms"));
    }

    #[test]
    fn format_check_output_body_only_with_warnings() {
        let mut rep = sample_check_report("daemon-body-only");
        rep.edited_crates = vec!["spacetime".into()];
        rep.stderr = "warning: unused variable: `x`\n".into();

        assert_eq!(
            format_check_output(&rep, false, false),
            "    Checking spacetime\n\
             warning: unused variable: `x`\n\
             \x20   Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.04s\n"
        );
        assert_eq!(
            format_check_output(&rep, true, false),
            "\x1b[1;32m    Checking\x1b[0m spacetime\n\
             warning: unused variable: `x`\n\
             \x1b[1;32m    Finished\x1b[0m `dev` profile [unoptimized + debuginfo] target(s) in 0.04s\n"
        );
    }

    #[test]
    fn format_check_output_error_appends_summary_only_when_missing() {
        let mut rep = sample_check_report("daemon-body-only-error");
        rep.edited_crates = vec!["spacetime".into()];
        rep.ok = false;
        rep.stderr = "error[E0308]: mismatched types\n".into();

        assert_eq!(
            format_check_output(&rep, false, false),
            "    Checking spacetime\n\
             error[E0308]: mismatched types\n\
             error: could not compile `spacetime`\n"
        );
        assert_eq!(
            format_check_output(&rep, true, false),
            "\x1b[1;32m    Checking\x1b[0m spacetime\n\
             error[E0308]: mismatched types\n\
             \x1b[1;31merror\x1b[0m: could not compile `spacetime`\n"
        );

        rep.stderr = "error[E0308]: mismatched types\nerror: aborting due to 1 previous error\n".into();
        assert_eq!(
            format_check_output(&rep, false, false),
            "    Checking spacetime\n\
             error[E0308]: mismatched types\n\
             error: aborting due to 1 previous error\n"
        );
    }

    #[test]
    fn format_check_output_fallback_full_passes_through_cargo_stderr() {
        let mut rep = sample_check_report("fallback-full");
        rep.stderr =
            "    Checking demo v0.1.0\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.15s\n"
                .into();

        assert_eq!(format_check_output(&rep, false, false), rep.stderr);
        let verbose_out = format_check_output(&rep, false, true);
        assert!(verbose_out.starts_with(&rep.stderr));
        assert!(verbose_out.contains("carnage check [fallback-full]"));
    }

    #[test]
    fn format_fast_path_test_output_gates_footer_behind_verbose() {
        let hot_patch = sample_test_report("daemon-hot-patch");
        let default_out = format_fast_path_test_output(&hot_patch, false, false);
        assert_eq!(
            default_out,
            "test demo::tests::t1 ... ok\n\
             \n\
             test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.01s\n"
        );
        assert!(!default_out.contains("carnage test ["));

        let verbose_out = format_fast_path_test_output(&hot_patch, false, true);
        assert!(verbose_out.starts_with(&default_out));
        assert!(verbose_out.contains("carnage test [daemon-hot-patch] 12.34 ms"));

        let cargo_mode = sample_test_report("fallback-full-test");
        assert_eq!(format_fast_path_test_output(&cargo_mode, false, false), "");
        assert!(
            format_fast_path_test_output(&cargo_mode, false, true)
                .contains("carnage test [fallback-full-test]")
        );
    }

    #[test]
    fn format_check_verbose_appends_missing_driver_hint_only_when_missing() {
        let rep = sample_check_report("daemon-body-only");
        // Default non-verbose output stays Cargo-parity even when driver is missing.
        let quiet = format_check_output_with_driver(&rep, false, false, true);
        assert!(!quiet.contains("driver=missing"));

        // Verbose output appends missing-driver hint when driver was not used.
        let verbose_missing = format_check_output_with_driver(&rep, false, true, true);
        assert!(verbose_missing.contains("driver=missing (run 'carnage install-driver')"));

        // Verbose output omits missing-driver hint when driver is installed.
        let verbose_present = format_check_output_with_driver(&rep, false, true, false);
        assert!(!verbose_present.contains("driver=missing"));

        // Driver mode never prints driver=missing.
        let drv_rep = sample_check_report("daemon-driver-targeted");
        let verbose_drv = format_check_output_with_driver(&drv_rep, false, true, true);
        assert!(!verbose_drv.contains("driver=missing"));
    }

    #[test]
    fn parse_cli_args_supports_install_driver() {
        let default_ws = PathBuf::from("/tmp/ws");

        let args = vec!["carnage".into(), "install-driver".into()];
        match parse_cli_args(&args, default_ws.clone(), false).unwrap() {
            ParsedCli::Command(opts) => {
                assert_eq!(opts.cmd, "install-driver");
                assert!(!opts.json_out);
            }
            other => panic!("unexpected parse result: {other:?}"),
        }

        // Also supports `cargo carnage install-driver --json`.
        let cargo_args = vec![
            "cargo-carnage".into(),
            "carnage".into(),
            "install-driver".into(),
            "--json".into(),
        ];
        match parse_cli_args(&cargo_args, default_ws, false).unwrap() {
            ParsedCli::Command(opts) => {
                assert_eq!(opts.cmd, "install-driver");
                assert!(opts.json_out);
            }
            other => panic!("unexpected parse result: {other:?}"),
        }
    }
}
