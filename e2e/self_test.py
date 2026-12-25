"""Zero-binary self-test suite for the Kruthi E2E harness and fixture generators.

Invoked via `python3 e2e/run_e2e.py --self-test [--json]`. Runs completely
offline without requiring `kruthi-cli` or `cargo`.
"""

from __future__ import annotations

import hashlib
import json
import posixpath
import sys
import tempfile
import time
import urllib.parse
import xml.etree.ElementTree as ET
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

from assertions import (
    assert_exit_code,
    assert_no_panic,
    assert_performance_budgets,
    collect_strings,
    extract_chapter_count,
    extract_page_count,
    extract_search_hits,
    has_display_content,
    parse_json_stdout,
)
from fixtures import (
    EPUB_MIMETYPE,
    FixtureSpec,
    make_broken_opf,
    make_corrupt_truncated,
    make_malformed_html_and_scripts,
    make_minimal_empty,
    make_missing_container,
    make_path_traversal,
    make_realistic_book,
    make_rich_elements_css,
    make_unicode_cjk_emoji,
    make_valid_epub2,
    make_valid_epub3,
)
from harness import (
    CommandResult,
    TestContext,
    filter_tests,
    get_registered_tests,
    run_subprocess,
)

E2E_DIR = Path(__file__).resolve().parent


@dataclass
class SelfTestResult:
    name: str
    passed: bool
    duration_ms: float
    message: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "status": "PASS" if self.passed else "FAIL",
            "duration_ms": round(self.duration_ms, 2),
            "message": self.message,
        }


def _strip_bom(data: bytes) -> bytes:
    return data[3:] if data.startswith(b"\xef\xbb\xbf") else data


def _sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _validate_valid_epub(spec: FixtureSpec) -> None:
    assert zipfile.is_zipfile(spec.path), f"{spec.kind}: not a valid ZIP"
    with zipfile.ZipFile(spec.path, "r") as zf:
        assert zf.testzip() is None, f"{spec.kind}: ZIP CRC check failed"
        infos = zf.infolist()
        assert len(infos) >= 3, f"{spec.kind}: too few ZIP entries"

        # Entry 0 must be uncompressed mimetype with zero extra field
        m0 = infos[0]
        assert m0.filename == "mimetype", f"{spec.kind}: entry 0 is {m0.filename!r}, not 'mimetype'"
        assert m0.compress_type == zipfile.ZIP_STORED, f"{spec.kind}: mimetype must be ZIP_STORED"
        assert m0.extra == b"", f"{spec.kind}: mimetype extra field must be empty"
        assert zf.read("mimetype") == EPUB_MIMETYPE, f"{spec.kind}: mimetype bytes mismatch"

        # container.xml must parse and point to OPF in ZIP
        container_bytes = _strip_bom(zf.read("META-INF/container.xml"))
        c_root = ET.fromstring(container_bytes)
        rootfiles = [el for el in c_root.iter() if el.tag.endswith("rootfile")]
        assert len(rootfiles) == 1, f"{spec.kind}: expected 1 rootfile"
        opf_path = rootfiles[0].attrib["full-path"]
        assert opf_path in zf.namelist(), f"{spec.kind}: OPF {opf_path!r} not in ZIP"

        # OPF must parse and every spine itemref must resolve to an existing ZIP member
        opf_root = ET.fromstring(_strip_bom(zf.read(opf_path)))
        manifest: dict[str, str] = {}
        manifest_props: dict[str, str] = {}
        manifest_types: dict[str, str] = {}
        for el in opf_root.iter():
            if el.tag.endswith("item") and "id" in el.attrib and "href" in el.attrib:
                manifest[el.attrib["id"]] = el.attrib["href"]
                manifest_props[el.attrib["id"]] = el.attrib.get("properties", "")
                manifest_types[el.attrib["id"]] = el.attrib.get("media-type", "")

        opf_dir = posixpath.dirname(opf_path)
        itemrefs = [el for el in opf_root.iter() if el.tag.endswith("itemref")]
        assert len(itemrefs) >= 1, f"{spec.kind}: spine has no itemrefs"
        for ref in itemrefs:
            idref = ref.attrib["idref"]
            assert idref in manifest, f"{spec.kind}: spine idref {idref!r} not in manifest"
            decoded_href = urllib.parse.unquote(manifest[idref])
            member = posixpath.normpath(posixpath.join(opf_dir, decoded_href)) if opf_dir else decoded_href
            assert member in zf.namelist(), f"{spec.kind}: spine member {member!r} missing in ZIP"

        # Validate NCX / Nav XML if present in manifest
        for item_id, href in manifest.items():
            member = posixpath.normpath(posixpath.join(opf_dir, urllib.parse.unquote(href)))
            if manifest_types.get(item_id) == "application/x-dtbncx+xml":
                ncx_root = ET.fromstring(_strip_bom(zf.read(member)))
                assert any(el.tag.endswith("navMap") for el in ncx_root.iter()), (
                    f"{spec.kind}: NCX missing <navMap>"
                )
            if "nav" in manifest_props.get(item_id, "").split():
                nav_root = ET.fromstring(_strip_bom(zf.read(member)))
                assert any(el.tag.endswith("nav") for el in nav_root.iter()), (
                    f"{spec.kind}: EPUB 3 Nav missing <nav>"
                )

        # Verify all expected sentinels exist somewhere inside the archive
        combined_text = "\n".join(
            zf.read(name).decode("utf-8", errors="ignore")
            for name in zf.namelist()
            if name.endswith((".xhtml", ".html", ".xml", ".opf", ".ncx"))
        )
        for key, tok in spec.sentinels.items():
            assert tok in combined_text, f"{spec.kind}: sentinel {key}={tok!r} not found in archive"


