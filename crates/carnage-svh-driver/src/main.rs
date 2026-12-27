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
