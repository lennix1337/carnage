# Cranelift JIT & `dlopen` Hot-Patching (`carnage test`)

## The Words
- **Relinking:** Combining dozens of `.rlib` files into a new test executable on disk (often 5–30 seconds).
- **`AtomicUsize` trampoline slot:** A global `AtomicUsize` storing a function's memory address, paired with a 2-line wrapper ("trampoline") that loads that address and calls it.
- **Cranelift:** A fast code generator built for dev iteration speed instead of peak release optimization.

## The Mental Model
Do not relink a 100 MB test binary to test a 1-line function edit. Compile only the edited function and swap its pointer in RAM.

## Why an `AtomicUsize` Trampoline Slot?
- **No machine-code patching:** Overwriting executable bytes in place breaks macOS AMFI code signing (`SIGKILL`), ASLR, and stack-unwind tables (`catch_unwind`).
- **Thread-safe & OS-legal:** Swapping one `AtomicUsize` (`Release` on write, `Acquire` on call) is a normal memory write that works cleanly with both Cranelift JIT and `dlopen` `dylib`s.
- **Tiny cost:** Adds ~1–2 ns per call in dev, and **0 ns** in `--release` (trampolines are never generated for release builds).

### Literally How It Works (Code Example)

1. **Your original function:**
```rust
pub fn compute(x: i64) -> i64 {
    x + 1
}
```

2. **What `carnage` compiles once into the warm test harness:**
```rust
static COMPUTE_SLOT: AtomicUsize = AtomicUsize::new(0);

pub fn compute(x: i64) -> i64 {
    let ptr = COMPUTE_SLOT.load(Ordering::Acquire);
    if ptr != 0 {
        let patched: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(ptr) };
        return patched(x);
    }
    x + 1
}
```

3. **When you edit `x + 1` to `x + 2` (zero relink):**
```rust
let new_addr: usize = compile_just_compute_to_ram(); // Cranelift JIT or dlopen dylib
COMPUTE_SLOT.store(new_addr, Ordering::Release);     // 1 atomic write swaps all callers
// Re-run tests immediately in the same warm process!
```

## How `carnage` Does It
- Compiles the workspace test harness once with `AtomicUsize` trampoline slots for eligible concrete functions.
- On a body edit, compiles only the edited function via Cranelift JIT (or a tiny `rustc` `dylib` loaded with `dlopen`).
- Swaps the `AtomicUsize` slot and runs the real unit tests in the warm process with zero relinking.

## Measured Impact
- `ladder` (8 crates, hot-patched JIT): **11.5 s -> 69 ms** (**128x faster**, zero relink)
- Internal Rust workspace (17 crates, scoped `test -p`): **35.6 s -> 2.0 s** (**18x faster**, 4 vs 941 tests)
- `#[test]`-only edit (`compute_changed_test_filter`): runs only the edited `#[test]` function.

## What's the Catch?
- First warm-up compiles the instrumented test harness once before hot-patching is active.
- Only concrete function-body edits can hot-patch in place. Signature, struct-layout, or macro edits fall back to scoped `cargo test`.
- Adds ~1–2 ns per call in dev (0 ns in `--release`), and functions that mutate crate-level `static` globals need shared dylib linkage or fallback.

## What Would Replace This Upstream
Built-in dev hot-patching in `cargo test` / `cargo run` (Cranelift JIT or `dlopen` trampoline) plus per-`#[test]` body caching (`executed=1 cached=N`). See [upstream-wishlist.md](../upstream-wishlist.md).
