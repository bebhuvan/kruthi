"""Contract-resilient assertion and JSON extraction helpers for Vellum E2E tests.

Strictly enforces contracted CLI behavior (exit codes 0/1/2/3, zero panics,
clean JSON stdout, determinism, monotonicity, and the 5 hard performance
budgets) without coupling to uncontracted private JSON key spellings.
"""

from __future__ import annotations

import json
import math
from collections import deque
from typing import Any, Callable, Iterable

from harness import CommandResult


# Hard performance budgets from docs/ARCHITECTURE.md & PROJECT.md (release mode)
BUDGET_OPEN_MS = 20.0
BUDGET_LAYOUT_MS = 10.0
BUDGET_SEARCH_MS = 5.0
BUDGET_PAGE_TURN_MS = 1.0
BUDGET_MEMORY_MB = 40.0

CRASH_EXIT_CODES = {101, -6, -11, -4, -8, 134, 139, 132, 136}


def _excerpt(text: str, limit: int = 800) -> str:
    if len(text) <= limit:
        return text
    return text[:limit] + f"... [truncated {len(text) - limit} chars]"


def _format_cmd_diag(result: CommandResult) -> str:
    return (
        f"cmd={' '.join(result.argv)!r}\n"
        f"returncode={result.returncode} timed_out={result.timed_out} "
        f"duration_ms={result.duration_ms:.1f}\n"
        f"stdout={_excerpt(result.stdout)!r}\n"
        f"stderr={_excerpt(result.stderr)!r}"
    )


def assert_no_panic(result: CommandResult) -> None:
    """Assert that a subprocess did not time out, crash, or trigger a Rust panic."""
    if result.timed_out:
        raise AssertionError(f"Command timed out:\n{_format_cmd_diag(result)}")
    if result.returncode in CRASH_EXIT_CODES:
        raise AssertionError(
            f"Process crashed with signal/panic exit code {result.returncode}:\n"
            f"{_format_cmd_diag(result)}"
        )
    stderr_lower = result.stderr.lower()
    for needle in ("panicked at", "fatal runtime error", "stack overflow", "sigsegv"):
        if needle in stderr_lower:
            raise AssertionError(
                f"Detected crash/panic indicator {needle!r} in stderr:\n"
                f"{_format_cmd_diag(result)}"
            )


def assert_exit_code(
    result: CommandResult,
    expected: int | Iterable[int],
    *,
    context: str = "",
) -> None:
    """Assert exact exit code (or membership in allowed exit codes) and no panic."""
    assert_no_panic(result)
    allowed = (expected,) if isinstance(expected, int) else tuple(expected)
    if result.returncode not in allowed:
        prefix = f"{context}: " if context else ""
        raise AssertionError(
            f"{prefix}Expected exit code in {allowed}, got {result.returncode}:\n"
            f"{_format_cmd_diag(result)}"
        )


def assert_stderr_non_empty(result: CommandResult, *, context: str = "") -> None:
    """Assert that an error invocation produced diagnostic text on stderr."""
    if not result.stderr.strip():
        prefix = f"{context}: " if context else ""
        raise AssertionError(
            f"{prefix}Expected non-empty stderr on error:\n{_format_cmd_diag(result)}"
        )


def assert_stdout_non_empty(result: CommandResult, *, context: str = "") -> None:
    """Assert that a successful invocation produced non-empty stdout."""
    if not result.stdout.strip():
        prefix = f"{context}: " if context else ""
        raise AssertionError(
            f"{prefix}Expected non-empty stdout:\n{_format_cmd_diag(result)}"
        )


def _reject_json_constant(token: str) -> Any:
    raise ValueError(f"Non-RFC-8259 JSON constant: {token!r}")


