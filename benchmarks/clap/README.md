# clap-rs/clap (`clap_lex`, 8 crates)

Warm 1-line `fn` body edit inside `clap_lex/src/lib.rs` (6 downstream crates skipped):

- **Baseline (`cargo check --workspace`):** `420.29 ms` (p50)
- **`brs` (stable daemon):** **`44.96 ms`** (p50, **9.4x**)

## Run & Verify

```bash
cargo run --release --bin oss_bench -- clap
```

Runs `cargo check --workspace` vs `brs check`, injects a real type error to verify `brs` rejects it, and asserts `brs` is faster.
