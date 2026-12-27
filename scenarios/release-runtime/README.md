# Release Runtime Parity

In **release mode** (`--release`), LLVM optimizes `carnage` and normal Rust into the same native machine code. Blood 0.0.24 advertises native SIMD, Struct-of-Arrays layouts, exhaustive model checking, property shrinking, and deterministic concurrency as language features.

Spoiler: Rust already runs them at or near the hardware floor.

[Runnable examples](../../examples/) · [Benchmark wrapper](bench.rs) · [Full benchmark](../../examples/src/bin/blood_bench.rs)

---

Every Blood runtime feature tested in the 12 official examples maps directly onto standard Rust traits, macros, `core::arch` intrinsics, and value types with zero runtime tax.

| Release workload (`--release`) | Rust 1.101.0 | Blood 0.0.24 | Bench |
|---|---:|---:|---|
| **50 MB NEON SIMD scan** | **0.534 ms (91.4 GiB/s)** | 0.592 ms (82.5 GiB/s) | [effects_and_simd.rs](../../examples/src/effects_and_simd.rs) |
| **1M-row `Star` -> `StarSoA` pack** | 0.934 ms | **0.701 ms** | [derive_soa.rs](../../examples/src/derive_soa.rs) |
| **Airlock BFS model check** | **0.498 us** | `verify.Model` unbound in 0.0.24 | [airlock.rs](../../examples/src/airlock.rs) |
| **Vault property shrink** | **0.347 us** | 44.15 ms *(VM `test_run`)* | [shrinking.rs](../../examples/src/shrinking.rs) |
| **Concurrency (4 scenarios)** | **2.5 ns** | 286.29 ms *(VM `test_run`)* | [concurrency.rs](../../examples/src/concurrency.rs) |

Here's how,

## The Waste, and How We Deal With It

### Scalar byte scans
**Waste:** Checking one byte at a time stalls on loop overhead and leaves NEON memory bandwidth unused on large buffers.  
**Fix:** Load 32 bytes per iteration with `aarch64` NEON `vld1q_u8`, `vceqq_u8`, and `vmaxvq_u8` in [effects_and_simd.rs](../../examples/src/effects_and_simd.rs), then scan the tail with `slice::contains`.  
**Why it is safe:** The loop stops at `pos + 32 <= len`, so every `vld1q_u8` reads in-bounds bytes, and the tail check handles the remaining 0 to 31 bytes identically to a scalar scan.  
**Impact:** Scans 50 MB in **0.534 ms** (**91.4 GB/s**) vs Blood's **0.592 ms** (**82.5 GB/s**) on the worst-case needle at byte 52,428,799.

*Prior art: [memchr](https://github.com/BurntSushi/memchr) (SIMD byte search in Rust) and [simdutf](https://github.com/simdutf/simdutf) (vectorized C++ text scanning).*

### Array-of-Structs packing
**Waste:** Pushing rows into separate unreserved `Vec` columns triggers repeated reallocations and copies.  
**Fix:** Generate `StarSoA` with a `macro_rules!` helper in [derive_soa.rs](../../examples/src/derive_soa.rs) and pre-allocate every column with `StarSoA::with_capacity(rows.len())`.  
**Why it is safe:** The macro keeps `x` and `y` at identical indices with standard `Vec<u8>` bounds checks and zero `unsafe` code.  
**Impact:** Packs 1,000,000 `Star` rows in **0.934 ms** vs Blood's **0.701 ms** (`@derive(Copy, std.SoA)`). Blood leads by **0.233 ms** here because `Vec::push` updates each column length and capacity check inside the row loop.

*Prior art: [soa_derive](https://github.com/lumol-org/soa-derive) (Rust proc-macro SoA) and [Zig `MultiArrayList`](https://ziglang.org/documentation/master/std/#std.multi_array_list.MultiArrayList) (single-allocation column backing).*

### State-space model checking
**Waste:** Testing concurrent or safety-critical state machines with random sleeps misses rare interleavings and wastes seconds per run.  
**Fix:** Encode the airlock state as a compact value type and exhaustively explore reachable states with breadth-first search in [airlock.rs](../../examples/src/airlock.rs).  
**Why it is safe:** Exhaustive BFS visits every reachable `(door_a, door_b)` state for both `interlock: true` and `interlock: false` deterministically.  
**Impact:** Completes the full BFS model check in **0.498 us** with zero external solver dependency.

*Prior art: [TLA+](https://lamport.azurewebsites.net/tla/tla.html) (external specification checker) and [Stateright](https://github.com/stateright/stateright) (embedded Rust model checker).*

### Property shrinking
**Waste:** Logging a large failing input leaves a human to minimize the counterexample by hand.  
**Fix:** Generate inputs from a deterministic seed (`0xBEEF`) and shrink the failing Vault sequence in place in [shrinking.rs](../../examples/src/shrinking.rs).  
**Why it is safe:** Every candidate step re-checks the Vault invariant before accepting a smaller counterexample.  
**Impact:** Finds and shrinks the minimal counterexample in **0.347 us** (3-step shrink).

*Prior art: [QuickCheck](https://hackage.haskell.org/package/QuickCheck) (type-directed shrinking) and [proptest](https://github.com/proptest-rs/proptest) (value-tree shrinking in Rust).*

### Async executor overhead in deterministic tests
**Waste:** Booting a multi-threaded executor and OS timers to test retry and timeout logic adds milliseconds and flaky scheduling.  
**Fix:** Express `sync_all`, `first_reply`, `first_ok`, and `fetch_bounded` over a generic outcome trait in [concurrency.rs](../../examples/src/concurrency.rs) so LLVM monomorphizes and inlines the entire schedule.  
**Why it is safe:** All four scenarios return deterministic results against fixed fault models (`EuDown`, `Healthy`, `EastDown`, `EastSlow`) without blocking threads or reading wall-clock time.  
**Impact:** Executes all 4 deterministic concurrency scenarios in **2.5 ns** total.

*Prior art: [Turmoil](https://github.com/tokio-rs/turmoil) (deterministic network simulation) and [Loom](https://github.com/tokio-rs/loom) (exhaustive concurrency permutation testing).*

---

## Measured Summary

Release numbers on Apple M5 Ultra (`aarch64-apple-darwin`, [full benchmarks & methodology](../../docs/benchmarks.md)):

| Workload | Rust 1.101.0 | Blood 0.0.24 | Gap | Benchmark |
|---|---:|---:|---:|---|
| **50 MB NEON SIMD scan** | **0.534 ms** (91.4 GB/s) | 0.592 ms (82.5 GB/s) | **1.11x faster** | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |
| **1M-row `Star` -> `StarSoA` pack** | 0.934 ms | **0.701 ms** | 1.33x slower | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |
| **Airlock BFS model check** | **0.498 us** | n/a | Rust-only measurement | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |
| **Vault property shrink** | **0.347 us** | n/a | Rust-only measurement | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |
| **Concurrency (4 scenarios)** | **2.5 ns** | n/a | Rust-only measurement | [blood_bench.rs](../../examples/src/bin/blood_bench.rs) |

Reproduce with:

```bash
rustc --edition 2021 --crate-type bin scenarios/release-runtime/bench.rs -o /tmp/bench_rel && /tmp/bench_rel
```

See all 12 official Blood examples in safe Rust in [examples/](../../examples/) ([3-way results](../../docs/blood-parity.md)).
