# Claim 14: Single-Core Rust Leaves >85% of Multi-Die Unified Memory Bandwidth Idle

- **Tier:** `fast` (Apple Silicon Multi-Core Physics Floor)
- **Origin:** Apple M5 Ultra unified memory fabric (`~1.2 TB/s` total DRAM, `~800 GB/s` all-CPU, `~66–100 GB/s` 1-core)
- **Status:** `claims_bench` tracks this claim programmatically as `14-all-core-bandwidth-floor`.

## Hypothesis
On Apple Silicon, a single CPU core saturates its load/store queue and cluster fabric port at `~70–100 GB/s`. This single-core cap leaves most of the unified memory bandwidth idle. Sharding read-heavy scans across all CPU cores with first-touch allocation reaches **8x–12x** higher memory bandwidth (`~700–800 GB/s` on a 30-core M5 Ultra). Only GPU/Metal compute adds the final `~400 GB/s` to reach `> 1 TB/s`.

## Before / After
```rust
// Before: 1 thread scans the full working set -> capped by 1-core fabric port (~70 GB/s)
let sum = scan_chunked(&buf);

// After: shard across all cores with first-touch slices -> saturates CPU fabric (~800 GB/s)
thread::scope(|s| {
    for shard in &shards {
        s.spawn(move || scan_chunked(shard));
    }
});
```

## Proof Method
1. The benchmark runs barrier-synchronized, first-touch streaming reads with 4-way `u128` accumulators.
2. The benchmark compares `64 MiB` per core across all available cores against `64 MiB` on 1 core.
3. The test verifies exact checksum parity for each shard.
4. The benchmark measures 1-core and all-core throughput in `GB/s` (SI).
5. The harness records both throughput values in `HostFloor`.

## Falsification Condition (When This Claim Fails)
On multi-core hosts (`>= 8` cores), this claim fails if all-core streaming read bandwidth is less than 3x the 1-core bandwidth. This claim also fails on single-core hosts because no additional cores exist.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 14-all-core-bandwidth-floor
```
