#!/usr/bin/env python3
"""Kruthi opaque-box End-to-End (E2E) test runner.

Zero external dependencies (Python 3 standard library only).

Exit codes:
  0   All selected tests (or --list / --dry-run / --self-test) passed
  1   One or more tests failed or errored
  2   CLI usage error, missing binary, or build/setup failure
  130 Interrupted by SIGINT
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

# Bootstrap sys.path so `python3 e2e/run_e2e.py` works from any working directory
_E2E_DIR = Path(__file__).resolve().parent
if str(_E2E_DIR) not in sys.path:
    sys.path.insert(0, str(_E2E_DIR))

from fixtures import FIXTURE_CATALOG  # noqa: E402
from harness import (  # noqa: E402
    REPO_ROOT,
    HarnessSetupError,
    TestStatus,
    build_json_report,
    discover_binary,
    execute_test,
    filter_tests,
    format_human_report,
    get_registered_tests,
)

# Register all tier test modules
import tests_tier1  # noqa: E402, F401
import tests_tier2  # noqa: E402, F401
import tests_tier3  # noqa: E402, F401
import tests_tier4  # noqa: E402, F401


def _parse_tiers(raw: str) -> set[int]:
    cleaned = raw.strip().lower()
    if cleaned == "all":
        return {1, 2, 3, 4}
    tiers: set[int] = set()
    for part in cleaned.split(","):
        p = part.strip()
        if p not in {"1", "2", "3", "4"}:
            raise argparse.ArgumentTypeError(
                f"Invalid --tier value {raw!r}. Use 1, 2, 3, 4, comma-separated (e.g. 1,2), or all."
            )
        tiers.add(int(p))
    return tiers


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="run_e2e.py",
        description="Kruthi opaque-box E2E test runner (Python 3 stdlib only).",
    )
    parser.add_argument(
        "--tier",
        default="all",
        type=_parse_tiers,
        help="Test tier(s) to run: 1, 2, 3, 4, comma-separated (e.g. 1,2), or all (default: all).",
    )
    parser.add_argument(
        "--list",
        action="store_true",
        help="List matching tests and exit 0 (does not require kruthi-cli).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Resolve matching tests and fixture catalog without invoking kruthi-cli; exit 0.",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run zero-binary self-tests verifying fixture generators and harness internals.",
    )
    parser.add_argument(
        "--bin",
        dest="binary",
        default=None,
        help="Explicit path to kruthi-cli binary (overrides auto-discovery and KRUTHI_CLI_BIN).",
    )
    parser.add_argument(
        "--release",
        action="store_true",
        help="Strictly target target/release/kruthi-cli (never silently fall back to debug).",
    )
    parser.add_argument(
        "--build",
        action="store_true",
        help="Run `cargo build [--release] --bin kruthi-cli` before executing tests.",
    )
    parser.add_argument(
        "--json",
        dest="json_output",
        action="store_true",
        help="Emit a single machine-readable JSON document to stdout.",
    )
    parser.add_argument(
        "--filter",
        dest="filter_substr",
        default=None,
        help="Case-insensitive substring filter matching test id, name, description, or tags.",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=30.0,
        help="Base per-command timeout in seconds (default: 30.0).",
    )
    parser.add_argument(
        "--keep-temp",
        action="store_true",
        help="Preserve per-test temporary directories on failure for debugging.",
    )
    parser.add_argument(
        "-x",
        "--fail-fast",
        action="store_true",
        help="Stop execution on the first failing or erroring test.",
    )
    parser.add_argument(
        "-v",
        "--verbose",
        action="store_true",
        help="Print executed command invocations in human-readable output.",
    )
    return parser


def _cmd_self_test(*, json_output: bool) -> int:
    from self_test import run_self_tests

    t0 = time.monotonic()
    results = run_self_tests()
    elapsed_ms = (time.monotonic() - t0) * 1000.0
    passed = sum(1 for r in results if r.passed)
    failed = len(results) - passed

    if json_output:
        payload = {
            "schema_version": 1,
            "mode": "self_test",
            "summary": {
                "total": len(results),
                "passed": passed,
                "failed": failed,
                "duration_ms": round(elapsed_ms, 2),
            },
            "results": [r.to_dict() for r in results],
        }
        print(json.dumps(payload, indent=2))
    else:
        print("=== Kruthi E2E Harness Self-Test ===")
        for r in results:
            tag = "PASS" if r.passed else "FAIL"
            print(f"[{tag:4s}] {r.name} ({r.duration_ms:.1f} ms)")
            if r.message:
                print(f"       {r.message}")
        print(f"TOTAL: {passed}/{len(results)} passed, {failed} failed in {elapsed_ms:.1f} ms")

    return 0 if failed == 0 else 1


def _cmd_list(tests: list, *, json_output: bool) -> int:
    if json_output:
        payload = {
            "schema_version": 1,
            "mode": "list",
            "count": len(tests),
            "tests": [
                {
                    "id": tc.id,
                    "tier": tc.tier,
                    "name": tc.name,
                    "description": tc.description,
                    "tags": list(tc.tags),
                    "requires_release": tc.requires_release,
                }
                for tc in tests
            ],
        }
        print(json.dumps(payload, indent=2))
    else:
        for tc in tests:
            rel_tag = " [release]" if tc.requires_release else ""
            print(f"{tc.id}  [T{tc.tier}]  {tc.name}{rel_tag} — {tc.description}")
        print(f"\nTotal: {len(tests)} test(s)")
    return 0


def _cmd_dry_run(tests: list, *, json_output: bool) -> int:
    fixture_names = sorted(FIXTURE_CATALOG.keys())
    if json_output:
        payload = {
            "schema_version": 1,
            "mode": "dry_run",
            "dry_run": True,
            "selected_count": len(tests),
            "fixtures_available": fixture_names,
            "tests": [
                {"id": tc.id, "tier": tc.tier, "name": tc.name, "requires_release": tc.requires_release}
                for tc in tests
            ],
        }
        print(json.dumps(payload, indent=2))
    else:
        print(f"Dry run: {len(tests)} test(s) selected, {len(fixture_names)} fixture generator(s) ready.")
        print(f"Fixtures: {', '.join(fixture_names)}")
        for tc in tests:
            print(f"  [DRY-RUN] {tc.id} (Tier {tc.tier}) {tc.name}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)

    if args.timeout <= 0:
        msg = "--timeout must be positive."
        if args.json_output:
            print(json.dumps({"error": msg}, indent=2))
        else:
            print(f"Error: {msg}", file=sys.stderr)
        return 2

    if args.self_test:
        return _cmd_self_test(json_output=args.json_output)

    all_tests = get_registered_tests()
    selected = filter_tests(all_tests, tiers=args.tier, substring=args.filter_substr)

    if args.list:
        return _cmd_list(selected, json_output=args.json_output)

    if args.dry_run:
        return _cmd_dry_run(selected, json_output=args.json_output)

    if not selected:
        msg = "No tests matched the requested --tier / --filter criteria."
        if args.json_output:
            print(json.dumps({"error": msg}, indent=2))
        else:
            print(f"Error: {msg}", file=sys.stderr)
        return 2

    try:
        binary_path, build_profile = discover_binary(
            REPO_ROOT,
            explicit_bin=args.binary,
            release=args.release,
            build=args.build,
        )
    except HarnessSetupError as exc:
        if args.json_output:
            print(json.dumps({"error": str(exc)}, indent=2))
        else:
            print(f"Setup error: {exc}", file=sys.stderr)
        return 2

    t0 = time.monotonic()
    results = []
    try:
        for tc in selected:
            res = execute_test(
                tc,
                binary_path=binary_path,
                build_profile=build_profile,
                repo_root=REPO_ROOT,
                base_timeout=args.timeout,
                keep_temp=args.keep_temp,
            )
            results.append(res)
            if args.fail_fast and res.status in (TestStatus.FAIL, TestStatus.ERROR):
                break
    except KeyboardInterrupt:
        print("\nInterrupted by SIGINT.", file=sys.stderr)
        return 130

    total_ms = (time.monotonic() - t0) * 1000.0
    if args.json_output:
        report = build_json_report(
            results,
            binary_path=binary_path,
            build_profile=build_profile,
            total_duration_ms=total_ms,
        )
        print(json.dumps(report, indent=2))
    else:
        print(
            format_human_report(
                results,
                binary_path=binary_path,
                build_profile=build_profile,
                total_duration_ms=total_ms,
                verbose=args.verbose,
            )
        )

    any_failed = any(r.status in (TestStatus.FAIL, TestStatus.ERROR) for r in results)
    return 1 if any_failed else 0


if __name__ == "__main__":
    sys.exit(main())
