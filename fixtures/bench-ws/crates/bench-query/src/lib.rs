//! Query planner built on bench-core and bench-engine.

use bench_core::Record;
use bench_engine::Engine;

pub struct QueryPlan {
    pub min_score: i64,
    pub limit: usize,
}

impl QueryPlan {
    pub fn execute(&self, engine: &Engine) -> Vec<(String, i64)> {
        let mut pairs: Vec<(String, i64)> = engine
            .scored_pairs()
            .into_iter()
            .filter(|(_, s)| *s >= self.min_score)
            .collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1));
        pairs.truncate(self.limit);
        pairs
    }
}

pub fn build_default_engine(items: Vec<Record>) -> Engine {
    let mut eng = Engine::new(1);
    for rec in items {
        eng.push(rec);
    }
    eng
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_plan_filters() {
        let eng = build_default_engine(vec![
            Record { id: 1, label: "low".into(), weight: 1, bonus: 1 },
            Record { id: 2, label: "high".into(), weight: 10, bonus: 5 },
        ]);
        let plan = QueryPlan { min_score: 20, limit: 5 };
        let res = plan.execute(&eng);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].1, 41);
    }
}
