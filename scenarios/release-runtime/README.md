# Release Runtime Parity

In **release mode** (`--release`), LLVM optimizes `carnage` and normal Rust into the same native machine code. Blood 0.0.24 advertises native SIMD, Struct-of-Arrays layouts, exhaustive model checking, property shrinking, and deterministic concurrency as language features.

Spoiler: Rust already runs them at or near the hardware floor.

[Runnable examples](../../examples/) · [Benchmark wrapper](bench.rs) · [Full benchmark](../../examples/src/bin/blood_bench.rs)

---

Every Blood runtime feature tested in the 12 official examples maps directly onto standard Rust traits, macros, `core::arch` intrinsics, and value types with zero runtime tax.

| Release workload (`--release`) | Rust 1.101.0 | Blood 0.0.24 | `carnage` | Hardware Floor (1 core) | Bench |
|---|---:|---:|---:|---:|---|
| **50 MB NEON SIMD scan** | **0.534 ms (91.4 GiB/s)** | 0.592 ms (82.5 GiB/s) | **0.534 ms (91.4 GiB/s)** | ~0.52 ms (~95 GiB/s) | [effects_and_simd.rs](../../examples/src/effects_and_simd.rs) |
| **1M-row `Star` -> `StarSoA` pack** | 0.934 ms | **0.701 ms** | 0.934 ms | ~0.04 ms (4 MB BW) | [derive_soa.rs](../../examples/src/derive_soa.rs) |
| **Airlock BFS model check** | **0.498 us** | not shipped in 0.0.24 | **0.498 us** | ~0.3 us (L1 compute) | [airlock.rs](../../examples/src/airlock.rs) |
| **Vault property shrink** | **0.347 us** | 44.15 ms *(VM `test_run`)* | **0.347 us** | ~0.3 us (L1 compute) | [shrinking.rs](../../examples/src/shrinking.rs) |
| **Concurrency (4 scenarios)** | **2.5 ns** | 286.29 ms *(VM `test_run`)* | **2.5 ns** | ~1–3 ns (registers) | [concurrency.rs](../../examples/src/concurrency.rs) |

**Why Blood's `test_run` VM is slow (and why it exists):** Blood compiles production code ahead-of-time to native binaries and WebAssembly (no runtime VM). The `vm` engine is a built-in **deterministic test VM** used during `blood test` to run lightweight fibers, virtual clocks, swappable host effects, and `--replay` tokens. Interpreting tests on that VM costs **44.15 ms** (Vault shrinking) and **286.29 ms** (4 concurrency tests), so the native SIMD (`0.592 ms`) and SoA (`0.701 ms`) rows are the apples-to-apples `--release` comparisons. See [Deterministic Testing, Property Shrinking, and Model Checking](../deterministic-testing/) for the full test-VM comparison.

**What Blood does differently:** Blood bakes these patterns into the language (`@derive(Copy, std.SoA)` with single-allocation columns, algebraic effects for automatic sans-IO testing, built-in shrinking, and refinement types) so you fall into them by default. Rust reaches the same hardware floor, and you can enforce ~90% of the same defaults with workspace lints and crates:

