# Claim 17: Buffered I/O Eliminates Per-Record Syscall Storms by 10x+

- **Tier:** `fast` (Layer 5 OS/Syscall Floor)
- **Origin:** Physics Floor Layer 5 (1 syscall per batch vs 1 syscall per record)
- **Status:** `claims_bench` tracks this claim programmatically as `17-buffered-io-vs-syscall-storm`.

## Hypothesis
Writing small records directly to a `std::fs::File` issues one `write(2)` OS syscall per record. Each kernel crossing costs `~0.5–2 us`. Wrapping the file in `BufWriter::with_capacity(64 * 1024, file)` coalesces 20,000 writes into about 8 syscalls of 64 KiB each. The buffered writer runs **10x+ faster**. Both writers produce byte-identical output.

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
1. The benchmark writes 20,000 × 24-byte records (~480 KiB) directly to a temporary file with `File::write_all`.
2. The benchmark writes the same records through `BufWriter::with_capacity(64 * 1024, file)` and calls `flush()`.
3. The test verifies byte-for-byte equality between the two output files.
4. The benchmark measures the wall-clock speedup.

## Falsification Condition (When This Claim Fails)
This claim fails if `BufWriter` is less than 5x faster than unbuffered per-record `File::write_all` on 20,000 small writes.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 17-buffered-io-vs-syscall-storm
```
