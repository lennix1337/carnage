# Claim 09: Niche Refinements Halve `Option` Size and Checked Conversions Catch Tag Overflow

- **Tier:** `safe` (Legal State Space & Refinements)
- **Origin:** Blood refinement types ([refinements.rs](../../examples/src/refinements.rs)) + StarLift `b3dc17eba` & SpacetimeDB SATS `u8` tag overflow
- **Status:** Tracked programmatically in `claims_bench` (`09-refinement-niche-and-bounds`)

## Hypothesis
Encoding bounded domains as `#[repr(u8)]` niche enums packs `Option<T>` into 1 byte instead of 2 bytes (halving memory footprint and scan traffic), and using checked boundary conversions (`checked_add` + `u8::try_from`) catches the 256-variant `u8` overflow bug class cleanly.

## Before / After
```rust
// Before: Option<u8> is 2 bytes; `(idx + 1) as u8` silently wraps 255 -> 0
let raw: Vec<Option<u8>>;
let tag = (idx + 1) as u8; // BUG at idx = 255!

// After: Option<Month> is 1 byte (niche); checked boundary returns Err(Overflow)
let refined: Vec<Option<Month>>;
let tag = u8::try_from(idx.checked_add(1).ok_or(TagErr::Overflow)?).map_err(|_| TagErr::Overflow)?;
```

## Proof Method
1. Statically and at runtime verifies `size_of::<Option<Month>>() == 1` vs `size_of::<Option<u8>>() == 2` (2.0x memory density).
2. Proves `(255usize + 1) as u8 == 0` (silent wrap bug) while `encode_tag_checked(255)` returns `Err(TagErr::Overflow)`.
3. Benchmarks scanning 4,000,000 `Option<u8>` (8 MB) vs 4,000,000 `Option<Month>` (4 MB) elements and confirms parity + scan speedup.

## Falsification Condition (When This Stops Holding)
This claim fails if `size_of::<Option<Month>>()` stops being half of `size_of::<Option<u8>>()`, or if checked tag encoding fails to reject `idx >= 255`.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 09-refinement-niche-and-bounds
```
