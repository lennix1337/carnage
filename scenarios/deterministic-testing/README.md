# Deterministic Testing, Property Shrinking, and Model Checking

Blood ships a built-in **deterministic test VM** (`--engine vm`) for `blood test`. Instead of spawning real OS threads or touching disk, it runs concurrent tasks on lightweight fibers with virtual clocks (`std.tasks.Tasks.Deterministic`), swaps host services through typed effects (`std.sys.MemFs`), shrinks failing property tests, and emits `--replay` tokens to reproduce edge-case failures on demand.

Rust does not ship a built-in test VM, but its trait system and zero-cost abstractions let you run the exact same deterministic tests natively at microsecond and nanosecond speed.

[Dedicated `divan` benchmark](../../examples/benches/deterministic_testing.rs)

---

| Deterministic test workload | Rust 1.101.0 (`--release`) | Blood 0.0.24 (`--engine vm`) | `carnage` | Bench |
|---|---:|---:|---:|---|
| **Airlock BFS model check** | **0.498 us** | not shipped in 0.0.24 | **0.498 us** | [airlock.rs](../../examples/src/airlock.rs) |
| **Vault property shrink** | **0.347 us** | 44.15 ms | **0.347 us** | [shrinking.rs](../../examples/src/shrinking.rs) |
| **Concurrency (4 scenarios)** | **2.5 ns** | 286.29 ms | **2.5 ns** | [concurrency.rs](../../examples/src/concurrency.rs) |
| **Swappable Fs (`SimFs` EIO)** | **in-memory** | `std.sys.MemFs` | **in-memory** | [effects_and_simd.rs](../../examples/src/effects_and_simd.rs) |

Here's how,

## How to Get Blood's Test VM Guarantees in Rust

### Swappable host services (instead of algebraic effects)
**Waste:** Calling `std::fs`, `std::net`, or `std::time::SystemTime` directly inside business logic makes tests slow, flaky, and dependent on real disk or network state.  
**Fix:** Pass I/O and clocks behind narrow traits (`Fs`, `Clock`, `Net`) as in [effects_and_simd.rs](../../examples/src/effects_and_simd.rs) (`SimFs` injecting `EIO`) and [orbit.rs](../../examples/src/orbit.rs).  
**Why it is safe:** Pure in-memory implementations never touch the OS and fail deterministically on injected errors.  
**Impact:** Tests run in microseconds with zero disk or network I/O.  
**In Rust today:** Enforce sans-IO mechanically by putting core logic in a `#![no_std]` crate or banning `std::fs::File`, `std::net::TcpStream`, and `std::time::SystemTime` in `clippy.toml` (`disallowed-types`).

```blood
// Blood (examples/blood/examples.blood) — typed effect handler swapped in test
with std.sys.MemFs.failing_at(1) { save_note("log.txt", "hi") }
```

```rust
// Rust (examples/src/effects_and_simd.rs) — narrow Fs trait + SimFs
pub trait Fs {
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), &'static str>;
}
let mut fs = SimFs::default();
fs.inject_eio_at(1);
assert!(save_note(&mut fs, &clock, "log.txt", b"hi").is_err());
```

```toml
# clippy.toml — ban direct OS I/O in core crates
disallowed-types = ["std::fs::File", "std::net::TcpStream", "std::time::SystemTime"]
```

