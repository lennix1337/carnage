//! Zero-dependency `rustc_private` SVH override driver for linkable Bazel Turbine early cutoff.
//!
//! Compiles hermetically against `rustc-dev` (including stable `rustc 1.99.1` with
//! `RUSTC_BOOTSTRAP=1`) with ZERO external crate dependencies.
//!
//! When `CARNAGE_SVH_HEX` (16 lowercase hex chars) is set in the environment:
//! - Sets `config.opts.unstable_opts.metadata_crate_hash = false`
//! - Overrides `providers.queries.crate_hash` to return the interface-derived `Svh`
//!
//! Both Action A (`RustcMetadata` on stripped sources) and Action B (`Rustc` on unstripped
//! sources) therefore emit the exact same SVH, allowing downstream crates compiled against
//! stripped `.rmeta` to link cleanly against unstripped `.rlib` with zero `E0460`.

#![feature(rustc_private)]

extern crate rustc_data_structures;
extern crate rustc_driver;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_session;

use std::env;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rustc_data_structures::fingerprint::Fingerprint;
use rustc_data_structures::svh::Svh;
use rustc_driver::Callbacks;
use rustc_interface::interface;
use rustc_middle::query::LocalCrate;
use rustc_middle::ty::TyCtxt;

static OVERRIDE_SVH: AtomicU64 = AtomicU64::new(0);

fn custom_crate_hash(_tcx: TyCtxt<'_>, _cnum: LocalCrate) -> Svh {
    let v = OVERRIDE_SVH.load(Ordering::Relaxed);
    Svh::new(Fingerprint::new(v, v))
}

fn has_cranelift_backend(sysroot: &Path) -> bool {
    let rustlib = sysroot.join("lib").join("rustlib");
    let Ok(entries) = fs::read_dir(rustlib) else {
        return false;
    };
    for entry in entries.flatten() {
        let backends = entry.path().join("codegen-backends");
        if let Ok(files) = fs::read_dir(backends) {
            for f in files.flatten() {
                if f.file_name()
                    .to_string_lossy()
                    .contains("rustc_codegen_cranelift")
                {
                    return true;
                }
            }
        }
    }
    false
}

fn source_uses_asm_or_arch(input: &rustc_session::config::Input) -> bool {
    let rustc_session::config::Input::File(path) = input else {
        return false;
    };
    let Ok(src) = fs::read_to_string(path) else {
        return false;
    };
    src.contains("asm!")
        || src.contains("global_asm!")
        || src.contains("core::arch::")
        || src.contains("std::arch::")
}

fn find_sysroot_from_args() -> Option<std::path::PathBuf> {
    let args: Vec<String> = env::args().collect();
    for i in 0..args.len() {
        if args[i] == "--sysroot" {
            return args.get(i + 1).map(std::path::PathBuf::from);
        }
        if let Some(p) = args[i].strip_prefix("--sysroot=") {
            return Some(std::path::PathBuf::from(p));
        }
    }
    None
}

struct SvhCallbacks;

impl Callbacks for SvhCallbacks {
    fn config(&mut self, config: &mut interface::Config) {
        if let Ok(hex) = env::var("CARNAGE_SVH_HEX") {
            if let Ok(v) = u64::from_str_radix(hex.trim(), 16) {
                if v != 0 {
                    OVERRIDE_SVH.store(v, Ordering::Relaxed);
                    // Prevent inferred cross-crate inlining of small non-#[inline] functions
                    // so `{ loop {} }` header stubs can never be inlined into downstream crates.
                    config.opts.unstable_opts.cross_crate_inline_threshold =
                        rustc_session::config::InliningThreshold::Never;
                    config.override_queries = Some(|_sess, providers| {
                        providers.queries.crate_hash = custom_crate_hash;
                    });
                }
            }
        }

        // Auto-enable Cranelift on opt-level=0 (fastbuild/dev) when available in sysroot,
        // routing asm!/SIMD crates straight to LLVM in <1ms without a wasted retry.
        if env::var("CARNAGE_NO_CRANELIFT").ok().as_deref() != Some("1")
            && config.opts.optimize == rustc_session::config::OptLevel::No
            && config.opts.unstable_opts.codegen_backend.is_none()
            && !source_uses_asm_or_arch(&config.input)
        {
            if let Some(sysroot) = find_sysroot_from_args() {
                if has_cranelift_backend(&sysroot) {
                    config.opts.unstable_opts.codegen_backend = Some("cranelift".to_string());
                }
            }
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    #[cfg(carnage_rustc_1_103)]
    {
        rustc_driver::compiler_entrypoint(&args, &mut SvhCallbacks);
    }
    #[cfg(not(carnage_rustc_1_103))]
    {
        rustc_driver::run_compiler(&args, &mut SvhCallbacks);
    }
}
