# Cranelift JIT & `dlopen` Hot-Patching (`carnage test`)

## The Words
- **Relinking:** Combining dozens of `.rlib` files into a new test executable on disk (often 5–30 seconds).
- **`AtomicUsize` trampoline slot:** A global [`AtomicUsize`](https://doc.rust-lang.org/std/sync/atomic/struct.AtomicUsize.html) storing a function's memory address, paired with a 2-line wrapper ("trampoline") that loads that address and calls it.
- **[Cranelift](https://cranelift.dev/):** A fast code generator built for dev iteration speed instead of peak release optimization.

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

2. **What `carnage` compiles once into the warm test harness (3 instructions / 12 bytes on ARM64):**
```rust
// Contiguous slot table (16 slots per 128-byte cache line; 1 linker symbol)
static SLOTS: [AtomicPtr<()>; N] = [AtomicPtr::new(compute_orig as *mut ()), /* ... */];

pub fn compute(x: i64) -> i64 {
    let f: fn(i64) -> i64 = unsafe { std::mem::transmute(SLOTS[0].load(Ordering::Relaxed)) };
    f(x) // compiles to: adrp + ldr + br (tail call, 0 branch, 0 stack frame)
}
```

3. **When you edit `x + 1` to `x + 2` (zero relink):**
```rust
let new_ptr: *mut () = compile_just_compute_to_ram(); // Cranelift JIT or dlopen dylib
SLOTS[0].store(new_ptr, Ordering::Release);           // 1 atomic write swaps all callers
// Re-run tests immediately in the same warm process!
```

## How `carnage` Does It
- Compiles the workspace test harness once with `AtomicUsize` trampoline slots for eligible concrete functions.
- On a body edit, compiles only the edited function via Cranelift JIT (or a tiny `rustc` `dylib` loaded with `dlopen`).
- Swaps the `AtomicUsize` slot and runs the real unit tests in the warm process with zero relinking.

## Measured Impact (This Technique Alone)
- `ladder` (8 crates, live Cranelift JIT): **11.5 s -> 69 ms** (**128x faster**, zero relink)
- Internal Rust workspace (`crates/label`, live Cranelift JIT): **404.9 ms -> 51.5 ms** (**7.9x faster**, zero relink)
- `#[test]`-only edit (`compute_changed_test_filter`): **1,538.9 ms -> 353.7 ms** (**4.3x faster**, 1 run vs 11)

## What's the Catch?
- When `carnage daemon` starts, it does one normal dev build in the background to insert the trampoline slots. Until that finishes, `carnage test` runs normal `cargo test`.
- Only concrete function-body edits can hot-patch in place. Signature, struct-layout, or macro edits fall back to scoped `cargo test`.
- Adds ~1–2 ns per call in dev (0 ns in `--release`), and functions that mutate crate-level `static` globals need shared dylib linkage or fallback.

## What Would Replace This Upstream
Native dev hot-patching inside `cargo test` / `cargo run` (removing the need for `carnage`'s shadow harness and AST trampoline rewriting) plus per-`#[test]` body caching (`executed=1 cached=N`). See [upstream-wishlist.md](../upstream-wishlist.md).

## Interactions With Other Techniques
- **[AST Isolation Gate](ast-isolation-gate.md):** Gates every edit first; only isolated concrete-body edits trigger a JIT/`dlopen` swap.
- **[Velocity Ratchet](velocity-ratchet.md):** Keeping hot logic in concrete `*_inner` functions (instead of generics or `#[inline]`) maximizes the share of edits that hot-patch with zero relinking.
