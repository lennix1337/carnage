# Claim 16: The AST Isolation Gate Fails Closed With Zero False-Green Passes Across All 12 Soundness Hazards

- **Tier:** `safe` (Soundness / TCB Invariant)
- **Origin:** `carnage` Soundness Invariant ([docs/soundness.md](../../docs/soundness.md))
- **Status:** Tracked programmatically in `claims_bench` (`16-fail-closed-gate-soundness`)

## Hypothesis
`carnage::gate::evaluate_gate` must never classify a soundness-breaking edit as `BodyOnly`. Across all 12 hazard classes (signature change, visibility change, `fn` → `unsafe fn`, generic `fn`, `#[inline]`, `#[no_mangle]`, `const fn`, `async fn`, `impl Trait` RPIT, `macro_rules!`, nested `impl` in body, and syntax error), the gate must fail closed (`Fallback` or parse `Err`) with **0 false-green passes**, while classifying concrete body edits as `BodyOnly` in sub-millisecond time.

## Proof Method
1. Runs `carnage::gate::fingerprint_source` + `evaluate_gate` on 12 adversarial hazard mutations plus 1 valid concrete body edit.
2. Asserts `0/12` false-green passes (100% fail-closed) and `1/1` isolated concrete hit.
3. Measures gate classification latency (`us/check`) to confirm sub-millisecond overhead.

## Falsification Condition (When This Stops Holding)
This claim fails immediately if **even 1** adversarial soundness edit slips through as `BodyOnly` (false green) or if gate classification exceeds `500 us` per file.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 16-fail-closed-gate-soundness
```