def parse_json_stdout(result: CommandResult) -> Any:
    """Parse stdout strictly as RFC 8259 JSON (no log/ANSI leakage or NaN/Infinity)."""
    assert_no_panic(result)
    raw = result.stdout
    if not raw.strip():
        raise AssertionError(
            f"Expected JSON on stdout, got empty output:\n{_format_cmd_diag(result)}"
        )
    try:
        return json.loads(raw, parse_constant=_reject_json_constant)
    except (json.JSONDecodeError, ValueError) as exc:
        raise AssertionError(
            f"stdout is not valid JSON ({exc}):\n{_format_cmd_diag(result)}"
        ) from exc


def norm_key(key: str) -> str:
    """Normalize a JSON object key for schema-resilient matching."""
    return key.lower().replace("-", "_").replace(" ", "_")


def collect_strings(obj: Any) -> list[str]:
    """Recursively collect all string values from a parsed JSON tree."""
    out: list[str] = []
    stack: list[Any] = [obj]
    while stack:
        cur = stack.pop()
        if isinstance(cur, str):
            out.append(cur)
        elif isinstance(cur, list):
            for item in reversed(cur):
                stack.append(item)
        elif isinstance(cur, dict):
            for val in reversed(list(cur.values())):
                stack.append(val)
    return out


def collect_numbers(obj: Any) -> list[float]:
    """Recursively collect all finite numeric values (excluding booleans)."""
    out: list[float] = []
    stack: list[Any] = [obj]
    while stack:
        cur = stack.pop()
        if isinstance(cur, bool):
            continue
        if isinstance(cur, (int, float)):
            fval = float(cur)
            if math.isfinite(fval):
                out.append(fval)
        elif isinstance(cur, list):
            stack.extend(reversed(cur))
        elif isinstance(cur, dict):
            stack.extend(reversed(list(cur.values())))
    return out


def find_first_value(
    obj: Any,
    candidate_keys: tuple[str, ...],
    pred: Callable[[Any], bool] | None = None,
    *,
    skip_keys: set[str] | None = None,
) -> Any:
    """Breadth-first search for the first matching normalized key satisfying pred."""
    targets = {norm_key(k) for k in candidate_keys}
    skipped = {norm_key(k) for k in skip_keys} if skip_keys else set()
    queue: deque[Any] = deque([obj])
    while queue:
        cur = queue.popleft()
        if isinstance(cur, dict):
            next_vals: list[Any] = []
            for k, v in cur.items():
                nk = norm_key(k)
                if nk in skipped:
                    continue
                if nk in targets and (pred is None or pred(v)):
                    return v
                next_vals.append(v)
            queue.extend(next_vals)
        elif isinstance(cur, list):
            queue.extend(cur)
    return None


def iter_key_values(
    obj: Any,
    *,
    skip_keys: set[str] | None = None,
) -> Iterable[tuple[str, Any]]:
    """Yield all (normalized_key, value) pairs in a nested JSON tree."""
    skipped = {norm_key(k) for k in skip_keys} if skip_keys else set()
    queue: deque[Any] = deque([obj])
    while queue:
        cur = queue.popleft()
        if isinstance(cur, dict):
            for k, v in cur.items():
                nk = norm_key(k)
                if nk in skipped:
                    continue
                yield nk, v
                queue.append(v)
        elif isinstance(cur, list):
            queue.extend(cur)


def extract_page_count(data: Any) -> int:
    """Extract the chapter page count from `paginate --json` output."""
    val = find_first_value(
        data,
        ("page_count", "total_pages", "num_pages", "pages_count", "pages_len", "pages"),
        pred=lambda v: isinstance(v, int) and not isinstance(v, bool) and v >= 0,
    )
    if val is not None:
        return int(val)

    pages = find_first_value(
        data,
        ("pages", "page_list", "display_lists"),
        pred=lambda v: isinstance(v, list),
    )
    if pages is not None:
        return len(pages)

    if isinstance(data, list):
        return len(data)

    raise AssertionError(f"Could not extract page count from paginate JSON: {data!r}")


