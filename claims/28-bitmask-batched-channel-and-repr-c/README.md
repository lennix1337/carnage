# Claim 28: Power-of-2 Bitmask, Batched Channel Sends, and `#[repr(C)]` Field Order

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<fn>::div_in_nested_loop`
- **Hardware physics:** Three portable microarchitectural rules that hold on Apple Silicon and x86_64: (1) `& (cap - 1)` or hoisted reciprocals replace 7 to 14 cycle non-pipelined `UDIV` from `/ var` and `% var`; (2) batching 64 items per channel send cuts lock/atomic overhead by 64x; (3) ordering `#[repr(C)]` fields by descending alignment cuts struct size from 48 B to 32 B (`repr(Rust)` already reorders automatically).
- **Verification:** `cargo run --release --bin claims_bench -- --filter 28`
