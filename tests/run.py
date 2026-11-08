#!/usr/bin/env python3
"""Run every DOMO Python test, several tests at a time.

Usage:
    python tests/run.py                # all tests, parallel
    python tests/run.py stall          # tests whose filename contains "stall"
    python tests/run.py -j 1           # force serial execution
    python tests/run.py stall -j 8     # combine filter and parallelism

Each test owns a random port and a unique temp root, so tests can run
concurrently. The server binary is built once up front, otherwise every worker
would queue on cargo's build lock. Timing-sensitive tests (stall, timeout,
usage limit) are flakier under load, so keep -j modest (4-8) on a laptop;
DOMO_TEST_JOBS sets the default.
"""

import argparse
import os
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
DEFAULT_JOBS = max(1, min(4, os.cpu_count() or 1))


def run_test(test, env, stream):
    start = time.monotonic()
    result = subprocess.run(
        [sys.executable, str(test)],
        cwd=str(ROOT),
        env=env,
        stdout=None if stream else subprocess.PIPE,
        stderr=None if stream else subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    return test.name, result.returncode, result.stdout or "", time.monotonic() - start


def last_line(output):
    rows = [row.strip() for row in output.splitlines() if row.strip()]
    return rows[-1] if rows else ""


def main():
    parser = argparse.ArgumentParser(add_help=True)
    parser.add_argument("pattern", nargs="?", default="", help="filename substring filter")
    parser.add_argument(
        "-j",
        "--jobs",
        type=int,
        default=int(os.environ.get("DOMO_TEST_JOBS") or DEFAULT_JOBS),
        help=f"tests to run at a time (default {DEFAULT_JOBS})",
    )
    parser.add_argument("-v", "--verbose", action="store_true", help="print output of passing tests too")
    args = parser.parse_args()

    jobs = max(1, args.jobs)
    tests = [path for path in sorted(HERE.glob("test_*.py")) if args.pattern in path.name]
    if not tests:
        print(f"no tests matched {args.pattern!r}", file=sys.stderr)
        return 1

    env = os.environ.copy()
    env["PYTHONUTF8"] = "1"
    env["PYTHONIOENCODING"] = "utf-8"

    sys.path.insert(0, str(HERE))
    from harness import ensure_server_built

    ensure_server_built()

    failed = []
    started = time.monotonic()
    workers = min(jobs, len(tests))

    if workers == 1:
        for test in tests:
            print(f"==> {test.name}", flush=True)
            name, code, output, elapsed = run_test(test, env, stream=True)
            if code != 0:
                failed.append(name)
                print(f"FAILED: {name} ({elapsed:.1f}s)", flush=True)
    else:
        print(f"running {len(tests)} test(s), {workers} at a time", flush=True)
        with ThreadPoolExecutor(max_workers=workers) as pool:
            futures = {pool.submit(run_test, test, env, False): test for test in tests}
            for future in as_completed(futures):
                test = futures[future]
                try:
                    name, code, output, elapsed = future.result()
                except Exception as error:  # noqa: BLE001 - a crashed worker still reports
                    name, code, output, elapsed = test.name, 1, f"测试进程启动失败：{error!r}", 0.0
                if code == 0:
                    print(f"[ok]   {name} ({elapsed:.1f}s) {last_line(output)}", flush=True)
                    if args.verbose and output.strip():
                        print(output.rstrip(), flush=True)
                else:
                    failed.append(name)
                    print(f"[FAIL] {name} ({elapsed:.1f}s)", flush=True)
                    if output.strip():
                        print(output.rstrip(), flush=True)

    total = time.monotonic() - started
    print()
    if failed:
        print(f"{len(failed)} test(s) failed:", file=sys.stderr)
        print("单个用例复跑：python tests/<用例名>", file=sys.stderr)
        for name in failed:
            print(f"  - {name}", file=sys.stderr)
        print(f"total {total:.1f}s", file=sys.stderr)
        return 1
    print(f"all {len(tests)} test(s) passed in {total:.1f}s")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