def _st_valid_fixtures() -> None:
    with tempfile.TemporaryDirectory(prefix="kruthi_selftest_valid_") as td:
        root = Path(td)
        generators = [
            make_valid_epub2,
            make_valid_epub3,
            make_minimal_empty,
            make_malformed_html_and_scripts,
            make_unicode_cjk_emoji,
            make_rich_elements_css,
            make_realistic_book,
        ]
        for gen in generators:
            spec = gen(root)
            _validate_valid_epub(spec)


def _st_fixture_determinism() -> None:
    with tempfile.TemporaryDirectory(prefix="kruthi_selftest_det_") as td:
        d1 = Path(td) / "run1"
        d2 = Path(td) / "run2"
        d1.mkdir()
        d2.mkdir()
        for gen in (make_valid_epub2, make_valid_epub3, make_rich_elements_css, make_realistic_book):
            s1 = gen(d1)
            s2 = gen(d2)
            assert _sha256(s1.path) == _sha256(s2.path), f"{s1.kind} is not byte-for-byte deterministic"


def _st_malformed_and_edge_fixtures() -> None:
    with tempfile.TemporaryDirectory(prefix="kruthi_selftest_bad_") as td:
        root = Path(td)

        # corrupt_truncated must fail zipfile
        corrupt = make_corrupt_truncated(root)
        assert not zipfile.is_zipfile(corrupt.path), "corrupt_truncated should not be a valid ZIP"

        # missing_container must be valid ZIP without META-INF/container.xml
        missing = make_missing_container(root)
        assert zipfile.is_zipfile(missing.path)
        with zipfile.ZipFile(missing.path, "r") as zf:
            assert "META-INF/container.xml" not in zf.namelist()

        # broken_opf must fail XML parse
        broken = make_broken_opf(root)
        with zipfile.ZipFile(broken.path, "r") as zf:
            try:
                ET.fromstring(zf.read("OEBPS/content.opf"))
                raise AssertionError("broken_opf OPF unexpectedly parsed as valid XML")
            except ET.ParseError:
                pass

        # path_traversal (both variants) must contain '..'
        t_manifest = make_path_traversal(root, variant="manifest")
        with zipfile.ZipFile(t_manifest.path, "r") as zf:
            assert ".." in zf.read("OEBPS/content.opf").decode("utf-8")
        t_container = make_path_traversal(root, variant="container")
        with zipfile.ZipFile(t_container.path, "r") as zf:
            assert ".." in zf.read("META-INF/container.xml").decode("utf-8")

        # malformed_html_and_scripts must fail strict XML parse & contain all canaries
        mh = make_malformed_html_and_scripts(root)
        with zipfile.ZipFile(mh.path, "r") as zf:
            ch_bytes = zf.read("OEBPS/ch1.xhtml")
            try:
                ET.fromstring(ch_bytes)
                raise AssertionError("malformed_html_and_scripts ch1 unexpectedly parsed as strict XML")
            except ET.ParseError:
                pass
            ch_text = ch_bytes.decode("utf-8")
            for canary in mh.forbidden_tokens:
                assert canary in ch_text, f"Missing canary {canary!r} in malformed_html_and_scripts"

        # unicode_cjk_emoji must start with UTF-8 BOM and contain percent-encoded target
        uni = make_unicode_cjk_emoji(root)
        with zipfile.ZipFile(uni.path, "r") as zf:
            assert zf.read("OEBPS/ch1.xhtml").startswith(b"\xef\xbb\xbf")
            assert "OEBPS/chapter two.xhtml" in zf.namelist()


