"""Core E2E test harness: subprocess isolation, binary discovery, registry, and reporting.

Python 3 standard library only.
"""

from __future__ import annotations

import json
import os
import platform
import shutil
import signal
import subprocess
import tempfile
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from enum import Enum
from pathlib import Path
from typing import Any, Callable

REPO_ROOT = Path(__file__).resolve().parent.parent


class HarnessSetupError(RuntimeError):
    """Raised when the test environment or target binary cannot be initialized."""


class SkipTest(Exception):
    """Raised by a test to mark itself as skipped with a reason."""


class TestStatus(str, Enum):
    PASS = "PASS"
    FAIL = "FAIL"
    SKIP = "SKIP"
    ERROR = "ERROR"


@dataclass(frozen=True)
class CommandResult:
    argv: list[str]
    returncode: int
    stdout: str
    stderr: str
    duration_ms: float
    timed_out: bool = False

    def json(self) -> Any:
        """Parse stdout as JSON with rich diagnostic context on error."""
        try:
            return json.loads(self.stdout)
        except json.JSONDecodeError as exc:
            raise AssertionError(
                f"Failed to parse JSON from {' '.join(self.argv)!r} "
                f"(rc={self.returncode}): {exc}\n"
                f"stdout={self.stdout[:500]!r}\nstderr={self.stderr[:500]!r}"
            ) from exc


def run_subprocess(
    argv: list[str],
    *,
    cwd: Path,
    timeout: float = 30.0,
    env: dict[str, str] | None = None,
) -> CommandResult:
    """Execute a subprocess in its own process group with hard timeout cleanup."""
    start = time.monotonic()
    proc = subprocess.Popen(
        argv,
        cwd=str(cwd),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
        env=env,
    )
    timed_out = False
    try:
        stdout_b, stderr_b = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError, OSError):
            try:
                proc.kill()
            except OSError:
                pass
        stdout_b, stderr_b = proc.communicate()

    elapsed_ms = (time.monotonic() - start) * 1000.0
    stdout = (stdout_b or b"").decode("utf-8", errors="replace")
    stderr = (stderr_b or b"").decode("utf-8", errors="replace")
    rc = -9 if timed_out and proc.returncode is None else (proc.returncode or 0)
    return CommandResult(
        argv=list(argv),
        returncode=rc,
        stdout=stdout,
        stderr=stderr,
        duration_ms=elapsed_ms,
        timed_out=timed_out,
    )


def _validate_executable(path: Path, source: str) -> Path:
    resolved = path.expanduser().resolve()
    if not resolved.exists():
        raise HarnessSetupError(f"Binary from {source} does not exist: {resolved}")
    if not resolved.is_file():
        raise HarnessSetupError(f"Binary from {source} is not a file: {resolved}")
    if not os.access(resolved, os.X_OK):
        raise HarnessSetupError(f"Binary from {source} is not executable: {resolved}")
    return resolved


def _infer_profile(path: Path) -> str:
    parts = set(path.parts)
    if "release" in parts:
        return "release"
    if "debug" in parts:
        return "debug"
    return "custom"


class CargoRunner:
    """Thin wrapper for cargo build / test / clippy commands."""

    def __init__(self, repo_root: Path = REPO_ROOT) -> None:
        self.repo_root = repo_root

    def _ensure_cargo(self) -> str:
        cargo = shutil.which("cargo")
        if not cargo:
            raise HarnessSetupError("`cargo` was not found in PATH.")
        return cargo

    def build_cli(self, *, release: bool = False, timeout: float = 300.0) -> CommandResult:
        cargo = self._ensure_cargo()
        argv = [cargo, "build"]
        if release:
            argv.append("--release")
        argv.extend(["--bin", "vellum-cli"])
        return run_subprocess(argv, cwd=self.repo_root, timeout=timeout)

    def test_workspace(self, *, timeout: float = 300.0) -> CommandResult:
        cargo = self._ensure_cargo()
        return run_subprocess(
            [cargo, "test", "--workspace"],
            cwd=self.repo_root,
            timeout=timeout,
        )

    def clippy_workspace(self, *, timeout: float = 300.0) -> CommandResult:
        cargo = self._ensure_cargo()
        return run_subprocess(
            [cargo, "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"],
            cwd=self.repo_root,
            timeout=timeout,
        )


