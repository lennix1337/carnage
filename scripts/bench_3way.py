#!/usr/bin/env python3
"""
Repeatable, example-by-example 3-way benchmark:
  Normal Rust (cargo)  vs  Blood (blood 0.0.24)  vs  bloody-rust (brs + brs-driver)

Runs every runnable official example from https://blood-lang.org/ (saved in examples/blood/)
side-by-side with its safe Rust counterpart in examples/src/.

Usage:
  BLOOD_BIN=/path/to/blood python3 scripts/bench_3way.py
"""
import json
import os
import shutil
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BRS = str(ROOT / "target/release/brs")
DRIVER = str(ROOT / "crates/brs-driver/target/release/brs-driver")
BLOOD = os.environ.get("BLOOD_BIN") or shutil.which("blood") or (
    "/Users/stef/.gemini/antigravity-cli/brain/ae87ef2d-9483-44fd-8ade-3d9c27fd31c9/scratch/blood-0.0.24/blood"
)


def run_timed(cmd, cwd, env=None):
    t0 = time.perf_counter_ns()
    p = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True)
    dt = (time.perf_counter_ns() - t0) / 1e6
    if p.returncode != 0:
        raise RuntimeError(
            f"cmd failed ({p.returncode}): {cmd}\nstdout={p.stdout[:600]}\nstderr={p.stderr[:800]}"
        )
    return dt, p.stdout


def bench_blood_example(blood_file: Path, fn_marker: str, n=7):
    tmp = Path(tempfile.mkdtemp(prefix=f"blood3way_{blood_file.stem}_"))
    try:
        orig = blood_file.read_text()
        ns = orig.splitlines()[0].split()[1]
        (tmp / "package.blood").write_text(
            f'Package {{\n    name: "{ns}"\n    version: "0.1.0"\n    entry: "{ns}.main"\n}}\n'
        )
        main_f = tmp / "main.blood"
        main_f.write_text(orig)

        idx = orig.index(fn_marker)
        brace = orig.index("{\n", idx)

        def mut(i):
            main_f.write_text(
                orig[: brace + 1] + f"\n    let _b_iter_{i}: u64 = {i}u64\n" + orig[brace + 1 :]
            )

        # Warmup
        mut(0)
        run_timed([BLOOD, "check"], tmp)
        run_timed([BLOOD, "test"], tmp)

        chk, tst = [], []
        for i in range(1, n + 1):
            mut(i)
            dt, _ = run_timed([BLOOD, "check"], tmp)
            chk.append(dt)
        for i in range(20, 20 + n):
            mut(i)
            dt, _ = run_timed([BLOOD, "test"], tmp)
            tst.append(dt)

        return {
            "blood_check_p50_ms": round(statistics.median(chk), 2),
            "blood_test_p50_ms": round(statistics.median(tst), 2),
        }
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def clean_rustc_args(cap_args):
    out, i = [], 0
    while i < len(cap_args):
        a = cap_args[i]
        if a in ("--out-dir", "-o"):
            i += 2
            continue
        if a == "-C" and i + 1 < len(cap_args) and (
            cap_args[i + 1].startswith("incremental=")
            or cap_args[i + 1].startswith("extra-filename=")
        ):
            i += 2
            continue
        if a.startswith(
            ("--emit=", "--error-format=", "--json=", "-Cincremental=", "-Cextra-filename=")
        ):
            i += 1
            continue
        out.append(a)
        i += 1
    return out


