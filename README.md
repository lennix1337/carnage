<p align="center">
  <a href="assets/logo-dark.svg#gh-dark-mode-only"><img src="assets/logo-dark.svg#gh-dark-mode-only" alt="carnage" width="760" /></a>
  <a href="assets/logo-light.svg#gh-light-mode-only"><img src="assets/logo-light.svg#gh-light-mode-only" alt="carnage" width="760" /></a>
</p>

<h1 align="center">carnage</h1>

<p align="center">
  <strong>Rust iteration velocity for AI agents (and humans): 8x–53x faster warm checks, 4x–27x faster warm tests.</strong><br>
  Plain Rust, enforced idioms, and targeted build-tool fixes. No language switch required.<br>
  Some ideas overlapped with <a href="https://blood-lang.org/">Blood</a>, Blood gave me a few more, and some are different. Figured I would share.
</p>

**`carnage`** is an experiment in getting the benefits of Blood in plain Rust today, using enforced idioms and targeted adjustments to the build tools.

Blood feels instant because it isolates work per definition and encourages fast patterns by default, while Rust still pays crate-wide costs for small edits. This repo measures that gap, explores how to bring those speedups back into Rust without giving up Rust's safety or ecosystem, and ships a working prototype (`carnage`).

I have been exploring Cranelift-based Rust JIT workarounds for iteration velocity, TLA+/lean/nemesis testing/property testing etc for catching issues. Blood sounded interesting, and I realized there was some overlap. Figured I would share my findings, and here we are.

**TL;DR:** Rust has a lot of headroom. Hopefully Blood and the productivity of AI will inspire the community to close that gap.

## Findings

| Scenario | Rust 1.101.0 | Blood 0.0.24 | `carnage` |
|---|---:|---:|---:|
| **[Warm `check` on a function-body edit](scenarios/warm-check-fn-body/)** | 127.8 ms | 28.5 ms | **15.4 ms** |
| **[Warm `test` on a function-body edit](scenarios/warm-test-fn-body/)** | 1,321.1 ms | 202.1 ms | **48.0 ms** |
| **[Warm `check` on a signature, struct, or trait edit](scenarios/signature-and-trait-edits/)** | 222.7 ms | **21.9 ms** | 242.6 ms |
| **[Why generics, `const`, `async`, and `impl Trait` leak across crates](scenarios/generics-const-async-rpit/)** | 77.6–116.5 ms | **15.7 ms** | 77.6–116.5 ms |
| **[Proc-macro overhead vs in-compiler `@derive`](scenarios/macros-and-derive/)** | 121–127 ms | 24–42 ms | **11–13 ms** |
| **[Cold builds from a clean target directory](scenarios/cold-builds/)** | 813 ms | 815–839 ms | 813 ms |
| **[Release runtime (`--release`): SIMD, SoA, and zero-cost parity](scenarios/release-runtime/)** | **0.534 ms** *(91.4 GiB/s)* | 0.592 ms *(82.5 GiB/s)* | **0.534 ms** *(91.4 GiB/s)* |
| **[Deterministic testing, property shrinking, and model checking](scenarios/deterministic-testing/)** | **0.35–0.50 us** | 44.2–286.3 ms *(test VM)* | **0.35–0.50 us** |

## Try It

Point your coding agent at this repo (it includes [AGENTS.md](AGENTS.md)) and it will figure it out for you, or run it directly:

```bash
cargo install --git https://github.com/stefanpenner/carnage carnage

carnage check   -w /path/to/workspace          # fast function-body check
carnage test    -w /path/to/workspace          # hot-patched, scoped tests (auto-starts daemon)
carnage ratchet -w /path/to/workspace --init   # lock & progressively tighten velocity + sans-IO
```
