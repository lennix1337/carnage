//! Top-level app library.

use bench_api::handle_request;
use bench_core::Record;

pub fn run_sample() -> String {
    let resp = handle_request(
        vec![
            Record { id: 1, label: "alpha".into(), weight: 10, bonus: 5 },
            Record { id: 2, label: "beta".into(), weight: 20, bonus: 3 },
        ],
        0,
        10,
    );
    format!("{}\n{}", resp.summary, resp.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_run_sample() {
        let out = run_sample();
        assert!(out.contains("count=2 total=108 max=67"));
    }
}
