#![feature(rustc_private)]

extern crate rustc_driver;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_span;

mod stub;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface;
use rustc_middle::ty::TyCtxt;
use rustc_span::source_map::FileLoader;
use serde::{Deserialize, Serialize};

use stub::StubCache;

#[derive(Debug, Deserialize)]
struct DriverRequest {
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    target_fns: Vec<String>,
    /// Files currently edited (must be read verbatim from disk, never stubbed).
    #[serde(default)]
    edited_files: Vec<PathBuf>,
    /// Enable RAM-cached sibling body stubbing (default true when edited_files is non-empty).
    #[serde(default = "default_true")]
    stub_siblings: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
struct DriverResponse {
    ok: bool,
    elapsed_ms: f64,
    typeck_borrowck_ms: f64,
    checked_defs: usize,
    targeted: bool,
    stubbed: bool,
    error: Option<String>,
}

struct StubbingFileLoader {
    edited_files: BTreeSet<PathBuf>,
    cache: StubCache,
}

impl FileLoader for StubbingFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if self.edited_files.contains(&canon)
            || path.extension().and_then(|s| s.to_str()) != Some("rs")
        {
            return fs::read_to_string(path);
        }
        self.cache.get_or_stub(&canon)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let bytes = fs::read(path)?;
        Ok(Arc::from(bytes))
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        env::current_dir()
    }
}

struct BodyOnlyCallbacks {
    target_fns: Vec<String>,
    edited_files: BTreeSet<PathBuf>,
    stub_cache: Option<StubCache>,
    checked_defs: Arc<AtomicUsize>,
    targeted: Arc<AtomicBool>,
    had_errors: Arc<AtomicBool>,
    typeck_us: Arc<AtomicUsize>,
}

impl Callbacks for BodyOnlyCallbacks {
    fn config(&mut self, config: &mut interface::Config) {
        if let Some(cache) = self.stub_cache.take() {
            config.file_loader = Some(Box::new(StubbingFileLoader {
                edited_files: self.edited_files.clone(),
                cache,
            }));
        }
    }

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
                    || def_path.starts_with(&format!("{t}::"))
                    || def_path.contains(&format!("::{t}::"))
                    || t.rsplit("::").next().is_some_and(|bare| {
                        def_path == bare
                            || def_path.ends_with(&format!("::{bare}"))
                            || def_path.contains(&format!("::{bare}::"))
                    }) && t.split("::").count() == 1
            });
            if is_match {
                matched.push(def_id);
            }
        }

        if matched.is_empty() {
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
        Compilation::Stop
    }
}

fn run_one(req: DriverRequest, cache: &StubCache) -> DriverResponse {
    let total_t0 = Instant::now();
    let checked_defs = Arc::new(AtomicUsize::new(0));
    let targeted = Arc::new(AtomicBool::new(false));
    let had_errors = Arc::new(AtomicBool::new(false));
    let typeck_us = Arc::new(AtomicUsize::new(0));

    if let Err(e) = env::set_current_dir(&req.cwd) {
        return DriverResponse {
            ok: false,
            elapsed_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            typeck_borrowck_ms: 0.0,
            checked_defs: 0,
            targeted: false,
            stubbed: false,
            error: Some(format!("set_current_dir: {e}")),
        };
    }
    let mut saved_env: Vec<(String, Option<String>)> = Vec::with_capacity(req.env.len());
    for (k, v) in &req.env {
        saved_env.push((k.clone(), env::var(k).ok()));
        unsafe {
            env::set_var(k, v);
        }
    }
    struct EnvRestore(Vec<(String, Option<String>)>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            for (k, prev) in &self.0 {
                unsafe {
                    match prev {
                        Some(v) => env::set_var(k, v),
                        None => env::remove_var(k),
                    }
                }
            }
        }
    }
    let _env_guard = EnvRestore(saved_env);

    let edited_files: BTreeSet<PathBuf> = req
        .edited_files
        .iter()
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let use_stubbing = req.stub_siblings && !edited_files.is_empty();

    let checked_defs_c = Arc::clone(&checked_defs);
    let targeted_c = Arc::clone(&targeted);
    let had_errors_c = Arc::clone(&had_errors);
    let typeck_us_c = Arc::clone(&typeck_us);
    let args = req.args;
    let target_fns = req.target_fns;
    let stub_cache = if use_stubbing {
        Some(cache.clone())
    } else {
        None
    };

    let handle = std::thread::Builder::new()
        .name("carnage-rustc".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let mut callbacks = BodyOnlyCallbacks {
                target_fns,
                edited_files,
                stub_cache,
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
                stubbed: use_stubbing,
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
        stubbed: use_stubbing,
        error,
    }
}

fn main() {
    let stub_cache = StubCache::default();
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
            Ok(req) => run_one(req, &stub_cache),
            Err(e) => DriverResponse {
                ok: false,
                elapsed_ms: 0.0,
                typeck_borrowck_ms: 0.0,
                checked_defs: 0,
                targeted: false,
                stubbed: false,
                error: Some(format!("invalid json request: {e}")),
            },
        };
        let encoded = serde_json::to_string(&resp).unwrap();
        let _ = writeln!(stdout, "{encoded}");
        let _ = stdout.flush();
    }
}
