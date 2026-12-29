# Claim 28: Power-of-2 Bitmask, Batched Channel Sends, and `#[repr(C)]` Field Order

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<fn>::div_in_nested_loop`
- **Hardware physics:** Three portable microarchitectural rules hold on Apple Silicon and x86_64.
  - A `& (cap - 1)` mask or a hoisted reciprocal replaces `/ var` and `% var`. This change avoids a 7 to 14 cycle non-pipelined `UDIV` instruction.
  - Batching 64 items per channel send reduces lock and atomic overhead by 64x.
  - Ordering `#[repr(C)]` fields by descending alignment reduces the struct size from 48 B to 32 B. The compiler already reorders `repr(Rust)` fields automatically.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 28`
