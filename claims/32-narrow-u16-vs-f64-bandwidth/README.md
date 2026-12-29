# Claim 32: Narrow `u16` Arrays vs `f64` on Bandwidth-Bound Scans

- **Scope:** `simd-and-gpu`
- **Hardware physics:** Storing 14-bit sensor samples, scores, or indices in `f64` (8 bytes) instead of `u16` (2 bytes) multiplies DRAM traffic by 4x. This wider format also quarters SIMD lane throughput on NEON, Zen 4 AVX-512, and Metal GPU warps.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 32`