def extract_chapter_count(data: Any) -> int:
    """Extract the chapter/spine count from `inspect --json` output."""
    val = find_first_value(
        data,
        (
            "chapter_count",
            "spine_count",
            "num_chapters",
            "total_chapters",
            "spine_len",
            "chapters_count",
            "linear_chapter_count",
            "chapters",
        ),
        pred=lambda v: isinstance(v, int) and not isinstance(v, bool) and v >= 0,
    )
    if val is not None:
        return int(val)

    spine = find_first_value(
        data,
        ("spine", "chapters", "spine_items"),
        pred=lambda v: isinstance(v, list),
    )
    if spine is not None:
        return len(spine)

    raise AssertionError(
        f"Could not extract chapter count from inspect JSON: {data!r}"
    )


_NON_HIT_LIST_KEYS = {
    "warnings",
    "errors",
    "diagnostics",
    "messages",
    "logs",
    "debug",
    "trace",
}


def extract_search_hits(data: Any) -> list[Any]:
    """Extract the list of search hits from `search --json` output."""
    if isinstance(data, list):
        return data

    hits = find_first_value(
        data,
        ("hits", "results", "matches", "search_hits", "items"),
        pred=lambda v: isinstance(v, list),
    )
    if hits is not None:
        return hits

    if isinstance(data, dict):
        candidates = [
            v
            for k, v in data.items()
            if isinstance(v, list)
            and norm_key(k) not in _NON_HIT_LIST_KEYS
            and (len(v) == 0 or all(isinstance(item, dict) for item in v))
        ]
        if len(candidates) == 1:
            return candidates[0]

    raise AssertionError(f"Could not extract search hits from search JSON: {data!r}")


def extract_hit_chapter_indices(hits: list[Any]) -> list[int]:
    """Extract integer chapter indices from a list of search hit objects."""
    indices: list[int] = []
    for hit in hits:
        if isinstance(hit, dict):
            idx = find_first_value(
                hit,
                ("chapter_index", "chapter", "spine_index"),
                pred=lambda v: isinstance(v, int) and not isinstance(v, bool) and v >= 0,
            )
            if idx is not None:
                indices.append(int(idx))
    return indices


_DISPLAY_ITEM_LIST_KEYS = {
    "items",
    "commands",
    "display_list",
    "display_items",
    "runs",
    "text_runs",
    "elements",
    "ops",
    "primitives",
    "glyphs",
    "lines",
}

_DISPLAY_TEXT_KEYS = {"text", "content", "glyph"}


def _has_nonempty_display_entry(items: list[Any]) -> bool:
    for item in items:
        if isinstance(item, str) and item.strip():
            return True
        if isinstance(item, dict) and len(item) > 0:
            return True
        if isinstance(item, list) and _has_nonempty_display_entry(item):
            return True
        if isinstance(item, (int, float)) and not isinstance(item, bool):
            return True
    return False


def has_display_content(data: Any) -> bool:
    """Confirm `paginate --json` contains non-empty display-list items or display text."""
    queue: deque[Any] = deque([data])
    while queue:
        cur = queue.popleft()
        if isinstance(cur, dict):
            for k, v in cur.items():
                nk = norm_key(k)
                if nk in _DISPLAY_ITEM_LIST_KEYS and isinstance(v, list):
                    if _has_nonempty_display_entry(v):
                        return True
                elif nk in _DISPLAY_TEXT_KEYS and isinstance(v, str) and v.strip():
                    return True
                elif isinstance(v, (dict, list)):
                    queue.append(v)
        elif isinstance(cur, list):
            queue.extend(cur)
    return False


def strings_contain(
    strings: Iterable[str],
    needle: str,
    *,
    case_sensitive: bool = False,
) -> bool:
    """Return True if any string in `strings` contains `needle`."""
    if case_sensitive:
        return any(needle in s for s in strings)
    needle_l = needle.lower()
    return any(needle_l in s.lower() for s in strings)