- **Automatic sans-IO:** Put core logic in a `#![no_std]` crate or ban `std::fs`, `std::net`, and `std::time::SystemTime` in `clippy.toml` (`disallowed-types` / `disallowed-methods`). Functions that need I/O must take a trait, making deterministic tests the default.
- **Safe SoA & SIMD:** Use [`soa_derive`](https://docs.rs/soa_derive) with private columns and [`memchr`](https://docs.rs/memchr) for byte scans, locked by a `cargo bench` CI budget.
- **Shrinking & model checking:** Wire [`proptest`](https://docs.rs/proptest) (with committed `proptest-regressions/`) and [`stateright`](https://docs.rs/stateright) into `#[test]` so `cargo test` runs them on every change.
- **Refinement types:** Use [`deranged`](https://docs.rs/deranged) (`RangedU8<1, 12>`) or [`nutype`](https://docs.rs/nutype) so invalid values cannot compile and `Option<Month>` stays 1 byte.

```toml
# clippy.toml — enforce sans-IO in core crates (like Blood's algebraic effects)
disallowed-types = ["std::time::SystemTime", "std::fs::File", "std::net::TcpStream"]
```

Here's how,

## The Waste, and How We Deal With It

### Scalar byte scans
**Waste:** Checking one byte at a time stalls on loop overhead and leaves NEON memory bandwidth unused on large buffers.  
**Fix:** Load 32 bytes per iteration with `aarch64` NEON `vld1q_u8`, `vceqq_u8`, and `vmaxvq_u8` in [effects_and_simd.rs](../../examples/src/effects_and_simd.rs), then scan the tail with `slice::contains`.  
**Why it is safe:** The loop stops at `pos + 32 <= len`, so every `vld1q_u8` reads in-bounds bytes, and the tail check handles the remaining 0 to 31 bytes identically to a scalar scan.  
**Impact:** Scans 50 MB in **0.534 ms** (**91.4 GiB/s**) vs Blood's **0.592 ms** (**82.5 GiB/s**) on the worst-case needle at byte 52,428,799.  
**In Rust today:** Use [`memchr`](https://docs.rs/memchr) for byte search instead of manual loops, and lock throughput with a release benchmark assertion in CI (`cargo run --release --bin blood_bench`).

*Prior art: [memchr](https://github.com/BurntSushi/memchr) (SIMD byte search in Rust) and [simdutf](https://github.com/simdutf/simdutf) (vectorized C++ text scanning).*

### Array-of-Structs packing
**Waste:** Pushing rows into separate unreserved `Vec` columns triggers repeated reallocations and copies.  
**Fix:** Generate `StarSoA` with a `macro_rules!` helper in [derive_soa.rs](../../examples/src/derive_soa.rs) and pre-allocate every column with `StarSoA::with_capacity(rows.len())`.  
**Why it is safe:** The macro keeps `x` and `y` at identical indices with standard `Vec<u8>` bounds checks and zero `unsafe` code.  
**Impact:** Packs 1,000,000 `Star` rows in **0.934 ms** vs Blood's **0.701 ms** (`@derive(Copy, std.SoA)`). Blood leads by **0.233 ms** here because `Vec::push` updates each column length and capacity check inside the row loop.  
**In Rust today:** Keep column `Vec` fields private behind a typed `push()`/`get()` wrapper (or use [`soa_derive`](https://docs.rs/soa_derive)), pre-allocate with `with_capacity`, and enforce equal column lengths via `debug_assert_eq!` or private fields.

*Prior art: [soa_derive](https://github.com/lumol-org/soa-derive) (Rust proc-macro SoA) and [Zig `MultiArrayList`](https://ziglang.org/documentation/master/std/#std.MultiArrayList) (single-allocation column backing).*

### State-space model checking
**Waste:** Testing concurrent or safety-critical state machines with random sleeps misses rare interleavings and wastes seconds per run.  
**Fix:** Encode the airlock state as a compact value type and exhaustively explore reachable states with breadth-first search in [airlock.rs](../../examples/src/airlock.rs).  
**Why it is safe:** Exhaustive BFS visits every reachable `(door_a, door_b)` state for both `interlock: true` and `interlock: false` deterministically.  
**Impact:** Completes the full BFS model check in **0.498 us** with zero external solver dependency.  
**In Rust today:** Model small state machines as `Copy + Eq + Hash` enums and run BFS (or [`stateright`](https://docs.rs/stateright)) inside `#[test]` so CI fails on any reachable invariant violation.

*Prior art: [TLA+](https://lamport.azurewebsites.net/tla/tla.html) (external specification checker) and [Stateright](https://github.com/stateright/stateright) (embedded Rust model checker).*

### Property shrinking
**Waste:** Logging a large failing input leaves a human to minimize the counterexample by hand.  
**Fix:** Generate inputs from a deterministic seed (`0xBEEF`) and shrink the failing Vault sequence in place in [shrinking.rs](../../examples/src/shrinking.rs).  
**Why it is safe:** Every candidate step re-checks the Vault invariant before accepting a smaller counterexample.  
**Impact:** Finds and shrinks the minimal counterexample in **0.347 us** (3-step shrink).  
**In Rust today:** Use [`proptest`](https://docs.rs/proptest) with committed `proptest-regressions/` files so every shrunk counterexample becomes a permanent deterministic regression test in CI.

*Prior art: [QuickCheck](https://hackage.haskell.org/package/QuickCheck) (type-directed shrinking) and [proptest](https://github.com/proptest-rs/proptest) (value-tree shrinking in Rust).*

### Async executor overhead in deterministic tests
**Waste:** Booting a multi-threaded executor and OS timers to test retry and timeout logic adds milliseconds and flaky scheduling.  
**Fix:** Express `sync_all`, `first_reply`, `first_ok`, and `fetch_bounded` over a generic outcome trait in [concurrency.rs](../../examples/src/concurrency.rs) so LLVM monomorphizes and inlines the entire schedule.  
**Why it is safe:** All four scenarios return deterministic results against fixed fault models (`EuDown`, `Healthy`, `EastDown`, `EastSlow`) without blocking threads or reading wall-clock time.  
**Impact:** Executes all 4 deterministic concurrency scenarios in **2.5 ns** total.  
**In Rust today:** Separate protocol state machines from async I/O (sans-IO) so unit tests run synchronously, and use [`turmoil`](https://docs.rs/turmoil) or [`loom`](https://docs.rs/loom) in CI to enforce deterministic fault and interleaving coverage.

*Prior art: [Turmoil](https://github.com/tokio-rs/turmoil) (deterministic network simulation) and [Loom](https://github.com/tokio-rs/loom) (exhaustive concurrency permutation testing).*

---

## Measured Summary

Release numbers on Apple M5 Ultra (`aarch64-apple-darwin`, [full benchmarks & methodology](../../docs/benchmarks.md)):

| Workload | Rust 1.101.0 | Blood 0.0.24 | `carnage` | Gap | Benchmark |
|---|---:|---:|---:|---:|---|
| **50 MB NEON SIMD scan** | **0.534 ms** (91.4 GiB/s) | 0.592 ms (82.5 GiB/s) | **0.534 ms** (91.4 GiB/s) | **1.11x faster** | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |
| **1M-row `Star` -> `StarSoA` pack** | 0.934 ms | **0.701 ms** | 0.934 ms | 1.33x slower | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |
| **Airlock BFS model check** | **0.498 us** | not shipped in 0.0.24 | **0.498 us** | Rust passes | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |
| **Vault property shrink** | **0.347 us** | 44.15 ms *(VM)* | **0.347 us** | **>100,000x faster** | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |
| **Concurrency (4 scenarios)** | **2.5 ns** | 286.29 ms *(VM)* | **2.5 ns** | **native vs VM** | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |

Reproduce with `divan` (`cargo bench`):

```bash
cargo bench -p blood-examples --bench release_runtime
```

See [examples/benches/release_runtime.rs](../../examples/benches/release_runtime.rs) and all 12 official Blood examples in safe Rust in [examples/](../../examples/) ([3-way results](../../docs/blood-parity.md)).
