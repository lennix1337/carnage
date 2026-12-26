#!/usr/bin/env python3
"""Repeatable T0 vs T1 vs T2 vs T3 benchmark and soundness verification for bloody-rust (brs)."""
import json
import os
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BRS = str(ROOT / "target/release/brs")
WS = ROOT / "fixtures/bench-ws"
CORE_LIB = WS / "crates/bench-core/src/lib.rs"
ORIG = CORE_LIB.read_text()
MARKER = "    base.wrapping_add(1)\n"
assert MARKER in ORIG, "marker missing in bench-core/src/lib.rs"


def mutate_body(i: int):
    # Semantically identical (= +1), distinct tokens every edit.
    k = (i % 97) + 1
    CORE_LIB.write_text(
        ORIG.replace(MARKER, f"    base.wrapping_add({k + 1}).wrapping_sub({k})\n", 1)
    )


def restore():
    CORE_LIB.write_text(ORIG)


def dir_size_bytes(p: Path) -> int:
    total = 0
    if not p.exists():
        return 0
    for root, _, files in os.walk(p):
        for f in files:
            try:
                total += os.path.getsize(os.path.join(root, f))
            except OSError:
                pass
    return total


def pct(vals, p):
    s = sorted(vals)
    idx = min(len(s) - 1, int(round((p / 100.0) * (len(s) - 1))))
    return s[idx]


def run_timed(cmd, cwd=WS):
    t0 = time.perf_counter_ns()
    p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    dt_ms = (time.perf_counter_ns() - t0) / 1e6
    if p.returncode != 0:
        raise RuntimeError(f"cmd failed ({p.returncode}): {cmd}\nstdout={p.stdout}\nstderr={p.stderr}")
    return dt_ms, p.stdout, p.stderr


def bench_t0(n=7):
    results = {}
    for name, cmd in [
        ("t0_cargo_check_ws", ["cargo", "check", "--workspace"]),
        ("t0_cargo_test_lib_ws", ["cargo", "test", "--workspace", "--lib"]),
        ("t0_cargo_test_full_ws", ["cargo", "test", "--workspace"]),
    ]:
        mutate_body(0)
        run_timed(cmd)
        sz0 = dir_size_bytes(WS / "target")
        times = []
        for i in range(1, n + 1):
            mutate_body(i)
            dt, _, _ = run_timed(cmd)
            times.append(dt)
        sz1 = dir_size_bytes(WS / "target")
        results[name] = {
            "n": n,
            "p50_ms": round(statistics.median(times), 2),
            "p95_ms": round(pct(times, 95), 2),
            "min_ms": round(min(times), 2),
            "disk_delta_kb_per_edit": round((sz1 - sz0) / 1024.0 / n, 2),
        }
    return results


