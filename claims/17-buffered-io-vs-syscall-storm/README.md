# Claim 17: Buffered I/O Eliminates Per-Record Syscall Storms by 10x+

- **Tier:** `fast` (Layer 5 OS/Syscall Floor)
- **Origin:** Physics Floor Layer 5 (1 syscall per batch vs 1 syscall per record)
- **Status:** Tracked programmatically in `claims_bench` (`17-buffered-io-vs-syscall-storm`)

## Hypothesis
Writing small records directly to a `std::fs::File` issues one `write(2)` OS syscall per record (~0.5–2 us kernel crossing each). Wrapping the file in `BufWriter::with_capacity(64 * 1024, file)` coalesces 20,000 writes into a handful of 64 KiB syscalls and runs **10x+ faster** while producing byte-identical output.

## Before / After
```rust
// Before: 20,000 write(2) syscalls -> kernel crossing per record
for line in records {
    file.write_all(line)?;
}

// After: ~8 syscalls via 64 KiB BufWriter -> byte-identical output
let mut w = BufWriter::with_capacity(64 * 1024, file);
for line in records {
    w.write_all(line)?;
}
w.flush()?;
```

## Proof Method
1. Writes 20,000 × 24-byte records (~480 KiB) directly to a temp file (`File::write_all`) vs via `BufWriter::with_capacity(64 * 1024, file)` + `flush()`.
2. Verifies byte-for-byte file equality between both outputs.
3. Measures real wall-clock speedup.

## Falsification Condition (When This Stops Holding)
This claim fails if `BufWriter` is less than 5x faster than unbuffered per-record `File::write_all` on 20,000 small writes.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 17-buffered-io-vs-syscall-storm
```