def assert_deterministic_json(
    result_a: CommandResult,
    result_b: CommandResult,
    *,
    context: str = "",
) -> None:
    """Assert that two JSON-producing commands are bit-for-bit deterministic."""
    assert_exit_code(result_a, 0, context=f"{context} (run A)")
    assert_exit_code(result_b, 0, context=f"{context} (run B)")
    parsed_a = parse_json_stdout(result_a)
    parsed_b = parse_json_stdout(result_b)
    if result_a.stdout != result_b.stdout:
        canon_a = json.dumps(parsed_a, sort_keys=True)
        canon_b = json.dumps(parsed_b, sort_keys=True)
        if canon_a != canon_b:
            raise AssertionError(
                f"{context}: JSON outputs diverged across identical runs.\n"
                f"Run A: {_excerpt(canon_a)}\nRun B: {_excerpt(canon_b)}"
            )
        raise AssertionError(
            f"{context}: JSON stdout was not byte-for-byte identical across runs "
            f"(key ordering or formatting differed)."
        )


_BUDGET_CONTAINER_KEYS = {
    "budgets",
    "thresholds",
    "limits",
    "targets",
    "budget",
    "threshold",
    "limit",
    "target",
}

_METRIC_BUDGETS: dict[str, float] = {
    "open_ms": BUDGET_OPEN_MS,
    "layout_ms": BUDGET_LAYOUT_MS,
    "search_ms": BUDGET_SEARCH_MS,
    "page_turn_ms": BUDGET_PAGE_TURN_MS,
    "memory_mb": BUDGET_MEMORY_MB,
}

_METRIC_GROUP_ALIASES: dict[str, str] = {
    "open": "open_ms",
    "open_epub": "open_ms",
    "epub_open": "open_ms",
    "open_ms": "open_ms",
    "layout": "layout_ms",
    "chapter_layout": "layout_ms",
    "paginate": "layout_ms",
    "chapter_paginate": "layout_ms",
    "layout_ms": "layout_ms",
    "search": "search_ms",
    "fts_search": "search_ms",
    "full_text_search": "search_ms",
    "search_ms": "search_ms",
    "page_turn": "page_turn_ms",
    "turn": "page_turn_ms",
    "display_list_lookup": "page_turn_ms",
    "page_turn_ms": "page_turn_ms",
    "memory": "memory_mb",
    "rss": "memory_mb",
    "vm_rss": "memory_mb",
    "steady_state_memory": "memory_mb",
    "memory_mb": "memory_mb",
}

_TIME_VALUE_KEYS: tuple[tuple[tuple[str, ...], float], ...] = (
    (
        (
            "ms",
            "median_ms",
            "mean_ms",
            "avg_ms",
            "p50_ms",
            "p95_ms",
            "p99_ms",
            "elapsed_ms",
            "duration_ms",
            "value_ms",
            "time_ms",
        ),
        1.0,
    ),
    (
        (
            "us",
            "median_us",
            "mean_us",
            "avg_us",
            "p50_us",
            "elapsed_us",
            "duration_us",
            "value_us",
            "time_us",
        ),
        1e-3,
    ),
    (("ns", "median_ns", "mean_ns", "elapsed_ns", "duration_ns"), 1e-6),
    (("s", "sec", "seconds", "elapsed_s", "duration_s"), 1000.0),
)

_MEMORY_VALUE_KEYS: tuple[tuple[tuple[str, ...], float], ...] = (
    (("mb", "rss_mb", "vm_rss_mb", "memory_mb", "mib", "value_mb"), 1.0),
    (("kb", "rss_kb", "vm_rss_kb", "memory_kb", "kib", "value_kb"), 1.0 / 1024.0),
    (
        ("bytes", "rss_bytes", "vm_rss_bytes", "memory_bytes", "b"),
        1.0 / (1024.0 * 1024.0),
    ),
)

_METRIC_NAME_KEYS = ("name", "metric", "benchmark", "id", "label", "operation", "op")


