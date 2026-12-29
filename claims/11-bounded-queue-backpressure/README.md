# Claim 11: Bounded Channels Cap Saturation Memory at O(1) vs Unbounded Queue Spikes

- **Tier:** `safe` (Bounded Saturation / TigerStyle)
- **Origin:** TigerStyle explicit queue limits, Blood `scope(max_concurrency)`, and SpacetimeDB load spikes
- **Status:** `claims_bench` verifies `11-bounded-queue-backpressure`.

## Hypothesis
When a producer bursts faster than a consumer, an unbounded channel (`mpsc::channel()`) buffers all in-flight payloads in RAM (`O(N)` memory spike).
A bounded channel (`mpsc::sync_channel(64)`) applies backpressure and caps peak queued items at `O(1)` (`<= 64`).

## Before / After
```rust
// Before: unbounded queue absorbs the full burst in RAM (OOM risk under spikes)
let (tx, rx) = std::sync::mpsc::channel::<[u8; 1024]>();

// After: bounded channel enforces hard O(1) saturation ceiling
let (tx, rx) = std::sync::mpsc::sync_channel::<[u8; 1024]>(64);
```

## Proof Method
1. A burst producer pushes 20,000 messages of 1 KiB each (~20 MiB) to a consumer that stalls briefly per batch.
2. The benchmark tracks peak in-flight queue depth atomically (`sent - received`) for both `channel()` and `sync_channel(64)`.
3. The test verifies exact message count parity (`20,000` received).
4. The test confirms that bounded peak queue depth remains `<= 64` while unbounded depth spikes to thousands of messages.

## Falsification Condition
This claim fails if bounded peak depth exceeds `64` (+ 1 in-flight send).
This claim also fails if unbounded queue depth is less than 10x the bounded cap under burst load.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 11-bounded-queue-backpressure
```