def discover_binary(
    repo_root: Path = REPO_ROOT,
    *,
    explicit_bin: str | Path | None = None,
    release: bool = False,
    build: bool = False,
    build_timeout: float = 300.0,
) -> tuple[Path, str]:
    """Discover `vellum-cli` binary and return (path, profile).

    Precedence:
      1. --bin <path>
      2. VELLUM_CLI_BIN environment variable
      3. If --release: target/release/vellum-cli only (optionally built with --build)
      4. Otherwise: newest of target/release/vellum-cli and target/debug/vellum-cli
         (optionally built with --build if missing)
    """
    if explicit_bin is not None:
        p = _validate_executable(Path(explicit_bin), "--bin")
        return p, _infer_profile(p)

    env_bin = os.environ.get("VELLUM_CLI_BIN", "").strip()
    if env_bin:
        p = _validate_executable(Path(env_bin), "VELLUM_CLI_BIN")
        return p, _infer_profile(p)

    release_bin = repo_root / "target" / "release" / "vellum-cli"
    debug_bin = repo_root / "target" / "debug" / "vellum-cli"

    if release:
        if build or not release_bin.is_file():
            if build:
                res = CargoRunner(repo_root).build_cli(release=True, timeout=build_timeout)
                if res.returncode != 0 or res.timed_out:
                    raise HarnessSetupError(
                        f"`cargo build --release --bin vellum-cli` failed (rc={res.returncode}):\n"
                        f"{res.stderr[-1000:]}"
                    )
            else:
                raise HarnessSetupError(
                    f"Release binary not found at {release_bin}. "
                    "Run `cargo build --release --bin vellum-cli` or pass `--build` / `--bin <path>`."
                )
        return _validate_executable(release_bin, "target/release/vellum-cli"), "release"

    if build:
        res = CargoRunner(repo_root).build_cli(release=False, timeout=build_timeout)
        if res.returncode != 0 or res.timed_out:
            raise HarnessSetupError(
                f"`cargo build --bin vellum-cli` failed (rc={res.returncode}):\n"
                f"{res.stderr[-1000:]}"
            )
        return _validate_executable(debug_bin, "target/debug/vellum-cli"), "debug"

    candidates: list[tuple[float, Path, str]] = []
    if release_bin.is_file() and os.access(release_bin, os.X_OK):
        candidates.append((release_bin.stat().st_mtime, release_bin, "release"))
    if debug_bin.is_file() and os.access(debug_bin, os.X_OK):
        candidates.append((debug_bin.stat().st_mtime, debug_bin, "debug"))

    if not candidates:
        raise HarnessSetupError(
            "No `vellum-cli` binary found under target/release/ or target/debug/. "
            "Run `cargo build --release --bin vellum-cli` or pass `--build` / `--bin <path>`."
        )

    candidates.sort(key=lambda item: item[0], reverse=True)
    _, chosen_path, chosen_profile = candidates[0]
    return chosen_path.resolve(), chosen_profile