*Prior art: [sans-IO](https://sans-io.readthedocs.io/) and [Blood typed effects](https://blood-lang.org/).*

### Simulated time, races, and fiber scheduling
**Waste:** Testing timeouts, retries, and task cancellation on a real OS thread pool requires wall-clock sleeps and misses rare interleavings.  
**Fix:** Express concurrency schedules over a deterministic outcome trait ([concurrency.rs](../../examples/src/concurrency.rs)) or run async code under a deterministic simulator.  
**Why it is safe:** Virtual clocks and controlled scheduling produce identical results on every run without sleeping.  
**Impact:** Runs all 4 deterministic concurrency scenarios in **2.5 ns** natively vs **286.29 ms** on Blood's test VM.  
**In Rust today:** Use [`turmoil`](https://docs.rs/turmoil) for deterministic multi-host network/time simulation and [`loom`](https://docs.rs/loom) for exhaustive concurrency permutation testing in CI.

```blood
// Blood (examples/blood/concurrency.blood) — deterministic test VM fibers
test "race: east answers first, the rest cancel" {
    with std.tasks.Tasks.Deterministic { first_reply(Healthy) }
}
```

```rust
// Rust (examples/src/concurrency.rs) — deterministic fault schedules, zero OS sleeps
assert_eq!(concurrency::sync_all(&EuDown), Err("eu_down"));
assert_eq!(concurrency::first_reply(&Healthy), Ok("east"));
assert_eq!(concurrency::first_ok(&EastDown), Ok("eu"));
```

*Prior art: [Turmoil](https://github.com/tokio-rs/turmoil), [Loom](https://github.com/tokio-rs/loom), and [FoundationDB simulation testing](https://apple.github.io/foundationdb/testing.html).*

### Property shrinking and replay tokens
**Waste:** A failing fuzz or random test dumps a huge input that takes a human hours to minimize and reproduce.  
**Fix:** Seed a deterministic PRNG (`0xBEEF`) and shrink failing action sequences in place while re-verifying the invariant ([shrinking.rs](../../examples/src/shrinking.rs)).  
**Why it is safe:** Every candidate shrink step re-runs the invariant check before accepting a smaller sequence.  
**Impact:** Finds and shrinks the minimal 3-step Vault counterexample in **0.347 us** natively vs **44.15 ms** on Blood's test VM.  
**In Rust today:** Use [`proptest`](https://docs.rs/proptest) with committed `proptest-regressions/` seed files so every shrunk counterexample replays deterministically in CI.

```blood
// Blood (examples/blood/shrinking.blood) — built-in @derive(std.Draw) + shrinking
@derive(Copy, std.Draw)
enum Action { Deposit(u8), Withdraw(u8), Lock }
```

```rust
// Rust (examples/src/shrinking.rs) — deterministic seed + minimal 3-step shrink
let minimal = shrinking::find_and_shrink_counterexample(0xBEEF, 2000).unwrap();
assert_eq!(minimal.len(), 3);
```

*Prior art: [QuickCheck](https://hackage.haskell.org/package/QuickCheck) and [proptest](https://github.com/proptest-rs/proptest).*

### State-space model checking
**Waste:** Unit tests check a few hand-picked paths and miss multi-step invariant violations.  
**Fix:** Encode the state machine as a small `Copy + Eq + Hash` value type and run exhaustive BFS ([airlock.rs](../../examples/src/airlock.rs)).  
**Why it is safe:** BFS visits every reachable state and returns the shortest counterexample trace if any invariant breaks.  
**Impact:** Checks the full Airlock state space in **0.498 us** with zero external solver dependency.  
**In Rust today:** Use [`stateright`](https://docs.rs/stateright) inside `#[test]` so `cargo test` fails automatically on any reachable invariant violation.

```blood
// Blood (examples/blood/airlock.blood) — built-in verify.Model spec
impl verify.Model<State, Action> for Airlock { ... }
let model = verify.spec<Airlock, State, Action>(lock)
```

```rust
// Rust (examples/src/airlock.rs) — exhaustive BFS model check inside #[test]
assert!(matches!(airlock::explore(Airlock { interlock: true }), Verdict::Safe));
assert!(matches!(airlock::explore(Airlock { interlock: false }), Verdict::Counterexample(_)));
```

*Prior art: [TLA+](https://lamport.azurewebsites.net/tla/tla.html) and [Stateright](https://github.com/stateright/stateright).*

## Reproduce

```bash
cargo test -p blood-examples
cargo bench -p blood-examples --bench deterministic_testing
```