def _st_temp_dir_isolation_and_cleanup() -> None:
    dummy_bin = Path(sys.executable)
    # Normal exit cleans up
    with TestContext(test_id="ST.normal", binary_path=dummy_bin, build_profile="custom") as ctx:
        wdir = ctx.work_dir
        (wdir / "marker.txt").write_text("ok", encoding="utf-8")
        assert wdir.is_dir()
    assert not wdir.exists(), "TestContext failed to clean up work_dir on normal exit"

    # Exception cleans up when keep_temp=False
    wdir_err: Path | None = None
    try:
        with TestContext(test_id="ST.exc", binary_path=dummy_bin, build_profile="custom") as ctx:
            wdir_err = ctx.work_dir
            (wdir_err / "marker.txt").write_text("err", encoding="utf-8")
            raise RuntimeError("intentional")
    except RuntimeError:
        pass
    assert wdir_err is not None and not wdir_err.exists(), (
        "TestContext failed to clean up work_dir on exception"
    )

    # Exception preserves work_dir when keep_temp=True
    wdir_keep: Path | None = None
    try:
        with TestContext(
            test_id="ST.keep", binary_path=dummy_bin, build_profile="custom", keep_temp=True
        ) as ctx:
            wdir_keep = ctx.work_dir
            raise RuntimeError("intentional")
    except RuntimeError:
        pass
    assert wdir_keep is not None and wdir_keep.is_dir(), (
        "TestContext did not preserve work_dir when keep_temp=True on failure"
    )
    import shutil
    shutil.rmtree(wdir_keep, ignore_errors=True)


def _st_subprocess_codes_encoding_and_timeout() -> None:
    with tempfile.TemporaryDirectory(prefix="kruthi_selftest_proc_") as td:
        cwd = Path(td)
        # Exit codes 0, 1, 2, 3
        for code in (0, 1, 2, 3):
            res = run_subprocess([sys.executable, "-c", f"import sys; sys.exit({code})"], cwd=cwd, timeout=5.0)
            assert res.returncode == code and not res.timed_out

        # JSON stdout parsing
        res_j = run_subprocess(
            [sys.executable, "-c", 'import json; print(json.dumps({"ok": True, "n": 42}))'],
            cwd=cwd,
            timeout=5.0,
        )
        assert res_j.json() == {"ok": True, "n": 42}

        # Non-UTF-8 stderr bytes handled safely with replacement
        res_bin = run_subprocess(
            [sys.executable, "-c", "import sys; sys.stderr.buffer.write(b'bad\\xff\\xfeutf8\\n')"],
            cwd=cwd,
            timeout=5.0,
        )
        assert res_bin.returncode == 0
        assert "bad" in res_bin.stderr

        # Process-group timeout enforcement
        t0 = time.monotonic()
        res_to = run_subprocess(
            [sys.executable, "-c", "import time; time.sleep(10)"],
            cwd=cwd,
            timeout=0.25,
        )
        elapsed = time.monotonic() - t0
        assert res_to.timed_out, "Expected timed_out=True"
        assert elapsed < 2.0, f"Timeout took too long: {elapsed:.2f}s"


