# Claim 16: The AST Isolation Gate Fails Closed With Zero False-Green Passes Across All 12 Soundness Hazards

- **Tier:** `safe` (Soundness / TCB Invariant)
- **Origin:** `carnage` Soundness Invariant ([docs/soundness.md](../../docs/soundness.md))
- **Status:** `claims_bench` tracks this claim programmatically as `16-fail-closed-gate-soundness`.

## Hypothesis
The `carnage::gate::evaluate_gate` function must never classify a soundness-breaking edit as `BodyOnly`. The gate must fail closed (`Fallback` or parse `Err`) with **0 false-green passes** across all 12 hazard classes:
- signature change
- visibility change
- `fn` → `unsafe fn`
- generic `fn`
- `#[inline]`
- `#[no_mangle]`
- `const fn`
- `async fn`
- `impl Trait` RPIT
- `macro_rules!`
- nested `impl` in body
- syntax error

The gate must classify concrete body edits as `BodyOnly` in sub-millisecond time.

## Proof Method
1. The benchmark runs `carnage::gate::fingerprint_source` and `evaluate_gate` on 12 adversarial hazard mutations and 1 valid concrete body edit.
2. The test asserts `0/12` false-green passes (100% fail-closed) and `1/1` isolated concrete hit.
3. The benchmark measures the gate classification latency (`us/check`) to verify sub-millisecond overhead.

## Falsification Condition (When This Claim Fails)
This claim fails immediately if **even 1** adversarial soundness edit passes as `BodyOnly` (a false green). This claim also fails if the gate classification exceeds `500 us` per file.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 16-fail-closed-gate-soundness
```
