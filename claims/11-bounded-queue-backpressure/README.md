# Claim 11: Bounded Channels Cap Saturation Memory at O(1) vs Unbounded Queue Spikes

- **Tier:** `safe` (Bounded Saturation / TigerStyle)
- **Origin:** TigerStyle explicit queue limits + Blood `scope(max_concurrency)` + SpacetimeDB load spikes
- **Status:** Tracked programmatically in `claims_bench` (`11-bounded-queue-backpressure`)

## Hypothesis
When a producer bursts faster than a consumer, an unbounded channel (`mpsc::channel()`) buffers all in-flight payloads in RAM (`O(N)` memory spike), while a bounded channel (`mpsc::sync_channel(64)`) applies backpressure and caps peak queued items at `O(1)` (`<= 64`).

## Before / After
```rust
// Before: unbounded queue absorbs the full burst in RAM (OOM risk under spikes)
let (tx, rx) = std::sync::mpsc::channel::<[u8; 1024]>();

// After: bounded channel enforces hard O(1) saturation ceiling
let (tx, rx) = std::sync::mpsc::sync_channel::<[u8; 1024]>(64);
```

## Proof Method
1. Runs a burst producer pushing 20,000 × 1 KiB messages (~20 MiB) to a consumer that stalls briefly per batch.
2. Tracks peak in-flight queue depth atomically (`sent - received`) for both unbounded `channel()` and bounded `sync_channel(64)`.
3. Verifies exact message count parity (`20,000` received) and proves bounded peak queue depth stays `<= 64` while unbounded spikes to thousands of messages.

## Falsification Condition (When This Stops Holding)
This claim fails if bounded peak depth ever exceeds `64` (+ 1 in-flight send) or if unbounded queue depth stays below 10x of the bounded cap under burst load.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 11-bounded-queue-backpressure
```