def _assert_all_numbers_finite(obj: Any, *, raw_payload: Any) -> None:
    stack: list[Any] = [obj]
    while stack:
        cur = stack.pop()
        if isinstance(cur, bool):
            continue
        if isinstance(cur, float) and not math.isfinite(cur):
            raise AssertionError(
                f"Non-finite numeric metric ({cur!r}) in bench JSON: {raw_payload!r}"
            )
        if isinstance(cur, dict):
            stack.extend(cur.values())
        elif isinstance(cur, list):
            stack.extend(cur)


def _is_finite_number(v: Any) -> bool:
    return isinstance(v, (int, float)) and not isinstance(v, bool) and math.isfinite(float(v))


def _extract_scaled_from_metric_dict(metric_dict: dict[str, Any], label: str) -> float | None:
    key_groups = _MEMORY_VALUE_KEYS if label == "memory_mb" else _TIME_VALUE_KEYS
    for keys, scale in key_groups:
        val = find_first_value(
            metric_dict,
            keys,
            pred=_is_finite_number,
            skip_keys=_BUDGET_CONTAINER_KEYS,
        )
        if val is not None:
            return float(val) * scale

    # Support explicit {"value": <num>, "unit": "ms"|"us"|"mb"|...}
    raw_val = find_first_value(
        metric_dict,
        ("value", "median", "mean", "avg", "p50"),
        pred=_is_finite_number,
        skip_keys=_BUDGET_CONTAINER_KEYS,
    )
    if raw_val is not None:
        unit = find_first_value(
            metric_dict,
            ("unit", "units"),
            pred=lambda v: isinstance(v, str),
            skip_keys=_BUDGET_CONTAINER_KEYS,
        )
        unit_norm = norm_key(unit) if isinstance(unit, str) else ""
        if label == "memory_mb":
            unit_scales = {"mb": 1.0, "mib": 1.0, "kb": 1.0 / 1024.0, "kib": 1.0 / 1024.0, "bytes": 1.0 / (1024.0 * 1024.0), "b": 1.0 / (1024.0 * 1024.0)}
            return float(raw_val) * unit_scales.get(unit_norm, 1.0)
        unit_scales = {"ms": 1.0, "us": 1e-3, "ns": 1e-6, "s": 1000.0, "sec": 1000.0, "seconds": 1000.0}
        return float(raw_val) * unit_scales.get(unit_norm, 1.0)
    return None


def _match_metric_label(raw_name: str) -> str | None:
    nk = norm_key(raw_name.strip())
    if nk in _METRIC_GROUP_ALIASES:
        return _METRIC_GROUP_ALIASES[nk]
    return None