class VellumCli:
    """Typed subprocess wrapper matching `PROJECT.md § Interface Contracts`."""

    def __init__(
        self,
        binary_path: Path,
        work_dir: Path,
        *,
        default_timeout: float = 30.0,
        command_logs: list[dict[str, Any]] | None = None,
    ) -> None:
        self.binary_path = binary_path
        self.work_dir = work_dir
        self.default_timeout = default_timeout
        self._logs = command_logs if command_logs is not None else []

    def _exec(self, args: list[str], *, timeout: float | None = None) -> CommandResult:
        argv = [str(self.binary_path), *args]
        res = run_subprocess(
            argv,
            cwd=self.work_dir,
            timeout=timeout if timeout is not None else self.default_timeout,
        )
        self._logs.append(
            {
                "argv": res.argv,
                "returncode": res.returncode,
                "duration_ms": round(res.duration_ms, 2),
                "timed_out": res.timed_out,
                "stdout_excerpt": res.stdout[:4096],
                "stderr_excerpt": res.stderr[:4096],
            }
        )
        return res

    def run_raw(self, args: list[str], *, timeout: float | None = None) -> CommandResult:
        return self._exec(list(args), timeout=timeout)

    def inspect(
        self,
        epub_path: Path | str,
        *,
        json_output: bool = True,
        timeout: float | None = None,
    ) -> CommandResult:
        args = ["inspect", str(epub_path)]
        if json_output:
            args.append("--json")
        return self._exec(args, timeout=timeout)

    def paginate(
        self,
        epub_path: Path | str,
        *,
        chapter: int | None = None,
        width: float | None = None,
        height: float | None = None,
        font_size: float | None = None,
        line_height: float | None = None,
        margin: float | None = None,
        page: int | None = None,
        json_output: bool = True,
        timeout: float | None = None,
    ) -> CommandResult:
        args = ["paginate", str(epub_path)]
        if chapter is not None:
            args.extend(["--chapter", str(chapter)])
        if width is not None:
            args.extend(["--width", str(width)])
        if height is not None:
            args.extend(["--height", str(height)])
        if font_size is not None:
            args.extend(["--font-size", str(font_size)])
        if line_height is not None:
            args.extend(["--line-height", str(line_height)])
        if margin is not None:
            args.extend(["--margin", str(margin)])
        if page is not None:
            args.extend(["--page", str(page)])
        if json_output:
            args.append("--json")
        return self._exec(args, timeout=timeout)

    def search(
        self,
        epub_path: Path | str,
        query: str,
        *,
        db: Path | str | None = None,
        limit: int | None = None,
        json_output: bool = True,
        timeout: float | None = None,
    ) -> CommandResult:
        args = ["search", str(epub_path), query]
        if db is not None:
            args.extend(["--db", str(db)])
        if limit is not None:
            args.extend(["--limit", str(limit)])
        if json_output:
            args.append("--json")
        return self._exec(args, timeout=timeout)

    def bench(
        self,
        *,
        chapters: int | None = None,
        words_per_chapter: int | None = None,
        epub: Path | str | None = None,
        db: Path | str | None = None,
        iterations: int | None = None,
        strict: bool = False,
        json_output: bool = True,
        timeout: float | None = None,
    ) -> CommandResult:
        args = ["bench"]
        if chapters is not None:
            args.extend(["--chapters", str(chapters)])
        if words_per_chapter is not None:
            args.extend(["--words-per-chapter", str(words_per_chapter)])
        if epub is not None:
            args.extend(["--epub", str(epub)])
        if db is not None:
            args.extend(["--db", str(db)])
        if iterations is not None:
            args.extend(["--iterations", str(iterations)])
        if strict:
            args.append("--strict")
        if json_output:
            args.append("--json")
        return self._exec(args, timeout=timeout)


class TestContext:
    """Per-test isolated context with guaranteed TemporaryDirectory cleanup."""

    def __init__(
        self,
        *,
        test_id: str,
        binary_path: Path,
        build_profile: str,
        repo_root: Path = REPO_ROOT,
        base_timeout: float = 30.0,
        keep_temp: bool = False,
    ) -> None:
        self.test_id = test_id
        self.binary_path = binary_path
        self.build_profile = build_profile
        self.repo_root = repo_root
        self.base_timeout = base_timeout
        self.keep_temp = keep_temp
        self.command_logs: list[dict[str, Any]] = []
        self.details: dict[str, Any] = {}
        self.cargo = CargoRunner(repo_root)
        self._temp_dir: Path | None = None
        self._cli: VellumCli | None = None

    @property
    def work_dir(self) -> Path:
        if self._temp_dir is None:
            raise RuntimeError("TestContext must be entered via `with` before use.")
        return self._temp_dir

    @property
    def cli(self) -> VellumCli:
        if self._cli is None:
            raise RuntimeError("TestContext must be entered via `with` before use.")
        return self._cli

    def __enter__(self) -> "TestContext":
        safe_id = "".join(c if c.isalnum() or c in "._-" else "_" for c in self.test_id)
        self._temp_dir = Path(tempfile.mkdtemp(prefix=f"vellum_e2e_{safe_id}_"))
        self._cli = VellumCli(
            self.binary_path,
            self._temp_dir,
            default_timeout=self.base_timeout,
            command_logs=self.command_logs,
        )
        return self

    def cleanup(self, *, failed: bool = False) -> Path | None:
        """Clean up work_dir unless keep_temp is enabled on failure."""
        if self._temp_dir is None:
            return None
        if failed and self.keep_temp:
            return self._temp_dir
        shutil.rmtree(self._temp_dir, ignore_errors=True)
        self._temp_dir = None
        return None

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.cleanup(failed=exc_type is not None)