def bench_t1(n=11):
    # Ensure daemon is stopped
    subprocess.run([BRS, "stop", "-w", str(WS)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    restore()
    run_timed([BRS, "check", "-w", str(WS)])
    sz0 = dir_size_bytes(WS / ".brs") + dir_size_bytes(WS / "target")
    times, gate_ts, rustc_ts = [], [], []
    for i in range(1, n + 1):
        mutate_body(i)
        dt, out, _ = run_timed([BRS, "check", "-w", str(WS), "--json"])
        rep = json.loads(out)
        assert rep["mode"] == "body-only" and rep["ok"], rep
        times.append(dt)
        gate_ts.append(rep["gate_ms"])
        rustc_ts.append(rep["rustc_ms"])
    sz1 = dir_size_bytes(WS / ".brs") + dir_size_bytes(WS / "target")
    return {
        "n": n,
        "p50_ms": round(statistics.median(times), 2),
        "p95_ms": round(pct(times, 95), 2),
        "gate_p50_ms": round(statistics.median(gate_ts), 2),
        "rustc_p50_ms": round(statistics.median(rustc_ts), 2),
        "disk_delta_kb_per_edit": round((sz1 - sz0) / 1024.0 / n, 2),
    }


def start_daemon():
    subprocess.run([BRS, "stop", "-w", str(WS)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    restore()
    proc = subprocess.Popen(
        [BRS, "daemon", "-w", str(WS)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    sock = WS / ".brs/daemon.sock"
    deadline = time.time() + 30.0
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"daemon exited early: {proc.stderr.read()}")
        if sock.exists():
            p = subprocess.run([BRS, "status", "-w", str(WS), "--json"], capture_output=True, text=True)
            if p.returncode == 0 and p.stdout.strip().startswith("{"):
                return proc, json.loads(p.stdout)
        time.sleep(0.05)
    proc.kill()
    raise RuntimeError("daemon failed to become ready within 30s")


def bench_t2_t3(n=15):
    proc, init_status = start_daemon()
    try:
        assert init_status["hot_runner_ready"] is True, f"hot_runner not ready: {init_status}"

        # T2 warm daemon check
        check_times, check_gate, check_rustc = [], [], []
        for i in range(1, n + 1):
            mutate_body(i)
            dt, out, _ = run_timed([BRS, "check", "-w", str(WS), "--json"])
            rep = json.loads(out)
            assert rep["mode"] == "daemon-body-only" and rep["ok"], rep
            check_times.append(dt)
            check_gate.append(rep["gate_ms"])
            check_rustc.append(rep["rustc_ms"])

        # T2+T3 warm daemon test (cache misses: distinct edits)
        sz0 = dir_size_bytes(WS / ".brs") + dir_size_bytes(WS / "target")
        test_times, t_gate, t_rustc, t_clif, t_patch, t_run = [], [], [], [], [], []
        tests_run_cnt, tests_skip_cnt = 0, 0
        t_wall_start = time.perf_counter()
        for i in range(101, 101 + n):
            mutate_body(i)
            dt, out, _ = run_timed([BRS, "test", "-w", str(WS), "--json"])
            rep = json.loads(out)
            assert rep["mode"] == "daemon-hot-patch" and rep["ok"], rep
            test_times.append(dt)
            t_gate.append(rep["gate_ms"])
            t_rustc.append(rep["rustc_ms"])
            t_clif.append(rep["cranelift_ms"])
            t_patch.append(rep["patch_ms"])
            t_run.append(rep["run_ms"])
            tests_run_cnt = len(rep["tests_run"])
            tests_skip_cnt = len(rep["tests_skipped"])
        throughput_eps = n / (time.perf_counter() - t_wall_start)
        sz1 = dir_size_bytes(WS / ".brs") + dir_size_bytes(WS / "target")

        # T2 Cranelift cache-hit test (revisit edits 101..105)
        hit_clif = []
        for i in range(101, 106):
            mutate_body(i)
            _, out, _ = run_timed([BRS, "test", "-w", str(WS), "--json"])
            rep = json.loads(out)
            assert rep["mode"] == "daemon-hot-patch" and rep["ok"], rep
            hit_clif.append(rep["cranelift_ms"])

        # Soundness matrix (zero false-green!)
        soundness = {}

        # 1. Real assertion failure via patched AArch64 code!
        CORE_LIB.write_text(ORIG.replace(MARKER, "    base.wrapping_add(99)\n", 1))
        p_fail = subprocess.run([BRS, "test", "-w", str(WS), "--json"], capture_output=True, text=True)
        rep_fail = json.loads(p_fail.stdout)
        assert p_fail.returncode != 0 and rep_fail["ok"] is False and len(rep_fail["tests_failed"]) == 8, rep_fail
        soundness["logic_bug_caught_by_hot_runner"] = len(rep_fail["tests_failed"])

        # 2. Type error caught by rustc!
        CORE_LIB.write_text(ORIG.replace(MARKER, "    \"bad_type\"\n", 1))
        p_type = subprocess.run([BRS, "test", "-w", str(WS), "--json"], capture_output=True, text=True)
        rep_type = json.loads(p_type.stdout)
        assert p_type.returncode != 0 and rep_type["ok"] is False and "mismatched types" in rep_type["stderr"], rep_type
        soundness["type_error_caught_by_rustc"] = True

        # Restore clean state
        restore()
        run_timed([BRS, "test", "-w", str(WS), "--json"])

        # 3. Interface / RPIT / const / pub / macro edits MUST trigger fallback-full-test
        for label, old, new in [
            ("pub_fn_edit", "compute_score_inner(x, y)", "compute_score_inner(x, y) + 0"),
            ("rpit_edit", "records.iter().map(|r| r.weight)", "records.iter().map(|r| r.weight + 0)"),
            ("const_fn_edit", "0x0001_0001", "0x0001_0001 + 0"),
            ("macro_edit", "weight: $w,", "weight: ($w),"),
        ]:
            CORE_LIB.write_text(ORIG.replace(old, new, 1))
            _, out_fb, _ = run_timed([BRS, "test", "-w", str(WS), "--json"])
            rep_fb = json.loads(out_fb)
            assert rep_fb["mode"] == "fallback-full-test" and rep_fb["ok"], (label, rep_fb)
            soundness[f"fallback_{label}"] = True
            restore()
            run_timed([BRS, "test", "-w", str(WS), "--json"])

        _, st_out, _ = run_timed([BRS, "status", "-w", str(WS), "--json"])
        final_status = json.loads(st_out)

        return {
            "t2_daemon_check": {
                "n": n,
                "p50_ms": round(statistics.median(check_times), 2),
                "p95_ms": round(pct(check_times, 95), 2),
                "gate_p50_ms": round(statistics.median(check_gate), 2),
                "rustc_p50_ms": round(statistics.median(check_rustc), 2),
            },
            "t3_daemon_hot_patch_test": {
                "n": n,
                "p50_ms": round(statistics.median(test_times), 2),
                "p95_ms": round(pct(test_times, 95), 2),
                "min_ms": round(min(test_times), 2),
                "gate_p50_ms": round(statistics.median(t_gate), 3),
                "rustc_p50_ms": round(statistics.median(t_rustc), 2),
                "cranelift_miss_p50_ms": round(statistics.median(t_clif), 3),
                "cranelift_hit_p50_ms": round(statistics.median(hit_clif), 3),
                "patch_p50_ms": round(statistics.median(t_patch), 4),
                "run_tests_p50_ms": round(statistics.median(t_run), 3),
                "tests_run": tests_run_cnt,
                "tests_skipped": tests_skip_cnt,
                "throughput_edits_per_sec": round(throughput_eps, 2),
                "disk_delta_kb_per_edit": round((sz1 - sz0) / 1024.0 / n, 2),
            },
            "daemon_status": final_status,
            "soundness": soundness,
        }
    finally:
        restore()
        subprocess.run([BRS, "stop", "-w", str(WS)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        proc.wait(timeout=5)


def main():
    try:
        out = {
            "t0": bench_t0(n=7),
            "t1_standalone_check": bench_t1(n=11),
            "t2_t3": bench_t2_t3(n=15),
        }
        print(json.dumps(out, indent=2))
    finally:
        restore()


if __name__ == "__main__":
    main()
