<p align="center">
  <a href="assets/logo-dark.svg#gh-dark-mode-only"><img src="assets/logo-dark.svg#gh-dark-mode-only" alt="carnage" width="760" /></a>
  <a href="assets/logo-light.svg#gh-light-mode-only"><img src="assets/logo-light.svg#gh-light-mode-only" alt="carnage" width="760" /></a>
</p>

<h1 align="center">carnage</h1>

<p align="center">
  <strong>Rust velocity for AI agents (and humans): 8x–53x faster warm checks, 4x–27x faster warm tests, and hardware-floor release performance.</strong><br>
  Plain Rust, enforced idioms, and targeted build-tool fixes. No language switch required.
</p>

```text
carnage ("Never recompile the world for a change the world cannot see")
├── Local Dev (Cargo)
│   ├── carnage check        — 12–60 ms warm checks (resident RAM driver, zero .rmeta writes)
│   ├── carnage test         — 69 ms Cranelift JIT hot-patch (zero relink) + scoped -p / per-#[test] runs
│   └── carnage daemon       — warm background worker (auto-starts, logs to .carnage/daemon.log)
├── CI & Merge Queue (Bazel / RBE)
│   ├── carnage_header       — Bzlmod header compiler (strips bodies, #[cfg(test)], private fns -> bit-identical .rmeta)
│   ├── carnage-svh-driver   — zero-dep SVH override (linkable early cutoff, 0 E0460, no stub inlining)
│   └── Per-edge pub pruning — CARNAGE_FILTER_FOR + pinned SVH (prunes unused pub items per consumer)
├── Guardrails & Ratchet
│   ├── carnage init         — scaffolds .cargo/config.toml (lld/mold, Cranelift, sccache), clippy.toml (sans-IO), CARNAGE.md
│   ├── carnage analyze      — ranks monoliths, .rmeta leaks, pub-fanout (pub_items × rdeps), and build-config gaps
│   └── carnage ratchet      — locks & tightens .carnage/ratchet.json in CI so velocity never regresses
└── Safety Contract
    └── Fail-closed          — runs real rustc typeck + borrowck, never mutates target/, falls back to cargo/bazel (0 false greens)
```

See [why Rust doesn't do this by default & how `carnage` stays sound](docs/why-not-by-default.md).

## Production Impact (In-Worktree + `git-mq` RBE)

- **In-Worktree (`bazel.rs`, 17 crates, 281 files, 30-core Mac Studio, `cargo` -> `carnage`):**
  - `check`: **2.8 s -> 60 ms** (**46x faster**)
  - `test -p label`: **35.6 s -> 2.0 s** (**18x faster**, 4 tests vs 941 rdep tests)
- **`git-mq` & Bazel RBE (`starlift`, 2.33M LOC, 80-core RBE cluster):**
  - **38% of PRs** touch no `pub` signatures.
  - Per body-only batch: **521 -> 6 remote compiles** (**98.8% less compute**), **120.3 s -> 28.7 s** wall (**4.2x faster**), 922 Linux + 377 Windows tests pass, **0 `E0460`**.
  - Across all PRs: **~37% less RBE compute** and **1.4x–4.2x potential merge-queue throughput** depending on PR mix (0 false greens).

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

`carnage ratchet --init` automates this: it ranks monolithic crates and `.rmeta` leaks by impact, scaffolds `.cargo/config.toml` (`sccache`, `lld`/`mold`, `-C prefer-dynamic`, Cranelift) and `clippy.toml` (sans-IO), and locks `.carnage/ratchet.json` in CI so velocity never regresses.

## Try It

Point your coding agent at this repo (it includes [AGENTS.md](AGENTS.md)) and it will figure it out for you, or run it directly:

**Cargo:**
```bash
cargo install --git https://github.com/stefanpenner/carnage carnage

carnage check   -w /path/to/workspace          # fast function-body check
carnage test    -w /path/to/workspace          # hot-patched, scoped tests (auto-starts daemon)
carnage ratchet -w /path/to/workspace --init   # lock & progressively tighten velocity + sans-IO
```

**Bazel (Bzlmod):**
```starlark
bazel_dep(name = "carnage", version = "0.1.0")
git_override(module_name = "carnage", remote = "https://github.com/stefanpenner/carnage.git", commit = "d7efaf5")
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
