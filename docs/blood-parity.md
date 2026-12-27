# Blood-lang Parity Examples

Every checked example on [blood-lang.org/llms.txt](https://blood-lang.org/llms.txt) and the [blood-lang.org](https://blood-lang.org/) homepage is implemented in idiomatic, GC-free, memory-safe Rust under [examples/](../examples/).

Run all 24 parity tests and release microbenchmarks:

```bash
cargo test -p blood-examples
cargo run --release --bin blood_bench
```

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
