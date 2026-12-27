use std::process::{Command, ExitCode};

const EXPECTED_KEYS: &[&str] = &[
    "simd_50mb_ms=",
    "throughput_gb_s=",
    "airlock_model_check_us=",
    "property_shrink_us=",
    "concurrency_4_scenarios_ns=",
    "soa_1m_pack_ms=",
];

fn extract_positive_f64(output: &str, key: &str) -> Result<f64, String> {
    for token in output.split_whitespace() {
        if let Some(raw) = token.strip_prefix(key) {
            let value = raw
                .parse::<f64>()
                .map_err(|e| format!("invalid float for {key}{raw}: {e}"))?;
            if value.is_finite() && value > 0.0 {
                return Ok(value);
            }
            return Err(format!("expected positive finite value for {key}, got {value}"));
        }
    }
    Err(format!("missing metric key: {key}"))
}

fn main() -> ExitCode {
    let output = match Command::new("cargo")
        .args(["run", "--release", "--bin", "blood_bench"])
        .output()
    {
        Ok(out) => out,
        Err(err) => {
            eprintln!("failed to run cargo: {err}");
            return ExitCode::FAILURE;
        }
    };

    if !output.status.success() {
        eprintln!(
            "blood_bench failed with status {}:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        return ExitCode::FAILURE;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");

    for key in EXPECTED_KEYS {
        if let Err(err) = extract_positive_f64(&stdout, key) {
            eprintln!("verification failed: {err}");
            return ExitCode::FAILURE;
        }
    }

    ExitCode::SUCCESS
}
