# ratatui/ratatui (`ratatui-core`, 45 crates)

Warm 1-line `fn` body edit inside `ratatui-core/src/backend/test.rs` (44 downstream crates skipped):

- **Baseline (`cargo check --workspace`):** `1,195.90 ms` (p50)
- **`carnage` (stable daemon):** **`177.82 ms`** (p50, **6.7x**)

## Run & Verify

```bash
cargo run --release --bin oss_bench -- ratatui
```

Runs `cargo check --workspace` vs `carnage check`, injects a real type error to verify `carnage` rejects it, and asserts `carnage` is faster.