@dataclass(frozen=True)
class TestCase:
    id: str
    tier: int
    name: str
    description: str
    func: Callable[[TestContext], None]
    tags: tuple[str, ...] = ()
    requires_release: bool = False
    timeout_multiplier: float = 1.0


@dataclass
class TestResult:
    id: str
    tier: int
    name: str
    status: TestStatus
    duration_ms: float
    message: str = ""
    details: dict[str, Any] = field(default_factory=dict)
    commands: list[dict[str, Any]] = field(default_factory=list)
    kept_temp_dir: str | None = None

    def to_dict(self) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "id": self.id,
            "tier": self.tier,
            "name": self.name,
            "status": self.status.value,
            "duration_ms": round(self.duration_ms, 2),
            "message": self.message,
            "details": self.details,
            "commands": self.commands,
        }
        if self.kept_temp_dir is not None:
            payload["kept_temp_dir"] = self.kept_temp_dir
        return payload


_REGISTRY: list[TestCase] = []


def register_test(
    *,
    id: str,
    tier: int,
    name: str,
    description: str,
    tags: tuple[str, ...] = (),
    requires_release: bool = False,
    timeout_multiplier: float = 1.0,
) -> Callable[[Callable[[TestContext], None]], Callable[[TestContext], None]]:
    """Register an E2E test function in the global ordered registry."""

    def decorator(func: Callable[[TestContext], None]) -> Callable[[TestContext], None]:
        if any(tc.id == id for tc in _REGISTRY):
            raise ValueError(f"Duplicate test id registered: {id}")
        _REGISTRY.append(
            TestCase(
                id=id,
                tier=tier,
                name=name,
                description=description,
                func=func,
                tags=tuple(tags),
                requires_release=requires_release,
                timeout_multiplier=timeout_multiplier,
            )
        )
        return func

    return decorator


def get_registered_tests() -> list[TestCase]:
    """Return all registered tests sorted by (tier, id)."""
    return sorted(_REGISTRY, key=lambda tc: (tc.tier, tc.id))


def filter_tests(
    tests: list[TestCase],
    *,
    tiers: set[int] | None = None,
    substring: str | None = None,
) -> list[TestCase]:
    """Filter test cases by tier set and optional case-insensitive substring."""
    out = tests
    if tiers is not None:
        out = [tc for tc in out if tc.tier in tiers]
    if substring:
        needle = substring.lower()
        out = [
            tc
            for tc in out
            if needle in tc.id.lower()
            or needle in tc.name.lower()
            or needle in tc.description.lower()
            or any(needle in tag.lower() for tag in tc.tags)
        ]
    return out


def execute_test(
    tc: TestCase,
    *,
    binary_path: Path,
    build_profile: str,
    repo_root: Path = REPO_ROOT,
    base_timeout: float = 30.0,
    keep_temp: bool = False,
) -> TestResult:
    """Execute a single registered TestCase with full isolation and cleanup."""
    start = time.monotonic()
    effective_timeout = base_timeout * tc.timeout_multiplier
    ctx = TestContext(
        test_id=tc.id,
        binary_path=binary_path,
        build_profile=build_profile,
        repo_root=repo_root,
        base_timeout=effective_timeout,
        keep_temp=keep_temp,
    )
    status = TestStatus.PASS
    message = ""
    kept_path: Path | None = None

    ctx.__enter__()
    try:
        if tc.requires_release and build_profile == "debug":
            raise AssertionError(
                f"Test {tc.id} requires a release build (got profile={build_profile!r}, "
                f"binary={binary_path}). Re-run with `--release` (or `--release --build`)."
            )
        tc.func(ctx)
    except SkipTest as exc:
        status = TestStatus.SKIP
        message = str(exc)
    except AssertionError as exc:
        status = TestStatus.FAIL
        message = str(exc)
    except KeyboardInterrupt:
        ctx.cleanup(failed=False)
        raise
    except Exception as exc:  # noqa: BLE001
        status = TestStatus.ERROR
        message = f"{type(exc).__name__}: {exc}"
    finally:
        failed = status in (TestStatus.FAIL, TestStatus.ERROR)
        kept_path = ctx.cleanup(failed=failed)

    elapsed_ms = (time.monotonic() - start) * 1000.0
    return TestResult(
        id=tc.id,
        tier=tc.tier,
        name=tc.name,
        status=status,
        duration_ms=elapsed_ms,
        message=message,
        details=dict(ctx.details),
        commands=list(ctx.command_logs),
        kept_temp_dir=str(kept_path) if kept_path is not None else None,
    )


