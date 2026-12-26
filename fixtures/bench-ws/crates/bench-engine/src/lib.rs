//! Execution engine built on top of bench-core.

use bench_core::{DefaultScorer, Metrics, Record, Scorer, aggregate, compute_score, format_label};

pub struct Engine {
    records: Vec<Record>,
    scale: i64,
}

impl Engine {
    pub fn new(scale: i64) -> Self {
        Self {
            records: Vec::new(),
            scale,
        }
    }

    pub fn push(&mut self, record: Record) {
        self.records.push(record);
    }

    pub fn evaluate_all(&self) -> Metrics {
        aggregate(&self.records)
    }

    pub fn scored_pairs(&self) -> Vec<(String, i64)> {
        let scorer = DefaultScorer { scale: self.scale };
        self.records
            .iter()
            .map(|r| (format_label(r.id, &r.label), scorer.score_record(r)))
            .collect()
    }

    pub fn quick_score(&self, x: i64, y: i64) -> i64 {
        adjust_score(compute_score(x, y), self.scale)
    }
}

#[inline(never)]
fn adjust_score(raw: i64, scale: i64) -> i64 {
    raw.saturating_mul(scale.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_engine_quick_score() {
        let eng = Engine::new(2);
        assert_eq!(eng.quick_score(10, 5), 82);
    }

    #[test]
    fn test_engine_evaluate() {
        let mut eng = Engine::new(1);
        eng.push(Record {
            id: 1,
            label: "item".into(),
            weight: 10,
            bonus: 5,
        });
        let m = eng.evaluate_all();
        assert_eq!(m.total, 41);
    }
}