def _st_assertion_helpers() -> None:
    ok_res = CommandResult(["kruthi-cli"], 0, '{"page_count": 7, "pages": [{"runs": ["hi"]}]}', "", 1.0)
    assert_exit_code(ok_res, 0)
    assert_no_panic(ok_res)
    parsed = parse_json_stdout(ok_res)
    assert extract_page_count(parsed) == 7
    assert has_display_content(parsed)
    assert collect_strings(parsed) == ["hi"]

    # parse_json_stdout must reject non-RFC-8259 constants (NaN, Infinity, -Infinity)
    for bad_json in ('{"open_ms": NaN}', '{"open_ms": Infinity}', '{"open_ms": -Infinity}'):
        bad_res = CommandResult(["kruthi-cli"], 0, bad_json, "", 1.0)
        try:
            parse_json_stdout(bad_res)
            raise AssertionError(f"Expected parse_json_stdout to reject {bad_json}")
        except AssertionError as exc:
            assert "not valid JSON" in str(exc)

    # has_display_content must reject empty paginate outputs and metadata-only payloads
    assert not has_display_content({"book": "valid_epub3.epub", "chapter": 0, "page_count": 0, "pages": []})
    assert not has_display_content({"pages": [{"items": []}]})
    assert not has_display_content({"pages": [{"page_index": 0, "commands": []}]})
    assert has_display_content({"pages": [{"items": [{"text": "Hello"}]}]})
    assert has_display_content({"pages": [{"text": "Visible line"}]})

    # extract_page_count / extract_chapter_count accept integer values directly under pages/chapters
    assert extract_page_count({"pages": 5}) == 5
    assert extract_chapter_count({"chapters": 3}) == 3
    assert extract_chapter_count({"spine": ["a", "b", "c"]}) == 3
    assert extract_chapter_count({"chapter_count": 5}) == 5

    # extract_search_hits must ignore non-hit warning/error lists
    assert len(extract_search_hits({"results": [{"snippet": "x"}]})) == 1
    assert len(extract_search_hits([{"snippet": "x"}, {"snippet": "y"}])) == 2
    try:
        extract_search_hits({"error": "bad", "warnings": ["w1"]})
        raise AssertionError("Expected extract_search_hits to reject warnings-only payload")
    except AssertionError as exc:
        assert "Could not extract search hits" in str(exc)

    # Performance budget helper: passing & failing flat cases
    good_bench = {
        "open_ms": 4.2,
        "layout_ms": 3.1,
        "search_ms": 1.2,
        "page_turn_ms": 0.05,
        "rss_mb": 22.5,
        "passed": True,
    }
    matched = assert_performance_budgets(good_bench, enforce_thresholds=True)
    assert matched["open_ms"] == 4.2

    bad_bench = dict(good_bench, open_ms=25.0)
    try:
        assert_performance_budgets(bad_bench, enforce_thresholds=True)
        raise AssertionError("Expected assert_performance_budgets to fail when open_ms >= 20")
    except AssertionError as exc:
        assert "open_ms" in str(exc)

    # Budget/threshold container subtrees must be skipped so results take precedence
    budgets_and_results = {
        "budgets": {
            "open_ms": 20.0,
            "layout_ms": 10.0,
            "search_ms": 5.0,
            "page_turn_ms": 1.0,
            "memory_mb": 40.0,
        },
        "results": {
            "open_ms": 2.0,
            "layout_ms": 1.0,
            "search_ms": 0.5,
            "page_turn_ms": 0.1,
            "memory_mb": 15.0,
        },
    }
    m_br = assert_performance_budgets(budgets_and_results, enforce_thresholds=True)
    assert m_br["open_ms"] == 2.0 and m_br["memory_mb"] == 15.0

    # Non-finite floats must fail explicitly
    for bad_val in (float("nan"), float("inf")):
        try:
            assert_performance_budgets(dict(good_bench, open_ms=bad_val), enforce_thresholds=True)
            raise AssertionError(f"Expected assert_performance_budgets to reject {bad_val!r}")
        except AssertionError as exc:
            assert "Non-finite" in str(exc)

    # Nested metric objects: passing & budget violation
    nested_good = {
        "open": {"ms": 2.0},
        "layout": {"median_ms": 1.5},
        "search": {"ms": 0.8},
        "page_turn": {"us": 120.0},
    }
    m_nested = assert_performance_budgets(nested_good, enforce_thresholds=True)
    assert m_nested["open_ms"] == 2.0 and abs(m_nested["page_turn_ms"] - 0.12) < 1e-6

    nested_bad = {
        "open": {"ms": 25.0},
        "layout": {"ms": 1.5},
        "search": {"ms": 0.8},
        "page_turn": {"ms": 0.2},
    }
    try:
        assert_performance_budgets(nested_bad, enforce_thresholds=True)
        raise AssertionError("Expected nested metric budget violation to fail")
    except AssertionError as exc:
        assert "open_ms" in str(exc)

    # List-of-metrics objects: passing & budget violation
    list_good = {
        "benchmarks": [
            {"name": "open", "median_ms": 2.0},
            {"name": "layout", "median_ms": 1.5},
            {"name": "search", "median_ms": 0.8},
            {"name": "page_turn", "median_ms": 0.1},
        ]
    }
    m_list = assert_performance_budgets(list_good, enforce_thresholds=True)
    assert m_list["layout_ms"] == 1.5

    list_bad = {
        "benchmarks": [
            {"name": "open", "median_ms": 25.0},
            {"name": "layout", "median_ms": 1.5},
            {"name": "search", "median_ms": 0.8},
            {"name": "page_turn", "median_ms": 0.1},
        ]
    }
    try:
        assert_performance_budgets(list_bad, enforce_thresholds=True)
        raise AssertionError("Expected list-of-metrics budget violation to fail")
    except AssertionError as exc:
        assert "open_ms" in str(exc)

    # Arbitrary unrelated dummy JSON must fail when enforce_thresholds=True
    try:
        assert_performance_budgets({"a": 1, "b": 2, "c": 3, "d": 4}, enforce_thresholds=True)
        raise AssertionError("Expected dummy JSON with zero recognized metrics to fail")
    except AssertionError as exc:
        assert "No recognized performance metrics" in str(exc)

    # Panic detection
    panic_res = CommandResult(["kruthi-cli"], 101, "", "thread 'main' panicked at foo", 1.0)
    try:
        assert_no_panic(panic_res)
        raise AssertionError("Expected assert_no_panic to catch exit code 101")
    except AssertionError:
        pass


