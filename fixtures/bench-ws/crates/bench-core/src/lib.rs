//! Core types and scoring primitives for the multi-crate benchmark workspace.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub id: u64,
    pub label: String,
    pub weight: i64,
    pub bonus: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    pub total: i64,
    pub count: usize,
    pub max_val: i64,
}

pub trait Scorer {
    fn score_record(&self, rec: &Record) -> i64;
}

pub struct DefaultScorer {
    pub scale: i64,
}

impl Scorer for DefaultScorer {
    fn score_record(&self, rec: &Record) -> i64 {
        compute_score(rec.weight * self.scale, rec.bonus)
    }
}

/// Public entry point delegating to a private non-opaque body function.
pub fn compute_score(x: i64, y: i64) -> i64 {
    compute_score_inner(x, y)
}

/// Private non-opaque function targeted by 1-line body-only edit benchmarks.
#[inline(never)]
fn compute_score_inner(x: i64, y: i64) -> i64 {
    let base = x.wrapping_mul(3).wrapping_add(y.wrapping_mul(2));
    base.wrapping_add(1)
}

/// Another private function to test multi-function caching and isolation.
#[inline(never)]
fn normalize_weight(raw: i64) -> i64 {
    if raw < 0 {
        0
    } else if raw > 10_000 {
        10_000
    } else {
        raw
    }
}

pub fn aggregate(records: &[Record]) -> Metrics {
    let mut total = 0i64;
    let mut max_val = i64::MIN;
    for rec in records {
        let w = normalize_weight(rec.weight);
        let s = compute_score(w, rec.bonus);
        total = total.wrapping_add(s);
        if s > max_val {
            max_val = s;
        }
    }
    Metrics {
        total,
        count: records.len(),
        max_val: if records.is_empty() { 0 } else { max_val },
    }
}

/// RPIT / impl Trait function: edits here MUST trigger full soundness fallback.
pub fn iter_weights(records: &[Record]) -> impl Iterator<Item = i64> + '_ {
    records.iter().map(|r| r.weight)
}

/// Const fn: edits here MUST trigger full soundness fallback.
pub const fn version_magic() -> u32 {
    0x0001_0001
}

/// Generic fn: edits here MUST trigger full soundness fallback.
pub fn identity_generic<T>(value: T) -> T {
    value
}

/// Macro: edits here MUST trigger full soundness fallback.
#[macro_export]
macro_rules! make_record {
    ($id:expr, $label:expr, $w:expr, $b:expr) => {
        $crate::Record {
            id: $id,
            label: String::from($label),
            weight: $w,
            bonus: $b,
        }
    };
}

pub fn format_label(id: u64, name: &str) -> String {
    format!("{id}:{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_score_basic() {
        assert_eq!(compute_score(10, 5), 41);
    }

    #[test]
    fn test_aggregate_records() {
        let recs = vec![
            make_record!(1, "a", 10, 5),
            make_record!(2, "b", 20, 0),
        ];
        let m = aggregate(&recs);
        assert_eq!(m.count, 2);
        assert_eq!(m.total, 41 + 61);
        assert_eq!(m.max_val, 61);
    }

    #[test]
    fn test_format_label_unrelated() {
        assert_eq!(format_label(7, "alpha"), "7:alpha");
    }

    #[test]
    fn test_const_and_rpit() {
        assert_eq!(version_magic(), 0x0001_0001);
        let recs = vec![make_record!(1, "x", 4, 2)];
        let ws: Vec<i64> = iter_weights(&recs).collect();
        assert_eq!(ws, vec![4]);
        assert_eq!(identity_generic(42), 42);
    }
}
