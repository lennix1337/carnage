//! API layer combining bench-query and bench-render.

use bench_core::Record;
use bench_query::{QueryPlan, build_default_engine};
use bench_render::{render_rows, render_summary};

pub struct ApiResponse {
    pub summary: String,
    pub body: String,
}

pub fn handle_request(records: Vec<Record>, min_score: i64, limit: usize) -> ApiResponse {
    let engine = build_default_engine(records);
    let plan = QueryPlan { min_score, limit };
    let rows = plan.execute(&engine);
    ApiResponse {
        summary: render_summary(&engine),
        body: render_rows(&rows),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_handle_request() {
        let resp = handle_request(
            vec![Record { id: 1, label: "a".into(), weight: 10, bonus: 5 }],
            10,
            10,
        );
        assert_eq!(resp.summary, "count=1 total=41 max=41");
        assert_eq!(resp.body, "1:a=41\n");
    }
}
