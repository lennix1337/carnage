# Cranelift JIT & `dlopen` Hot-Patching (`carnage test`)

`carnage test` compiles only the edited function and swaps one atomic pointer in RAM to run tests without relinking.

## Terms

- **Relinking:** Combining dozens of `.rlib` archives into a new test executable on disk, which often takes 5–30 seconds.
- **`AtomicUsize` trampoline slot:** A global [`AtomicUsize`](https://doc.rust-lang.org/std/sync/atomic/struct.AtomicUsize.html) that stores a function address, paired with a 2-line wrapper ("trampoline") that loads and calls it.
- **[Cranelift](https://cranelift.dev/):** A fast code generator that prioritizes dev iteration speed over peak release optimization.

## Core Rule

Do not relink a 100 MB test binary to test a 1-line function edit. Compile only the edited function and swap its address in RAM.

## Why an `AtomicUsize` Trampoline Slot

Indirecting calls through an `AtomicUsize` slot avoids binary code patching and satisfies OS security rules.

- **No machine-code patching:** Overwriting executable bytes in place violates macOS AMFI code signing (`SIGKILL`), ASLR, and stack-unwind tables (`catch_unwind`).
- **Thread-safe and OS-legal:** Updating one `AtomicUsize` (`Release` on write, `Acquire` on call) uses a standard memory write. That write supports both Cranelift JIT code and `dlopen` `dylib` libraries.
- **Minimal overhead:** The indirect jump adds ~1–2 ns per call in dev builds. `--release` builds omit trampolines and add **0 ns**.

### Code Example

1. **Original function:**
```rust
pub fn compute(x: i64) -> i64 {
    x + 1
}
```

2. **Warm test harness code that `carnage` compiles once (3 instructions / 12 bytes on ARM64):**
```rust
// Contiguous slot table (16 slots per 128-byte cache line; 1 linker symbol)
static SLOTS: [AtomicPtr<()>; N] = [AtomicPtr::new(compute_orig as *mut ()), /* ... */];

pub fn compute(x: i64) -> i64 {
    let f: fn(i64) -> i64 = unsafe { std::mem::transmute(SLOTS[0].load(Ordering::Relaxed)) };
    f(x) // compiles to: adrp + ldr + br (tail call, 0 branch, 0 stack frame)
}
```

3. **Hot-patch when `x + 1` changes to `x + 2` (zero relink):**
```rust
let new_ptr: *mut () = compile_just_compute_to_ram(); // Cranelift JIT or dlopen dylib
SLOTS[0].store(new_ptr, Ordering::Release);           // 1 atomic write swaps all callers
// Re-run tests immediately in the same warm process!
```

## How `carnage` Hot-Patches Functions

`carnage` builds the instrumented test harness once and patches edited functions in memory.

- `carnage` compiles the workspace test harness once with `AtomicUsize` trampoline slots for eligible concrete functions.
- On a concrete function body edit, `carnage` compiles only the edited function via Cranelift JIT or loads a small `rustc` `dylib` with `dlopen`.
- `carnage` updates the `AtomicUsize` slot and runs the real unit tests in the warm process with zero relinking.

## Measured Impact (This Technique Alone)

- `ladder` (8 crates, live Cranelift JIT): **11.5 s -> 69 ms** (**128x faster**, zero relink)
- Internal Rust workspace (`crates/label`, live Cranelift JIT): **404.9 ms -> 51.5 ms** (**7.9x faster**, zero relink)
- `#[test]`-only edit (`compute_changed_test_filter`): **1,538.9 ms -> 353.7 ms** (**4.3x faster**, 1 run vs 11)

## Constraints and Trade-offs

Three limits bound RAM hot-patching.

- When `carnage daemon` starts, it executes one standard dev build in the background to insert the trampoline slots. Until that build finishes, `carnage test` runs standard `cargo test`.
- Only edits inside a concrete function body hot-patch in place. Signature, struct-layout, and macro edits fail closed to scoped `cargo test`.
- Trampolines add ~1–2 ns per call in dev builds and 0 ns in `--release`. Functions that mutate crate-level `static` globals require shared `dylib` linkage or fail closed to `cargo test`.

## Upstream Replacement

Native dev hot-patching inside `cargo test` and `cargo run` would remove the shadow harness and AST trampoline rewriting. Per-`#[test]` body caching (`executed=1 cached=N`) would complement it. See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques

- **[AST Isolation Gate](ast-isolation-gate.md):** The gate inspects every edit first. Only isolated edits inside a concrete function body trigger a JIT or `dlopen` swap.
- **[Velocity Ratchet](velocity-ratchet.md):** Move hot logic into concrete `*_inner` helpers instead of generics or `#[inline]`. More edits then hot-patch without relinking.
