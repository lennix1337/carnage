# Claim 27: 8-Way `[f64; 8]` Accumulator vs Serial IEEE-754 `f64` Sum

- **Pack:** `fast` (`hot`)
- **Hardware physics:** IEEE-754 floating-point addition is non-associative. Because of this rule, LLVM cannot reorder or auto-vectorize `acc += x` in Rust. An 8-lane accumulator over `as_chunks::<8>()` breaks the 3 to 4 cycle FADD latency chain. This layout enables NEON execution on Apple M5 Ultra and AVX-512 execution on Zen 4 (`ser9`).
- **Verification:** `cargo run --release --bin claims_bench -- --filter 27`