def _st_runner_cli_and_registry() -> None:
    tests = get_registered_tests()
    assert len(tests) >= 40, f"Expected >= 40 registered tests, got {len(tests)}"
    tiers_present = {tc.tier for tc in tests}
    assert tiers_present == {1, 2, 3, 4}, f"Expected tiers 1..4, got {tiers_present}"

    filtered = filter_tests(tests, tiers={1}, substring="epub2")
    assert len(filtered) >= 1 and all(tc.tier == 1 for tc in filtered)

    runner = E2E_DIR / "run_e2e.py"
    res_list = run_subprocess([sys.executable, str(runner), "--list", "--json"], cwd=E2E_DIR.parent, timeout=10.0)
    assert res_list.returncode == 0, f"--list --json failed: {res_list.stderr}"
    listed = json.loads(res_list.stdout)
    assert isinstance(listed, dict) and listed.get("count") == len(tests)

    res_dry = run_subprocess(
        [sys.executable, str(runner), "--dry-run", "--tier", "all", "--json"],
        cwd=E2E_DIR.parent,
        timeout=10.0,
    )
    assert res_dry.returncode == 0, f"--dry-run --json failed: {res_dry.stderr}"
    dry_data = json.loads(res_dry.stdout)
    assert dry_data.get("dry_run") is True and dry_data.get("selected_count") == len(tests)

    # Non-positive --timeout with --json emits structured JSON error and exits 2
    res_to = run_subprocess(
        [sys.executable, str(runner), "--timeout", "0", "--json"],
        cwd=E2E_DIR.parent,
        timeout=10.0,
    )
    assert res_to.returncode == 2, f"Expected exit 2 for --timeout 0 --json, got {res_to.returncode}"
    to_data = json.loads(res_to.stdout)
    assert to_data == {"error": "--timeout must be positive."}, f"Unexpected JSON error: {to_data!r}"


SELF_TESTS: list[tuple[str, Callable[[], None]]] = [
    ("valid_fixtures_spec_compliance", _st_valid_fixtures),
    ("fixture_sha256_determinism", _st_fixture_determinism),
    ("malformed_and_edge_fixtures", _st_malformed_and_edge_fixtures),
    ("temp_dir_isolation_and_cleanup", _st_temp_dir_isolation_and_cleanup),
    ("subprocess_codes_encoding_and_timeout", _st_subprocess_codes_encoding_and_timeout),
    ("assertion_helpers_and_budgets", _st_assertion_helpers),
    ("runner_cli_and_registry", _st_runner_cli_and_registry),
]


def run_self_tests() -> list[SelfTestResult]:
    """Execute all zero-binary self-tests and return structured results."""
    results: list[SelfTestResult] = []
    for name, fn in SELF_TESTS:
        t0 = time.monotonic()
        try:
            fn()
            results.append(SelfTestResult(name=name, passed=True, duration_ms=(time.monotonic() - t0) * 1000.0))
        except Exception as exc:  # noqa: BLE001
            results.append(
                SelfTestResult(
                    name=name,
                    passed=False,
                    duration_ms=(time.monotonic() - t0) * 1000.0,
                    message=f"{type(exc).__name__}: {exc}",
                )
            )
    return results
