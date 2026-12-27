<h1 align="center">carnage</h1>

<p align="center">
  Inspired by <a href="https://blood-lang.org/">Blood</a>, I wanted to understand how it was so fast,<br>
  and what could be brought back to Rust proper without losing what makes Rust good.<br><br>
  <strong>This project is that exploration, plus a working prototype (<code>brs</code>) and benchmarks.</strong><br>
  <em>A vibe-coding hack to test ideas in real Rust, not a competitor to Blood or Cargo.</em>
</p>


Blood feels instant because it isolates work per definition, while Rust still pays crate-wide costs for small edits. It also encourages efficient patterns over others.
This repo aims to bring those speedups back into Rust without giving up Rust's safety or ecosystem.

## Improving the Compile & Edit Loop

| Solution | Rust 1.101.0 | Blood 0.0.24 | `carnage` |
|---|---:|---:|---:|
| **[Warm `check` on a function-body edit](scenarios/warm-check-fn-body/)** | 127.8 ms | 28.5 ms | **15.4 ms** |
| **[Warm `test` on a function-body edit](scenarios/warm-test-fn-body/)** | 1,321.1 ms | 202.1 ms | **48.0 ms** |
| **[Warm `check` on a signature, struct, or trait edit](scenarios/signature-and-trait-edits/)** | 222.7 ms | **21.9 ms** | 242.6 ms |
| **[Why generics, `const`, `async`, and `impl Trait` leak across crates](scenarios/generics-const-async-rpit/)** | 77.6–116.5 ms | **15.7 ms** | 77.6–116.5 ms |
| **[Proc-macro overhead vs in-compiler `@derive`](scenarios/macros-and-derive/)** | 121–127 ms | 24–42 ms | **11–13 ms** |
| **[Cold builds from a clean target directory](scenarios/cold-builds/)** | 813 ms | 815–839 ms | 813 ms |

## Improving Runtime

- **[Release runtime (`--release`): SIMD, SoA, and zero-cost parity](scenarios/release-runtime/)**

## Try It

```bash
git clone git@github.com:stefanpenner/carnage.git
cd carnage
./scripts/install.sh

brs check -w /path/to/workspace    # fast function-body check
brs test  -w /path/to/workspace    # hot-patched, scoped tests
cargo bench -p blood-examples      # divan release runtime benchmarks
```
