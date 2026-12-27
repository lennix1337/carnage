# Blood-lang Parity Examples

Every checked example on [blood-lang.org/llms.txt](https://blood-lang.org/llms.txt) and the [blood-lang.org](https://blood-lang.org/) homepage is saved verbatim in [examples/blood/](../examples/blood/) alongside its idiomatic, GC-free, memory-safe Rust counterpart in [examples/src/](../examples/src/).

Run all 24 parity tests, microbenchmarks, and the live 3-way example-by-example benchmark:

```bash
cargo test -p blood-examples
cargo run --release --bin blood_bench
BLOOD_BIN=/path/to/blood python3 scripts/bench_3way.py
```

## Live Example-by-Example 3-Way Check Benchmark (Apple M5 Ultra)

Every runnable official `blood-lang.org` example (`blood 0.0.24` vs `cargo check -p blood-examples` vs resident `brs-driver` on a 1-line body edit):

| Official `blood-lang.org` Example | Normal Rust (`cargo check`) | Blood (`blood 0.0.24`) | `bloody-rust` (`brs-driver`) | Speedup vs Blood / Cargo |
|---|---:|---:|---:|---:|
| **`orbit`** ([.blood](../examples/blood/orbit.blood) · [.rs](../examples/src/orbit.rs)) | 122.13 ms | 36.20 ms | **11.57 ms** | **3.13×** / **10.6×** |
| **`derive-soa`** ([.blood](../examples/blood/derive-soa.blood) · [.rs](../examples/src/derive_soa.rs)) | 123.87 ms | 24.44 ms | **11.03 ms** | **2.22×** / **11.2×** |
| **`derive-json`** ([.blood](../examples/blood/derive-json.blood) · [.rs](../examples/src/derive_json.rs)) | 121.73 ms | 24.47 ms | **12.57 ms** | **1.95×** / **9.7×** |
| **`derive-cli`** ([.blood](../examples/blood/derive-cli.blood) · [.rs](../examples/src/derive_cli.rs)) | 126.94 ms | 42.14 ms | **12.79 ms** | **3.29×** / **9.9×** |
| **`examples` (effects + SIMD)** ([.blood](../examples/blood/examples.blood) · [.rs](../examples/src/effects_and_simd.rs)) | 127.09 ms | 29.39 ms | **12.53 ms** | **2.35×** / **10.1×** |
| **`concurrency`** ([.blood](../examples/blood/concurrency.blood) · [.rs](../examples/src/concurrency.rs)) | 168.66 ms | 30.23 ms | **15.64 ms** | **1.93×** / **10.8×** |
| **`incremental`** ([.blood](../examples/blood/incremental.blood) · [.rs](../examples/src/incremental.rs)) | 127.82 ms | 28.52 ms | **15.37 ms** | **1.86×** / **8.3×** |
| **`refinements`** ([.blood](../examples/blood/refinements.blood) · [.rs](../examples/src/refinements.rs)) | 157.54 ms | 23.63 ms | **13.09 ms** | **1.81×** / **12.0×** |

*Note: `derive-http.blood` and `airlock.blood` require external Blood packages (`http`, `verify`) per `blood-lang.org/llms.txt`; `shrinking.blood` fails `blood test` on purpose to demonstrate counterexample shrinking. All 12 Rust counterparts run with zero external frameworks via `cargo test -p blood-examples`.*

## Example Catalog

| # | Blood-lang Example | Rust Module | Verified Behavior & Measured Evidence |
|---:|---|---|---|
| 1 | `orbit.blood.txt` | [examples/src/orbit.rs](../examples/src/orbit.rs) | Complete CLI app with injected `Stdio` + `Env` capability traits and 3 tests |
| 2 | `derive-soa.blood.txt` | [examples/src/derive_soa.rs](../examples/src/derive_soa.rs) | Hygienic `define_soa!` macro generating `StarSoA` columns (**1.07–1.44 ms** / 1M rows) |
| 3 | `derive-json.blood.txt` | [examples/src/derive_json.rs](../examples/src/derive_json.rs) | `Observation` JSON with `#[serde(rename = "target")]` and `skip_serializing_if` round-trip |
| 4 | `derive-cli.blood.txt` | [examples/src/derive_cli.rs](../examples/src/derive_cli.rs) | Typed `-n`/`--moons` and `-r`/`--rings` parser with defaults |
| 5 | `derive-http.blood.txt` | [examples/src/derive_http.rs](../examples/src/derive_http.rs) | `SkyUrl::chart` building `/charts/{name}` with RFC 3986 path-segment encoding |
| 6 | `examples.blood.txt` | [examples/src/effects_and_simd.rs](../examples/src/effects_and_simd.rs) | `Fs` + `Clock` capability traits, `SimFs` `EIO` atomic rollback, and **85–91 GB/s** NEON `has_byte` |
| 7 | `concurrency.blood.txt` | [examples/src/concurrency.rs](../examples/src/concurrency.rs) | Deterministic `all`, `race`, `race_ok`, `scope(max=2)` matching exact virtual-ms logs (`26`, `20`, `34`, `56 ms`) in **2.4 ns** |
| 8 | `incremental.blood.txt` | [examples/src/incremental.rs](../examples/src/incremental.rs) | Call-graph-scoped pricing module (`price`, `subtotal`, `with_tax`, `shipping`, `receipt`) |
| 9 | `refinements.blood.txt` | [examples/src/refinements.rs](../examples/src/refinements.rs) | Exhaustive `#[repr(u8)]` `Month` (`1..=12`) with compile-time locked `size_of::<Option<Month>>() == 1` |
| 10 | `shrinking.blood.txt` | [examples/src/shrinking.rs](../examples/src/shrinking.rs) | Deterministic xorshift + delta-debug shrinker reducing buggy `Vault` to 3 minimal steps in **0.39–0.56 µs** |
| 11 | `airlock.blood.txt` | [examples/src/airlock.rs](../examples/src/airlock.rs) | Exhaustive BFS model checker proving interlock & finding shortest 4-step bug trace in **0.49–0.56 µs** |
| 12 | `pkg/ui` drum machine | [examples/src/drum_ui.rs](../examples/src/drum_ui.rs) | Pure Elm-style `Toggle`/`Load`/`Tempo`/`Play`/`Tick` reducer with generation-guarded timers |
