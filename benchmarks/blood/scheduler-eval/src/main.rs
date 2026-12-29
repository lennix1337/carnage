//! `scheduler-eval WORKLOAD FLAVOR THREADS [ARG]`: runs one workload once and prints one `RESULT`
//! line. `rt` is Rayon (w1, w2) and Tokio's multi-thread runtime (w3..w8); `std` is
//! `std::thread` with `std::sync` channels and locks.

mod common;
mod w1_compute_scaling;
mod w2_fork_join_micro;
mod w3_mixed_blocking;
mod w4_channel_pingpong_mpmc;
mod w5_server_shards;
mod w6_mutex_storm;
mod w7_preemption_hog;
mod w8_fork_flood;
mod w9_16_brownouts;

fn parse_threads(raw: &str) -> Result<usize, String> {
    let threads = raw
        .parse::<usize>()
        .map_err(|_| format!("invalid thread count: {raw}"))?;
    if threads == 0 || threads > common::MAX_THREADS {
        return Err(format!(
            "threads must be in 1..={}, got {threads}",
            common::MAX_THREADS
        ));
    }
    Ok(threads)
}

fn main() {
    common::now_ns();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    let (workload, flavor, extra) = (arg(0), arg(1), arg(3));
    let rt = match flavor {
        "rt" if cfg!(feature = "rt") => true,
        "std" => false,
        _ => {
            eprintln!(
                "usage: scheduler-eval w1..w16 rt|std THREADS [ARG] (rt needs the `rt` feature)"
            );
            std::process::exit(2);
        }
    };
    let threads = match parse_threads(arg(2)) {
        Ok(t) => t,
        Err(msg) => common::exit_err(2, &msg),
    };
    let runtime = match (rt, workload) {
        (false, _) => "std",
        (true, "w1" | "w2" | "w10") => "rayon",
        (true, _) => "tokio",
    };
    let head = format!("RESULT workload={workload} runtime={runtime} threads={threads}");
    let tail = match workload {
        "w1" => w1_compute_scaling::run(rt, threads, extra == "skewed"),
        "w2" => w2_fork_join_micro::run(rt, threads),
        "w3" => w3_mixed_blocking::run(rt, threads),
        "w4" => w4_channel_pingpong_mpmc::run(rt, threads, extra),
        "w5" => {
            let shards = if extra.is_empty() { threads } else { extra.parse().unwrap_or(0) };
            if shards == 0 { std::process::exit(2); }
            w5_server_shards::run(rt, threads, shards, &head)
        }
        "w6" => w6_mutex_storm::run(rt, threads),
        "w7" => w7_preemption_hog::run(rt, threads),
        "w8" => w8_fork_flood::run(rt, threads),
        "w9" => {
            let n = if extra.is_empty() {
                64
            } else {
                match extra.parse::<u64>() {
                    Ok(v) => v,
                    Err(_) => common::exit_err(2, &format!("invalid w9 request count: {extra}")),
                }
            };
            w9_16_brownouts::w9(rt, threads, n, &head)
        }
        "w10" => w9_16_brownouts::w10(rt, threads, extra.parse().ok().filter(|&v| v > 0).unwrap_or(64)),
        "w11" => w9_16_brownouts::w11(rt, threads, extra.parse().ok().filter(|&v| v > 0).unwrap_or(16)),
        "w12" => {
            let n = if extra.is_empty() {
                8192
            } else {
                match extra.parse::<u64>() {
                    Ok(v) => v,
                    Err(_) => common::exit_err(2, &format!("invalid w12 count: {extra}")),
                }
            };
            w9_16_brownouts::w12(rt, threads, n, 8)
        }
        "w13" => w9_16_brownouts::w13(rt, threads, extra != "nolock", 8),
        "w14" => w9_16_brownouts::w14(rt, threads, 16),
        "w15" => w9_16_brownouts::w15(rt, threads, if extra.is_empty() { "bitrev" } else { extra }, 32),
        "w16" => w9_16_brownouts::w16(rt, threads, extra != "control"),
        _ => std::process::exit(2),
    };
    println!("{head} {tail}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_threads_rejects_zero_overflow_and_excessive_values() {
        assert!(parse_threads("").is_err());
        assert!(parse_threads("0").is_err());
        assert!(parse_threads("1025").is_err());
        assert!(parse_threads("18446744073709551615").is_err());
        assert_eq!(parse_threads("1").unwrap(), 1);
        assert_eq!(parse_threads("1024").unwrap(), 1024);
    }

    #[test]
    fn cli_rejects_usize_max_threads_cleanly_with_exit_code_2() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let output = std::process::Command::new(env!("CARGO"))
            .arg("run")
            .arg("--quiet")
            .arg("--manifest-path")
            .arg(&manifest)
            .args(["--", "w12", "std", "18446744073709551615", "32"])
            .output()
            .expect("spawn scheduler-eval via cargo run");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(2),
            "expected exit code 2, got {:?}; stderr={stderr}",
            output.status
        );
        assert!(
            !stderr.contains("panicked") && !stderr.contains("capacity overflow"),
            "unexpected panic in stderr: {stderr}"
        );
    }
}