def assert_performance_budgets(
    data: Any,
    *,
    enforce_thresholds: bool = True,
) -> dict[str, float]:
    """Validate `vellum-cli bench --json` payload and cross-check named metrics.

    Supports flat keys (`open_ms`), nested metric objects (`{"open": {"ms": ...}}`),
    and list-of-metrics objects (`{"benchmarks": [{"name": "open", "median_ms": ...}]}`),
    while skipping threshold/budget containers (`budgets`, `thresholds`, `limits`, `targets`).
    Returns a dict of matched metric values for diagnostic reporting.
    """
    if not isinstance(data, (dict, list)) or not data:
        raise AssertionError(
            f"Expected non-empty JSON object or list from bench, got: {data!r}"
        )

    _assert_all_numbers_finite(data, raw_payload=data)

    nums = collect_numbers(data)
    if len(nums) < 4:
        raise AssertionError(
            f"Expected at least 4 finite numeric metrics in bench JSON, found {len(nums)}: {data!r}"
        )
    if any(n < 0 for n in nums):
        raise AssertionError(f"Negative numeric metric in bench JSON: {data!r}")

    status_keys = {
        "passed",
        "all_passed",
        "within_budget",
        "budget_passed",
        "strict_passed",
        "ok",
    }
    if enforce_thresholds:
        for k, v in iter_key_values(data):
            if k in status_keys and v is False:
                raise AssertionError(
                    f"Benchmark JSON reported failed budget flag {k}=False: {data!r}"
                )

    matched: dict[str, float] = {}
    if enforce_thresholds:
        # 1. Flat / nested-under-results keyed metrics (skipping budget/threshold containers)
        flat_checks: list[tuple[tuple[str, ...], float, str]] = [
            (("open_ms", "open_epub_ms", "epub_open_ms"), 1.0, "open_ms"),
            (("open_us", "open_epub_us", "epub_open_us"), 1e-3, "open_ms"),
            (
                ("layout_ms", "chapter_layout_ms", "paginate_ms", "chapter_paginate_ms"),
                1.0,
                "layout_ms",
            ),
            (
                ("layout_us", "chapter_layout_us", "paginate_us", "chapter_paginate_us"),
                1e-3,
                "layout_ms",
            ),
            (("search_ms", "fts_search_ms", "full_text_search_ms"), 1.0, "search_ms"),
            (("search_us", "fts_search_us", "full_text_search_us"), 1e-3, "search_ms"),
            (("page_turn_ms", "turn_ms", "display_list_lookup_ms"), 1.0, "page_turn_ms"),
            (("page_turn_us", "turn_us", "display_list_lookup_us"), 1e-3, "page_turn_ms"),
            (("rss_mb", "vm_rss_mb", "memory_mb", "steady_state_memory_mb"), 1.0, "memory_mb"),
            (("rss_kb", "vm_rss_kb", "memory_kb"), 1.0 / 1024.0, "memory_mb"),
            (("rss_bytes", "vm_rss_bytes", "memory_bytes"), 1.0 / (1024.0 * 1024.0), "memory_mb"),
        ]
        for keys, scale, label in flat_checks:
            if label in matched:
                continue
            val = find_first_value(
                data,
                keys,
                pred=_is_finite_number,
                skip_keys=_BUDGET_CONTAINER_KEYS,
            )
            if val is not None:
                matched[label] = float(val) * scale

        # 2. Nested metric objects: e.g. {"open": {"ms": 2.0}, "layout": {"median_ms": 1.0}}
        for k, v in iter_key_values(data, skip_keys=_BUDGET_CONTAINER_KEYS):
            if isinstance(v, dict) and k in _METRIC_GROUP_ALIASES:
                label = _METRIC_GROUP_ALIASES[k]
                if label not in matched:
                    scaled = _extract_scaled_from_metric_dict(v, label)
                    if scaled is not None:
                        matched[label] = scaled

        # 3. List-of-metrics objects: e.g. {"benchmarks": [{"name": "open", "median_ms": 2.0}]}
        queue: deque[Any] = deque([data])
        while queue:
            cur = queue.popleft()
            if isinstance(cur, dict):
                name_val = None
                for nk in _METRIC_NAME_KEYS:
                    for ck, cv in cur.items():
                        if norm_key(ck) == nk and isinstance(cv, str):
                            name_val = cv
                            break
                    if name_val is not None:
                        break
                if name_val is not None:
                    label = _match_metric_label(name_val)
                    if label is not None and label not in matched:
                        scaled = _extract_scaled_from_metric_dict(cur, label)
                        if scaled is not None:
                            matched[label] = scaled
                for ck, cv in cur.items():
                    if norm_key(ck) not in _BUDGET_CONTAINER_KEYS and isinstance(cv, (dict, list)):
                        queue.append(cv)
            elif isinstance(cur, list):
                queue.extend(cur)

        if not matched:
            raise AssertionError(
                f"No recognized performance metrics found in bench JSON "
                f"(expected open/layout/search/page_turn/memory metrics): {data!r}"
            )

        for label, scaled in matched.items():
            budget = _METRIC_BUDGETS[label]
            if scaled >= budget:
                raise AssertionError(
                    f"Performance budget exceeded for {label}: "
                    f"{scaled:.3f} >= {budget:.3f} (payload={data!r})"
                )

    return matched
