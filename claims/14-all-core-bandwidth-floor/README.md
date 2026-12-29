# Claim 14: Single-Core Rust Leaves >85% of Multi-Die Unified Memory Bandwidth Idle

- **Tier:** `fast` (Apple Silicon Multi-Core Physics Floor)
- **Origin:** Apple M5 Ultra unified memory fabric (`~1.2 TB/s` total DRAM, `~800 GB/s` all-CPU, `~66–100 GB/s` 1-core)
- **Status:** Tracked programmatically in `claims_bench` (`14-all-core-bandwidth-floor`)

## Hypothesis
A single CPU core saturates its own load/store queue and cluster fabric port around `~70–100 GB/s` on Apple Silicon — leaving most of the machine's unified memory bandwidth idle. Sharding read-heavy scans across all CPU cores with first-touch memory allocation unlocks **8x–12x** higher memory bandwidth (`~700–800 GB/s` on 30-core M5 Ultra), with the final `~400 GB/s` up to `> 1 TB/s` reachable only via GPU/Metal compute.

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
1. Runs barrier-synchronized, first-touch streaming reads (`64 MiB` per core on all available cores vs `64 MiB` on 1 core) with 4-way `u128` accumulators.
2. Verifies exact checksum parity per shard.
3. Measures 1-core vs all-core throughput in `GB/s` (SI) and records both in `HostFloor`.

## Falsification Condition (When This Stops Holding)
This claim fails on multi-core hosts (`>= 8` cores) if all-core streaming read bandwidth is less than 3x of 1-core bandwidth, or on single-core hosts where no additional cores exist.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 14-all-core-bandwidth-floor
```