def build_json_report(
    results: list[TestResult],
    *,
    binary_path: Path | None,
    build_profile: str | None,
    total_duration_ms: float,
) -> dict[str, Any]:
    """Build a schema-versioned JSON report object."""
    passed = sum(1 for r in results if r.status == TestStatus.PASS)
    failed = sum(1 for r in results if r.status == TestStatus.FAIL)
    skipped = sum(1 for r in results if r.status == TestStatus.SKIP)
    errors = sum(1 for r in results if r.status == TestStatus.ERROR)

    return {
        "schema_version": 1,
        "timestamp_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "python_version": platform.python_version(),
        "binary": {
            "path": str(binary_path) if binary_path is not None else None,
            "profile": build_profile,
        },
        "summary": {
            "total": len(results),
            "passed": passed,
            "failed": failed,
            "skipped": skipped,
            "errors": errors,
            "duration_ms": round(total_duration_ms, 2),
        },
        "results": [r.to_dict() for r in results],
    }


def format_human_report(
    results: list[TestResult],
    *,
    binary_path: Path,
    build_profile: str,
    total_duration_ms: float,
    verbose: bool = False,
) -> str:
    """Format a readable multi-line test report."""
    lines: list[str] = [
        "=== Vellum E2E Test Report ===",
        f"Binary  : {binary_path} ({build_profile})",
        f"Tests   : {len(results)}",
        "",
    ]

    for r in results:
        lines.append(f"[{r.status.value:5s}] {r.id} {r.name} ({r.duration_ms:.1f} ms)")
        if r.message and r.status != TestStatus.PASS:
            for msg_line in r.message.splitlines():
                lines.append(f"        {msg_line}")
        if r.kept_temp_dir:
            lines.append(f"        temp_dir: {r.kept_temp_dir}")
        if verbose and r.commands:
            for cmd in r.commands:
                lines.append(
                    f"        $ {' '.join(cmd['argv'])} -> rc={cmd['returncode']} "
                    f"({cmd['duration_ms']} ms)"
                )

    passed = sum(1 for r in results if r.status == TestStatus.PASS)
    failed = sum(1 for r in results if r.status == TestStatus.FAIL)
    skipped = sum(1 for r in results if r.status == TestStatus.SKIP)
    errors = sum(1 for r in results if r.status == TestStatus.ERROR)

    tier_counts: dict[int, dict[str, int]] = {}
    for r in results:
        bucket = tier_counts.setdefault(
            r.tier, {"total": 0, "pass": 0, "fail": 0, "skip": 0, "error": 0}
        )
        bucket["total"] += 1
        bucket[r.status.value.lower()] += 1

    lines.append("")
    lines.append("--- Per-Tier Summary ---")
    for tier in sorted(tier_counts):
        b = tier_counts[tier]
        lines.append(
            f"Tier {tier}: {b['pass']}/{b['total']} passed "
            f"(failed={b['fail']}, errors={b['error']}, skipped={b['skip']})"
        )
    lines.append(
        f"TOTAL : {passed}/{len(results)} passed, {failed} failed, "
        f"{errors} errors, {skipped} skipped in {total_duration_ms:.1f} ms"
    )
    return "\n".join(lines)
