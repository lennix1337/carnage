<p align="center">
  <a href="assets/logo-dark.svg#gh-dark-mode-only"><img src="assets/logo-dark.svg#gh-dark-mode-only" alt="carnage" width="760" /></a>
  <a href="assets/logo-light.svg#gh-light-mode-only"><img src="assets/logo-light.svg#gh-light-mode-only" alt="carnage" width="760" /></a>
</p>

<h1 align="center">carnage</h1>

<p align="center">
  <strong>Rust velocity for AI agents (and humans)</strong><br> 8x–53x faster warm checks, 4x–27x faster warm tests, and hardware-floor release performance.<br>
  Plain Rust, enforced idioms, and targeted build-tool fixes. No language switch required.
</p>

**Never recompile the world for a change the world cannot see:**
- **Edit a function body or test:** Only that crate checks or rebuilds. Downstream crates stay cached.
- **Edit a `pub` signature nobody imports:** Only that crate checks or rebuilds. Downstream crates stay cached.
- **Edit a `pub` signature callers use:** Only downstream crates that import that symbol rebuild. Unrelated dependents stay cached, and broken code never slips through.

**How it works (1-minute reads):** 
- [Primer: How Rust Compiles, Links, and Relocates](docs/techniques/how-rust-compiles-and-links.md)
1. [AST Isolation Gate](docs/techniques/ast-isolation-gate.md)
2. [JIT Hot-Patching](docs/techniques/jit-hot-patching.md)
3. [`.rmeta` Early Cutoff](docs/techniques/rmeta-early-cutoff.md)
4. [`pub` Pruning](docs/techniques/pub-symbol-pruning.md)
5. [Velocity Ratchet](docs/techniques/velocity-ratchet.md)

