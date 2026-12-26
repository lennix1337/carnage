#![feature(rustc_private)]

extern crate rustc_driver;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_span;

use std::collections::BTreeMap;
use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
struct DriverRequest {
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    target_fns: Vec<String>,
}

#[derive(Debug, Serialize)]
struct DriverResponse {
    ok: bool,
    elapsed_ms: f64,
    typeck_borrowck_ms: f64,
    checked_defs: usize,
    targeted: bool,
    error: Option<String>,
}

struct BodyOnlyCallbacks {
    target_fns: Vec<String>,
    checked_defs: Arc<AtomicUsize>,
    targeted: Arc<AtomicBool>,
    had_errors: Arc<AtomicBool>,
    typeck_us: Arc<AtomicUsize>,
}

impl Callbacks for BodyOnlyCallbacks {
    fn after_expansion<'tcx>(
        &mut self,
        _compiler: &interface::Compiler,
        tcx: TyCtxt<'tcx>,
    ) -> Compilation {
        if self.target_fns.is_empty() {
            return Compilation::Continue;
        }

        let mut matched = Vec::new();
        for def_id in tcx.hir_body_owners() {
            let def_path = tcx.def_path_str(def_id.to_def_id());
            let is_match = self.target_fns.iter().any(|t| {
                def_path == *t
                    || def_path.ends_with(&format!("::{t}"))
                    || t.rsplit("::").next().is_some_and(|bare| {
                        def_path == bare || def_path.ends_with(&format!("::{bare}"))
                    }) && t.split("::").count() == 1
            });
            if is_match {
                matched.push(def_id);
            }
        }

        if matched.is_empty() {
            // Fail closed: run full analysis if we couldn't locate the target function(s).
            return Compilation::Continue;
        }

        let t0 = Instant::now();
        for local_def_id in &matched {
            let _ = tcx.typeck(*local_def_id);
            let _ = tcx.mir_borrowck(*local_def_id);
        }
        let elapsed_us = t0.elapsed().as_micros() as usize;
        self.typeck_us.store(elapsed_us, Ordering::Relaxed);
        self.checked_defs.store(matched.len(), Ordering::Relaxed);
        self.targeted.store(true, Ordering::Relaxed);

        if tcx.dcx().has_errors().is_some() {
            self.had_errors.store(true, Ordering::Relaxed);
        }

        // Stop immediately: skip coherence, all other items' typeck/borrowck,
        // lints, generate_crate_metadata, and incremental cache persistence!
        Compilation::Stop
    }

    fn after_analysis<'tcx>(
        &mut self,
        _compiler: &interface::Compiler,
        tcx: TyCtxt<'tcx>,
    ) -> Compilation {
        if tcx.dcx().has_errors().is_some() {
            self.had_errors.store(true, Ordering::Relaxed);
        }
        // Even in fallback full-analysis mode, skip generate_crate_metadata & codegen!
        Compilation::Stop
    }
}

fn run_one(req: DriverRequest) -> DriverResponse {
    let total_t0 = Instant::now();
    let checked_defs = Arc::new(AtomicUsize::new(0));
    let targeted = Arc::new(AtomicBool::new(false));
    let had_errors = Arc::new(AtomicBool::new(false));
    let typeck_us = Arc::new(AtomicUsize::new(0));

    let checked_defs_c = Arc::clone(&checked_defs);
    let targeted_c = Arc::clone(&targeted);
    let had_errors_c = Arc::clone(&had_errors);
    let typeck_us_c = Arc::clone(&typeck_us);

    // Apply cwd and env for this crate invocation
    if let Err(e) = env::set_current_dir(&req.cwd) {
        return DriverResponse {
            ok: false,
            elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            typeck_borrowck_ms: 0.0,
            checked_defs: 0,
            targeted: false,
            error: Some(format!("set_current_dir: {e}")),
        };
    }
    for (k, v) in &req.env {
        unsafe {
            env::set_var(k, v);
        }
    }

    let args = req.args;
    let target_fns = req.target_fns;

    // Run rustc_driver on a fresh 16 MB stack thread so TLS session globals are clean
    // while librustc_driver.dylib stays permanently loaded in this resident process.
    let handle = std::thread::Builder::new()
        .name("brs-rustc".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let mut callbacks = BodyOnlyCallbacks {
                target_fns,
                checked_defs: checked_defs_c,
                targeted: targeted_c,
                had_errors: had_errors_c,
                typeck_us: typeck_us_c,
            };
            rustc_driver::catch_fatal_errors(|| {
                rustc_driver::compiler_entrypoint(&args, &mut callbacks);
            })
            .is_ok()
        });

    let join_res = match handle {
        Ok(h) => h.join(),
        Err(e) => {
            return DriverResponse {
                ok: false,
                elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
                typeck_borrowck_ms: 0.0,
                checked_defs: 0,
                targeted: false,
                error: Some(format!("spawn thread: {e}")),
            };
        }
    };

    let (ok, error) = match join_res {
        Ok(true) => (!had_errors.load(Ordering::Relaxed), None),
        Ok(false) => (false, Some("rustc fatal error".into())),
        Err(_) => (false, Some("rustc panicked".into())),
    };

    DriverResponse {
        ok,
        elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
        typeck_borrowck_ms: (typeck_us.load(Ordering::Relaxed) as f64) / 1000.0,
        checked_defs: checked_defs.load(Ordering::Relaxed),
        targeted: targeted.load(Ordering::Relaxed),
        error,
    }
}

fn main() {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "QUIT" {
            break;
        }
        let resp = match serde_json::from_str::<DriverRequest>(trimmed) {
            Ok(req) => run_one(req),
            Err(e) => DriverResponse {
                ok: false,
                elapsed_ms: 0.0,
                typeck_borrowck_ms: 0.0,
                checked_defs: 0,
                targeted: false,
                error: Some(format!("invalid json request: {e}")),
            },
        };
        let encoded = serde_json::to_string(&resp).unwrap();
        let _ = writeln!(stdout, "{encoded}");
        let _ = stdout.flush();
    }
}
