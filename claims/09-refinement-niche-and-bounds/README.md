# Claim 09: Niche Refinements Halve `Option` Size and Checked Conversions Catch Tag Overflow

- **Tier:** `safe` (Legal State Space & Refinements)
- **Origin:** Blood refinement types ([refinements.rs](../../examples/src/refinements.rs)), StarLift `b3dc17eba`, and SpacetimeDB SATS `u8` tag overflow
- **Status:** `claims_bench` verifies `09-refinement-niche-and-bounds`.

## Hypothesis
Encoding bounded domains as `#[repr(u8)]` niche enums packs `Option<T>` into 1 byte instead of 2 bytes.
This niche layout halves memory footprint and scan traffic.
Checked boundary conversions (`checked_add` and `u8::try_from`) also catch the 256-variant `u8` overflow bug class.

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
1. The test checks at compile time and runtime that `size_of::<Option<Month>>() == 1` versus `size_of::<Option<u8>>() == 2` (2.0x memory density).
2. The test proves that `(255usize + 1) as u8 == 0` silently wraps, while `encode_tag_checked(255)` returns `Err(TagErr::Overflow)`.
3. The benchmark scans 4,000,000 `Option<u8>` elements (8 MB) against 4,000,000 `Option<Month>` elements (4 MB) and verifies parity and scan speedup.

## Falsification Condition
This claim fails if `size_of::<Option<Month>>()` is no longer half of `size_of::<Option<u8>>()`.
This claim also fails if checked tag encoding fails to reject `idx >= 255`.

## Reproduce
```bash
cargo run --release --bin claims_bench -- --filter 09-refinement-niche-and-bounds
```