See [why Rust doesn't do this by default & how `carnage` stays sound](docs/why-not-by-default.md).

## Real OSS Workspaces

Warm 1-line function-body `check` (p50, Apple M5 Ultra, zero project changes — [bottleneck analysis & `rust-lang` prior art](docs/oss-workspaces.md)):

| Project | Rust (`cargo check`) | `carnage` (Rust) | Improvement |
|---|---:|---:|---:|
| **[ripgrep](benchmarks/ripgrep/)** | 305.88 ms | **12.27 ms** | **24.9x** *(96%)* |
| **[clap](benchmarks/clap/)** | 420.29 ms | **44.96 ms** | **9.4x** *(89%)* |
| **[ratatui](benchmarks/ratatui/)** | 1,195.90 ms | **177.82 ms** | **6.7x** *(85%)* |
| **[tokio](benchmarks/tokio/)** | 605.73 ms | **188.13 ms** | **3.2x** *(69%)* |

**How these workspaces could go even faster (optional):**
- **`tokio` (188.13 ms -> 35.05 ms measured, 5.4x faster / 17.3x vs `cargo`):** Splitting `tokio::util::rand` out of `tokio`'s 503-file monolith into a standalone `tokio-rand` crate dropped warm `carnage-driver` checks from **188.13 ms** to **35.05 ms** (p50, `daemon-body-only`).
- **`clap` & `ratatui`:** Run with nightly `carnage-driver` (resident RAM, zero `.rmeta` writes, sibling-body stubbing) instead of the stable one-shot `rustc` daemon.
- **Any workspace (stay on the fast path):** Extract hot logic out of generic, `#[inline]`, `const`, `async`, or `impl Trait` functions into concrete `*_inner` helpers, and enable `lld`/`mold` + dev dynamic linking (`-C prefer-dynamic`) for sub-second relinks.

`carnage ratchet --init` automates this: it ranks monolithic crates and `.rmeta` leaks by impact, scaffolds `.cargo/config.toml` (`sccache`, `lld`/`mold`, `-C prefer-dynamic`, Cranelift) and `clippy.toml` (sans-IO), and locks `.carnage/ratchet.txt` (a sorted, 1-entry-per-line Git-merge-friendly allowlist) in CI so velocity never regresses.

## Try It

Point your coding agent at this repo (it includes [AGENTS.md](AGENTS.md)) and it will figure it out for you, or run it directly:

**Cargo:**
```bash
cargo install --git https://github.com/stefanpenner/carnage carnage
carnage install-driver                         # 1-command nightly driver (15-30 ms RAM checks + call graph)
carnage status  -w /path/to/workspace          # confirm driver=ready + inspect cache hits

carnage check   -w /path/to/workspace          # fast function-body check
carnage test    -w /path/to/workspace          # hot-patched, scoped tests (auto-starts daemon)
carnage compare -w /path/to/workspace          # side-by-side cargo vs carnage benchmark
carnage ratchet -w /path/to/workspace --init   # lock & progressively tighten velocity + sans-IO
```

The daemon uses one-shot `rustc` when the driver and workspace compiler versions differ.
Run `carnage status` or `carnage check -v` to see both versions.
With Rust 1.100.1 and a mismatched nightly driver, the local daemon benchmark measured 221.60 ms per check and 46.82 ms per test run (medians).
See the [fallback measurements](docs/benchmarks.md#driver-abi-fallback) for the Cargo comparison.

The ratchet tracks `todo!` and `unimplemented!` under `todo`.
It reports `format!` in loop bodies under `perf` as `alloc_in_loop`.
A crate receives a `pub_fanout` key when its public item count times its reverse dependency count reaches 100.

> **Optional (`--release`):** If you split crates or remove `#[inline]` for faster dev builds, add `lto = "thin"` under `[profile.release]` (or `[profile.dist]`) so LLVM still inlines across crate boundaries in release builds. `carnage` does not enforce this because it adds ~10–45 s to release links.

**Bazel (Bzlmod):**
```starlark
bazel_dep(name = "carnage", version = "0.1.0")
git_override(module_name = "carnage", remote = "https://github.com/stefanpenner/carnage.git", commit = "5c65c71")
# Build/test `@carnage//crates/carnage:carnage_header` natively on any exec platform (macOS arm64, Linux x86_64 RBE)
```

## Findings

See the [full gap, hole, and production comparison report](docs/benchmarks.md#5-full-gap-hole--production-comparison-report) for every place Blood still wins and where `carnage` fails closed.

| Scenario | Rust 1.101.0 | Blood 0.0.24 | `carnage` |
|---|---:|---:|---:|
| **[Warm `check` on a function-body edit](scenarios/warm-check-fn-body/)** | 127.8 ms | 28.5 ms | **15.4 ms** |
| **[Warm `test` on a function-body edit](scenarios/warm-test-fn-body/)** | 1,321.1 ms | 202.1 ms | **48.0 ms** |
| **Test-only edit (`#[test]` body, `executed=1 cached=N`)** | 1,538.9 ms *(11 run)* | `executed=1 cached=N` | **353.7 ms** *(1 run, 10 cached)* |
| **Linkable SVH early cutoff (`CARNAGE_TURBINE_SVH=1`)** | Recompiles rdeps (`E0460`) | Definition-level | **41.4 ms `rlib`** *(rdeps cached, 0 `E0460`)* |
| **[Warm `check` on a signature, struct, or trait edit](scenarios/signature-and-trait-edits/)** | 222.7 ms | **21.9 ms** | 242.6 ms |
| **[Why generics, `const`, `async`, and `impl Trait` leak across crates](scenarios/generics-const-async-rpit/)** | 77.6–116.5 ms | **15.7 ms** | 77.6–116.5 ms |
| **[Proc-macro overhead vs in-compiler `@derive`](scenarios/macros-and-derive/)** | 121–127 ms | 24–42 ms | **11–13 ms** |
| **[Cold builds from a clean target directory](scenarios/cold-builds/)** | 813 ms | 815–839 ms | 813 ms |
| **[Release runtime (`--release`): SIMD, SoA, and zero-cost parity](scenarios/release-runtime/)** | **0.534 ms** *(91.4 GiB/s)* | 0.592 ms *(82.5 GiB/s)* | **0.534 ms** *(91.4 GiB/s)* |
| **[Deterministic testing, property shrinking, and model checking](scenarios/deterministic-testing/)** | **0.35–0.50 us** | 44.2–286.3 ms *(test VM)* | **0.35–0.50 us** |

## Why I Built This

My career constantly finds me working on build systems. I have picked up a few tricks over the years, and AI lets me apply them at record speed. This work started with Cranelift-based Rust JIT loops for iteration speed, alongside TLA+, Lean, nemesis testing, and property testing for correctness. Seeing [Blood](https://blood-lang.org/) isolate work per definition and guide code toward fast patterns by default pushed me to share these findings and think further outside the box. Rust has significant untapped headroom in both compile-time velocity and default runtime patterns—hopefully Blood and AI-driven workflows push the ecosystem to close that gap.

## When `carnage` Is Slower Than `cargo`

1. **Fail-closed edits (signature, generic, `#[inline]`, macro):** `carnage` falls back to `cargo`, adding ~1–20 ms of AST gate overhead.
2. **First cold run / daemon warm-up:** Starting `carnage daemon` runs one normal `cargo check` plus a background `hot_runner` build before hot-patching activates.
3. **Single crate with many `[[bin]]` targets:** `carnage check` checks all captured targets in that package rather than `--lib` alone.
4. **Tiny 1-crate repos (`< 50 ms` `cargo check`):** Little downstream work exists to skip, so `carnage` ties `cargo`.
