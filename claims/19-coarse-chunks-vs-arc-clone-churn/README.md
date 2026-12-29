# Claim 19: Coarse Contiguous Work Chunks vs Per-Item `Arc::clone` Churn

- **Pack:** `fast` (`hot`)
- **Rule:** `hot <file>::<fn>::arc_clone_in_loop`
- **Hardware physics:** Cloning an `Arc<T>` inside a parallel loop runs atomic `fetch_add` and `fetch_sub` instructions on every item. Every core modifies the same shared reference-count cache line. Cloning once per coarse chunk or borrowing `&T` eliminates these coherence stalls. This pattern matches the VectorWare coarse work-chunk model.
- **Verification:** `cargo run --release --bin claims_bench -- --filter 19`
