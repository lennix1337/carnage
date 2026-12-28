# `carnage` vs `indexable-inc/blaze`

Both `carnage` and [`indexable-inc/blaze`](https://github.com/indexable-inc/blaze) target millisecond Rust inner loops for humans and AI agents, using a persistent background daemon and Cranelift for fast dev codegen. They make different architectural tradeoffs.

## Architecture Comparison

| Dimension | `indexable-inc/blaze` | `carnage` |
|---|---|---|
| **Compiler authority** | Custom engine (`rust-analyzer`-style frontend + Cranelift) | **Real `rustc`** (`typeck` + `mir_borrowck`), fails closed to `cargo` / `bazel` |
| **Updating binaries** | **Binary splicing** (appends ELF/COFF segments + jump patches) | **`AtomicPtr` trampoline + Cranelift JIT / `dlopen`** (OS-legal, 0 AMFI/BTI breakage) |
| **CI & Bazel RBE** | Local dev accelerator only | **Full CI + `git-mq` RBE** (`carnage_header` + `carnage-svh-driver`, 98.8% compute cut) |
| **RAM footprint** | High (multi-GB workspace AST/type graphs in RAM) | Light (only edited crate in `carnage-driver`, never mutates `target/`) |
| **Codebase guardrails** | None | **`carnage ratchet`** (locks monoliths, `pub`-fanout, sans-IO, fast linkers in CI) |

## Measured `carnage` Benchmarks (for Reference)
- **Local `check` (`cargo` -> `carnage`):**
  - `ripgrep` (`globset`): **305.9 ms -> 12.3 ms** (**24.9x faster**)
  - `clap` (`clap_lex`): **420.3 ms -> 45.0 ms** (**9.4x faster**)
  - `tokio` (503-file monolith): **605.7 ms -> 188.1 ms** (**3.2x**), or **35.1 ms** (**17.3x**) when split into `tokio-rand`
  - 17-crate internal Rust workspace: **2,800 ms -> 60 ms** (**46x faster**)
- **Local `test` (Cranelift JIT hot-patch):**
  - `ladder` (8 crates): **11.5 s -> 69 ms** (**128x faster**, zero relink)
- **CI & `git-mq` Bazel RBE (`starlift`, 2.33M LOC, 80-core RBE):**
  - Remote compiles: **521 -> 6** (**98.8% less compute**)
  - Batch wall time: **120.3 s -> 28.7 s** (**4.2x faster**), **0 `E0460`**, **0 false greens**

## Where Each Wins
- **`carnage` wins:** Layer-0 soundness (real `rustc`, 0 false greens), CI/Bazel RBE + `git-mq` throughput, low RAM footprint, and `carnage ratchet` guardrails.
- **`blaze` wins:** Unsplit 500-file monolithic crates (keeps AST/HIR in RAM across edits) and zero-relink local `build`/`run` via binary splicing.
