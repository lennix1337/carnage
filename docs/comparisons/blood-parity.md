# Blood-lang Parity Examples

This repository pairs every checked `blood-lang.org` example with a GC-free, memory-safe Rust counterpart.
`carnage` checks 7 of 8 runnable examples 1.43× to 2.56× faster than `blood 0.0.26`.

Verbatim Blood files from [blood-lang.org/llms.txt](https://blood-lang.org/llms.txt) and the [blood-lang.org](https://blood-lang.org/) homepage reside in [examples/blood/](../../examples/blood/).
Their idiomatic, GC-free, memory-safe Rust counterparts reside in [examples/src/](../../examples/src/).

Run all 24 parity tests and local verification runners:

```bash
cargo test -p blood-examples
cargo run --release --bin blood_bench
cargo run --release --bin blood_examples_bench -- --check
```

## Live Example-by-Example 3-Way Check Benchmark (Apple M5 Ultra, `blood 0.0.26`)

On 7 of 8 runnable official `blood-lang.org` examples, resident `carnage-driver` checks a 1-line edit 1.43× to 2.56× faster than `blood 0.0.26`.
It also checks those edits 8.78× to 20.24× faster than `cargo check`.

We measured every runnable official `blood-lang.org` example from one consistent snapshot (`blood 0.0.26` vs `cargo check -p blood-examples` vs resident `carnage-driver` CLI wall-clock median of 6 runs).
Each trial applies a 1-line edit inside the **same matched function** in both Blood and Rust and verifies `E0308` fault injection (`exit=1`).

- **Scope disclosure:** Rust checks the 12-module `blood-examples` package (`examples/Cargo.toml`). Blood checks each standalone single-file package (`package.blood` plus 1 `.blood` file). Both sides edit the equivalent function, including `quarter_of` on `refinements`.

| Official `blood-lang.org` Example (matched fn) | Normal Rust (`cargo check`) | Blood (`blood 0.0.26`) | `carnage` (`driver=ready` CLI wall) | Speedup vs Blood / Cargo |
|---|---:|---:|---:|---:|
| **`orbit`** (`describe`) ([.blood](../../examples/blood/orbit.blood) · [.rs](../../examples/src/orbit.rs)) | 478.87 ms | 78.72 ms | **54.56 ms** | **1.44×** / **8.78×** |
| **`derive-soa`** (`pack`) ([.blood](../../examples/blood/derive-soa.blood) · [.rs](../../examples/src/derive_soa.rs)) | 450.82 ms | 48.86 ms | **33.34 ms** | **1.47×** / **13.52×** |
| **`derive-json`** (`record`) ([.blood](../../examples/blood/derive-json.blood) · [.rs](../../examples/src/derive_json.rs)) | 263.35 ms | 38.11 ms | **24.38 ms** | **1.56×** / **10.80×** |
| **`derive-cli`** (`parse_orbit` / `options`) ([.blood](../../examples/blood/derive-cli.blood) · [.rs](../../examples/src/derive_cli.rs)) | 344.98 ms | 83.18 ms | **32.45 ms** | **2.56×** / **10.63×** |
| **`examples` (effects + SIMD)** (`has_byte`) ([.blood](../../examples/blood/examples.blood) · [.rs](../../examples/src/effects_and_simd.rs)) | 277.31 ms | 40.01 ms | **23.50 ms** | **1.70×** / **11.80×** |
| **`concurrency`** (`latency_ms`) ([.blood](../../examples/blood/concurrency.blood) · [.rs](../../examples/src/concurrency.rs)) | 310.18 ms | 42.98 ms | **23.99 ms** | **1.79×** / **12.93×** |
| **`incremental`** (`price`) ([.blood](../../examples/blood/incremental.blood) · [.rs](../../examples/src/incremental.rs)) | 591.76 ms | 41.84 ms | **29.24 ms** | **1.43×** / **20.24×** |
| **`refinements`** (`quarter_of`, `const fn`) ([.blood](../../examples/blood/refinements.blood) · [.rs](../../examples/src/refinements.rs)) | 775.73 ms | **70.14 ms** | 3,187.81 ms *(intentional `const fn` fallback)* | 0.02× / 0.24× |

*Note: `refinements.rs::quarter_of` is `pub const fn`, so `carnage` fails closed to `cargo` ([soundness.md](../soundness.md)) and Blood wins. `derive-http.blood` and `airlock.blood` require external Blood packages (`http`, `verify`) per `blood-lang.org/llms.txt`. `shrinking.blood` fails `blood test` on purpose to demonstrate counterexample shrinking. All 12 Rust counterparts run with zero external frameworks via `cargo test -p blood-examples`.*

## Example Catalog

All 12 official Blood examples have verified Rust counterparts in [examples/src/](../../examples/src/).

| # | Blood-lang Example | Rust Module | Verified Behavior and Measured Evidence |
|---:|---|---|---|
| 1 | `orbit.blood.txt` | [examples/src/orbit.rs](../../examples/src/orbit.rs) | Complete CLI app with injected `Stdio` + `Env` capability traits and 3 tests |
| 2 | `derive-soa.blood.txt` | [examples/src/derive_soa.rs](../../examples/src/derive_soa.rs) | Hygienic `define_soa!` macro generating `StarSoA` columns (**1.07–1.44 ms** / 1M rows) |
| 3 | `derive-json.blood.txt` | [examples/src/derive_json.rs](../../examples/src/derive_json.rs) | `Observation` JSON with `#[serde(rename = "target")]` and `skip_serializing_if` round-trip |
| 4 | `derive-cli.blood.txt` | [examples/src/derive_cli.rs](../../examples/src/derive_cli.rs) | Typed `-n`/`--moons` and `-r`/`--rings` parser with defaults |
| 5 | `derive-http.blood.txt` | [examples/src/derive_http.rs](../../examples/src/derive_http.rs) | `SkyUrl::chart` building `/charts/{name}` with RFC 3986 path-segment encoding |
| 6 | `examples.blood.txt` | [examples/src/effects_and_simd.rs](../../examples/src/effects_and_simd.rs) | `Fs` + `Clock` capability traits, `SimFs` `EIO` atomic rollback, and **85–91 GiB/s** NEON `has_byte` |
| 7 | `concurrency.blood.txt` | [examples/src/concurrency.rs](../../examples/src/concurrency.rs) | Deterministic `all`, `race`, `race_ok`, `scope(max=2)` matching exact virtual-ms logs (`26`, `20`, `34`, `56 ms`) in **2.4 ns** |
| 8 | `incremental.blood.txt` | [examples/src/incremental.rs](../../examples/src/incremental.rs) | Call-graph-scoped pricing module (`price`, `subtotal`, `with_tax`, `shipping`, `receipt`) |
| 9 | `refinements.blood.txt` | [examples/src/refinements.rs](../../examples/src/refinements.rs) | Exhaustive `#[repr(u8)]` `Month` (`1..=12`) with compile-time locked `size_of::<Option<Month>>() == 1` |
| 10 | `shrinking.blood.txt` | [examples/src/shrinking.rs](../../examples/src/shrinking.rs) | Deterministic xorshift + delta-debug shrinker reducing buggy `Vault` to 3 minimal steps in **0.39–0.56 µs** |
| 11 | `airlock.blood.txt` | [examples/src/airlock.rs](../../examples/src/airlock.rs) | Exhaustive BFS model checker proving interlock and finding shortest 4-step bug trace in **0.49–0.56 µs** |
| 12 | `pkg/ui` drum machine | [examples/src/drum_ui.rs](../../examples/src/drum_ui.rs) | Pure Elm-style `Toggle`/`Load`/`Tempo`/`Play`/`Tick` reducer with generation-guarded timers |

## `anomalyco/blood` Benchmark Suites (Rust vs Blood `0.0.26` vs `carnage`)

Across the four `anomalyco/blood` suites, `carnage` leads on `1brc` (21.32×), `json_ndjson` (1.82×), and `rbench` check (2.63×).
`carnage` also leads on `w4` pingpong (4.57×), `w8` flood (3.43×), and `w15` joins (1.71×).
Blood wins on `regex_teddy` (12.3×), `csv`, `w4` mpmc, `w5`, `w6`, and single-test `rbench` edits.

Carnage-audited versions of all four official Rust variations in [`anomalyco/blood`](https://github.com/anomalyco/blood) reside in [benchmarks/blood/](../../benchmarks/blood/).
Read [benchmarks/blood/README.md](../../benchmarks/blood/README.md) for all 20 `scheduler-eval` rows, raw dispersion notes, local Carnage commands, and manifest exemptions.
That guide also covers the external Blood `0.0.26` setup (`blood 0.0.26`, `wasmtime`, and `wasm-ld`).

We ran all suites on Apple M5 Ultra (`blood 0.0.26`, `rustc 1.101.0` / `1.103.0-nightly`, `wasmtime 52.0.1`).
Each suite used 6-sample balanced ABBA runs with exact checksum parity across all three columns:

| Official `anomalyco/blood` Suite | Workload | Rust (Baseline) | Blood `0.0.26` | `carnage` (Rust) | Carnage vs Blood |
|---|---|---:|---:|---:|---:|
| **`1brc`** ([benchmarks/blood/1brc](../../benchmarks/blood/1brc/)) | 1B rows (`12.85 GiB`, warm cache) | `1,902.85 ms`\* *(6 unsafe + 1 extern)* | `13,305.40 ms` *(4.5s user, 15.5s sys)* | **`624.17 ms`** *(0 unsafe, 11.7s user, 1.1s sys)* | **21.32×** |
| **`wasm`** *(freestanding `wasm32`, `wasmtime`)* ([benchmarks/blood/wasm](../../benchmarks/blood/wasm/)) | `json_ndjson` (`6.14 MB`, fixed-schema RFC 8259) | `10.429 ms` (`serde_json`) | `14.450 ms` (`std.json`) | **`7.957 ms`** *(0 serde, `196.17 KiB` wasm)* | **1.82×** |
| **`wasm`** *(`wasm32`, `wasmtime`)* | `regex_teddy` (`4.67 MB`) | `7.753 ms` (`aho-corasick`) | **`0.628 ms`** (`regex.Teddy`) | `7.732 ms` (`aho-corasick`) | `0.08×` *(Blood **12.3×**)* |
| **`wasm`** *(`wasm32`, `wasmtime`)* | `csv_parse` / `csv_count` (`881 KB`) | `0.482` / `0.504 ms` | **`0.382`** / **`0.238 ms`** | `0.497` / `0.491 ms` | `0.77×` / `0.48×` |
| **`wasm`** *(`wasm32`, `wasmtime`)* | `blake3` / `sha256` (`4 MiB`) | `1.774` / `7.874 ms` | `1.778` / **`7.682 ms`** | `1.780` / `7.923 ms` | `1.00×` / `0.97×` |
| **`scheduler-eval`** ([benchmarks/blood/scheduler-eval](../../benchmarks/blood/scheduler-eval/)) | `w1` uniform / skewed (`rayon`, 8t) | `10.68` / `10.77 ms` | `11.04` / `11.11 ms` | `10.82` / `10.77 ms` | `1.02×` / `1.03×` *(tie)* |
| **`scheduler-eval`** | `w4` pingpong (`5k` RT, `10k` msgs) / mpmc (`tokio`, 8t) | `1.75` / `24.98 ms` | `7.00` / **`5.82 ms`** | **`1.53`** / `25.17 ms` | **4.57×** / `0.23×` |
| **`scheduler-eval`** | `w5` shards (`8` shards, `tokio`, 8t) | `134.16 ms` (`p99 399 µs`) | **`70.16 ms`** (`p99 312 µs`) | `133.31 ms` (`p99 373 µs`) | `0.53×` |
| **`scheduler-eval`** | `w6` mutex (`tokio`, **8 OS threads**) | `102.78 ms` | **`34.46 ms`** | `98.98 ms` | `0.35×` |
| **`scheduler-eval`** | `w8` 100k flood (`tokio`, 8t, excl. 200 ms idle) | **`61.47 ms`** | `227.85 ms` | `66.36 ms` | **3.43×** |
| **`scheduler-eval`** | `w15` bitrev joins (`tokio`, 8t) | **`68.94 ms`** | `122.09 ms` | `71.25 ms` | **1.71×** |
| **`rbench`** ([benchmarks/blood/rbench](../../benchmarks/blood/rbench/)) | 51-test 1-line fn `check` (`driver=ready`) | `112.45 ms` (`cargo`) | `37.79 ms` (`blood`) | **`14.36 ms`** *(min `11.73 ms`)* | **2.63×** |
| **`rbench`** | 51-test fn `test` / 1-test edit (`include!`) | **`318.29`** / `237.16 ms` | `657.32` / **`197.28 ms`** | `464.62` / `338.73 ms` *(fail-closed)* | **1.41×** / `0.58×` |

*\*Original `rust_1brc.rs` fails to compile on ARM64. The baseline column shows a minimal scalar-patched `mmap` port (`6` unsafe expression blocks and `1` unsafe extern).*