def bench_rust_and_brs_examples(cases, n=7):
    # Prepare nightly capture for brs-driver on `blood-examples`
    cap_dir = ROOT / ".brs/examples_nightly_args"
    shutil.rmtree(cap_dir, ignore_errors=True)
    cap_dir.mkdir(parents=True, exist_ok=True)
    nightly_target = ROOT / "target/nightly_3way"

    nenv = os.environ.copy()
    nenv["RUSTC_WORKSPACE_WRAPPER"] = BRS
    nenv["BRS_CAPTURE_DIR"] = str(cap_dir)
    nenv["CARGO_TARGET_DIR"] = str(nightly_target)
    run_timed(["cargo", "+nightly", "check", "-p", "blood-examples"], ROOT, env=nenv)
    cap = json.loads((cap_dir / "blood_examples.json").read_text())
    drv_args = [cap["rustc"]] + clean_rustc_args(cap["args"]) + [
        "--emit=metadata",
        "-o",
        str(ROOT / ".brs/scratch/libblood_examples_drv.rmeta"),
    ]

    err_log = Path("/tmp/brs_3way_driver_err.log")
    ef = err_log.open("w")
    drv = subprocess.Popen(
        [DRIVER],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=ef,
        text=True,
    )

    def call_drv(target_fn: str, edited_path: Path):
        req = {
            "args": drv_args,
            "env": cap["env"],
            "cwd": cap["cwd"],
            "target_fns": [target_fn],
            "edited_files": [str(edited_path)],
            "stub_siblings": True,
        }
        t0 = time.perf_counter_ns()
        drv.stdin.write(json.dumps(req) + "\n")
        drv.stdin.flush()
        line = drv.stdout.readline()
        return (time.perf_counter_ns() - t0) / 1e6, json.loads(line)

    results = []
    try:
        for case in cases:
            rust_path = ROOT / case["rust_file"]
            orig = rust_path.read_text()
            idx = orig.index(case["rust_fn_marker"])
            brace = orig.index("{", idx)

            def mut(i):
                rust_path.write_text(
                    orig[: brace + 1] + f"\n    let _r_iter_{i} = {i}usize;\n" + orig[brace + 1 :]
                )

            try:
                # 1. Normal Rust: cargo check -p blood-examples & cargo test -p blood-examples --lib
                mut(0)
                run_timed(["cargo", "check", "-p", "blood-examples"], ROOT)
                run_timed(["cargo", "test", "-p", "blood-examples", "--lib"], ROOT)

                cargo_chk, cargo_tst = [], []
                for i in range(1, n + 1):
                    mut(i)
                    dt, _ = run_timed(["cargo", "check", "-p", "blood-examples"], ROOT)
                    cargo_chk.append(dt)
                for i in range(10, 10 + n):
                    mut(i)
                    dt, _ = run_timed(["cargo", "test", "-p", "blood-examples", "--lib"], ROOT)
                    cargo_tst.append(dt)

                # 2. bloody-rust: resident brs-driver targeted check
                mut(0)
                _, r0 = call_drv(case["rust_target_fn"], rust_path)
                assert r0["ok"] and r0["targeted"], (case["name"], r0)

                brs_drv = []
                for i in range(30, 30 + n):
                    mut(i)
                    dt, resp = call_drv(case["rust_target_fn"], rust_path)
                    assert resp["ok"] and resp["targeted"], (case["name"], resp)
                    brs_drv.append(dt)

                # 3. Blood 0.0.24
                blood_res = bench_blood_example(
                    ROOT / case["blood_file"], case["blood_fn_marker"], n=n
                )

                results.append(
                    {
                        "example": case["name"],
                        "rust_cargo_check_p50_ms": round(statistics.median(cargo_chk), 2),
                        "blood_check_p50_ms": blood_res["blood_check_p50_ms"],
                        "brs_driver_check_p50_ms": round(statistics.median(brs_drv), 2),
                        "rust_cargo_test_p50_ms": round(statistics.median(cargo_tst), 2),
                        "blood_test_p50_ms": blood_res["blood_test_p50_ms"],
                    }
                )
            finally:
                rust_path.write_text(orig)
    finally:
        try:
            drv.stdin.write("QUIT\n")
            drv.stdin.flush()
            drv.wait(timeout=3)
        except Exception:
            drv.kill()
        ef.close()

    return results


CASES = [
    {
        "name": "orbit",
        "blood_file": "examples/blood/orbit.blood",
        "blood_fn_marker": "fn describe(",
        "rust_file": "examples/src/orbit.rs",
        "rust_fn_marker": "pub fn describe(",
        "rust_target_fn": "orbit::describe",
    },
    {
        "name": "derive-soa",
        "blood_file": "examples/blood/derive-soa.blood",
        "blood_fn_marker": "fn pack(",
        "rust_file": "examples/src/derive_soa.rs",
        "rust_fn_marker": "pub fn pack(",
        "rust_target_fn": "derive_soa::pack",
    },
    {
        "name": "derive-json",
        "blood_file": "examples/blood/derive-json.blood",
        "blood_fn_marker": "fn record(",
        "rust_file": "examples/src/derive_json.rs",
        "rust_fn_marker": "pub fn record(",
        "rust_target_fn": "derive_json::record",
    },
    {
        "name": "derive-cli",
        "blood_file": "examples/blood/derive-cli.blood",
        "blood_fn_marker": "fn options(",
        "rust_file": "examples/src/derive_cli.rs",
        "rust_fn_marker": "pub fn parse_orbit(",
        "rust_target_fn": "derive_cli::parse_orbit",
    },
    {
        "name": "examples (effects + SIMD)",
        "blood_file": "examples/blood/examples.blood",
        "blood_fn_marker": "fn has_byte(",
        "rust_file": "examples/src/effects_and_simd.rs",
        "rust_fn_marker": "pub fn has_byte(",
        "rust_target_fn": "effects_and_simd::has_byte",
    },
    {
        "name": "concurrency",
        "blood_file": "examples/blood/concurrency.blood",
        "blood_fn_marker": "fn latency_ms(",
        "rust_file": "examples/src/concurrency.rs",
        "rust_fn_marker": "fn latency_ms(",
        "rust_target_fn": "latency_ms",
    },
    {
        "name": "incremental",
        "blood_file": "examples/blood/incremental.blood",
        "blood_fn_marker": "fn price(",
        "rust_file": "examples/src/incremental.rs",
        "rust_fn_marker": "fn price(",
        "rust_target_fn": "incremental::price",
    },
    {
        "name": "refinements",
        "blood_file": "examples/blood/refinements.blood",
        "blood_fn_marker": "fn quarter(",
        "rust_file": "examples/src/refinements.rs",
        "rust_fn_marker": "pub const fn quarter(",
        "rust_target_fn": "refinements::quarter",
    },
]


def main():
    if not Path(BLOOD).is_file():
        raise SystemExit(f"Blood binary not found at {BLOOD}; set BLOOD_BIN=/path/to/blood")
    res = bench_rust_and_brs_examples(CASES, n=5)
    print(json.dumps(res, indent=2))


if __name__ == "__main__":
    main()
