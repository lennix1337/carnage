# Claim 31: 4-Pass 8-Bit LSD Radix Sort vs `slice::sort_unstable`

- **Scope:** `general`
- **Hardware physics:** Comparison sorting (`sort_unstable`) runs in `O(N log N)` with data-dependent branches. On large integer keys (`1M u32`), a 4-pass 8-bit LSD radix sort runs in linear `O(N)` with zero key-comparison branch mispredictions and fits its 256-entry count histogram in 2 KiB of L1d cache.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 31`
