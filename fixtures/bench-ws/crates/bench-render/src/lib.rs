//! Output renderer built on bench-core and bench-engine.

use bench_core::Metrics;
use bench_engine::Engine;

pub fn render_summary(engine: &Engine) -> String {
    let m = engine.evaluate_all();
    format_metrics(&m)
}

#[inline(never)]
fn format_metrics(m: &Metrics) -> String {
    format!("count={} total={} max={}", m.count, m.total, m.max_val)
}

pub fn render_rows(rows: &[(String, i64)]) -> String {
    let mut out = String::new();
    for (name, score) in rows {
        out.push_str(name);
        out.push('=');
        out.push_str(&score.to_string());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bench_core::Record;

    #[test]
    fn test_render_summary() {
        let mut eng = Engine::new(1);
        eng.push(Record { id: 1, label: "a".into(), weight: 10, bonus: 5 });
        assert_eq!(render_summary(&eng), "count=1 total=41 max=41");
    }

    #[test]
    fn test_render_rows_unrelated() {
        let out = render_rows(&[("k".into(), 9)]);
        assert_eq!(out, "k=9\n");
    }
}
