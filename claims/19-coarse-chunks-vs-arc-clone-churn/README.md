# Claim 19: Coarse Contiguous Work Chunks vs Per-Item `Arc::clone` Churn

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<fn>::arc_clone_in_loop`
- **Hardware physics:** Cloning an `Arc<T>` inside a parallel loop runs atomic `fetch_add`/`fetch_sub` instructions on one shared reference-count cache line across every core. Cloning once per coarse chunk (or borrowing `&T`) eliminates coherence stalls and aligns with VectorWare coarse work chunks.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 19`
