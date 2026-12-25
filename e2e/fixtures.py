"""Deterministic on-the-fly EPUB 2 & EPUB 3 fixture generator (Python 3 stdlib only).

Generates spec-compliant EPUB 2, EPUB 3, Unicode, rich-CSS, realistic multi-chapter,
and intentionally malformed/edge-case EPUB archives into caller-provided temporary
directories. Zero binary blobs are committed to the repository.
"""

from __future__ import annotations

import struct
import zipfile
import zlib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

FIXED_ZIP_DATE = (2025, 1, 1, 0, 0, 0)
EPUB_MIMETYPE = b"application/epub+zip"


@dataclass(frozen=True)
class FixtureSpec:
    path: Path
    kind: str
    expected_title: str | None = None
    expected_author: str | None = None
    expected_language: str | None = None
    expected_chapters: int | None = None
    toc_labels: tuple[str, ...] = ()
    sentinels: dict[str, str] = field(default_factory=dict)
    forbidden_tokens: tuple[str, ...] = ()


def _png_chunk(chunk_type: bytes, data: bytes) -> bytes:
    length = struct.pack(">I", len(data))
    crc = struct.pack(">I", zlib.crc32(chunk_type + data) & 0xFFFFFFFF)
    return length + chunk_type + data + crc


def make_minimal_png(rgb: tuple[int, int, int] = (42, 108, 176)) -> bytes:
    """Emit a valid 1x1 RGB PNG using only Python stdlib struct + zlib."""
    sig = b"\x89PNG\r\n\x1a\n"
    ihdr = struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0)
    raw_scanline = bytes([0, rgb[0], rgb[1], rgb[2]])
    idat = zlib.compress(raw_scanline, level=9)
    return sig + _png_chunk(b"IHDR", ihdr) + _png_chunk(b"IDAT", idat) + _png_chunk(b"IEND", b"")


def write_epub_zip(
    path: Path,
    entries: list[tuple[str, bytes]],
    *,
    include_mimetype: bool = True,
    mimetype_bytes: bytes = EPUB_MIMETYPE,
    mimetype_compress_type: int = zipfile.ZIP_STORED,
) -> Path:
    """Write a deterministic EPUB ZIP archive.

    When `include_mimetype` is True, `mimetype` is written as entry 0 with
    `ZIP_STORED`, `extra=b""`, and `FIXED_ZIP_DATE` per the OCF/EPUB spec.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, mode="w") as zf:
        if include_mimetype:
            zi = zipfile.ZipInfo("mimetype", date_time=FIXED_ZIP_DATE)
            zi.compress_type = mimetype_compress_type
            zi.extra = b""
            zi.external_attr = 0o644 << 16
            zf.writestr(zi, mimetype_bytes)

        for name, data in entries:
            zi = zipfile.ZipInfo(name, date_time=FIXED_ZIP_DATE)
            zi.compress_type = zipfile.ZIP_DEFLATED
            zi.extra = b""
            zi.external_attr = 0o644 << 16
            zf.writestr(zi, data)
    return path


def _container_xml(opf_path: str) -> bytes:
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">\n'
        "  <rootfiles>\n"
        f'    <rootfile full-path="{opf_path}" media-type="application/oebps-package+xml"/>\n'
        "  </rootfiles>\n"
        "</container>\n"
    ).encode("utf-8")


# Shared chapters & metadata for EPUB 2 vs EPUB 3 parity fixtures
_PARITY_TITLE = "The Meridian Atlas"
_PARITY_AUTHOR = "Clara Vance"
_PARITY_LANG = "en"
_PARITY_TOC_LABELS = (
    "Chapter One: Harbor",
    "Section 1.1: Lantern",
    "Chapter Two: Observatory",
    "Chapter Three: Equinox",
)
_PARITY_SENTINELS = {
    "ch0_unique": "HARBOR_ASTROLABLE_SENTINEL",
    "ch1_unique": "OBSERVATORY_SEXTANT_SENTINEL",
    "ch2_unique": "EQUINOX_CHRONOMETER_SENTINEL",
    "common": "MERIDIAN_COMMON_MOTIF",
}

_PARITY_CSS = (
    "body { font-family: serif; line-height: 1.5; margin: 1em; }\n"
    "h1 { font-size: 1.8em; margin-bottom: 0.6em; }\n"
    "p { text-indent: 1.2em; margin-top: 0; margin-bottom: 0.5em; }\n"
).encode("utf-8")


def _parity_chapters() -> list[tuple[str, bytes]]:
    ch1 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE html>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en">\n'
        '<head><title>Chapter One: Harbor</title>'
        '<link rel="stylesheet" type="text/css" href="styles.css"/></head>\n'
        "<body>\n"
        "  <h1>Chapter One: Harbor</h1>\n"
        "  <p>At dawn the cartographers unpacked the HARBOR_ASTROLABLE_SENTINEL beside the stone pier "
        "and traced the MERIDIAN_COMMON_MOTIF across three folded charts of the northern archipelago.</p>\n"
        '  <h2 id="sec-lantern">Section 1.1: Lantern</h2>\n'
        "  <p>Steady tides carried the brass lantern reflections along the breakwater while every "
        "navigator recorded bearings, wind shifts, and harbor depths with meticulous care.</p>\n"
        "  <p>Before noon the crew verified each compass needle against the meridian line, ensuring "
        "that even slight magnetic drift would not disturb their coastal survey.</p>\n"
        "</body>\n</html>\n"
    ).encode("utf-8")

    ch2 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE html>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en">\n'
        '<head><title>Chapter Two: Observatory</title>'
        '<link rel="stylesheet" type="text/css" href="styles.css"/></head>\n'
        "<body>\n"
        "  <h1>Chapter Two: Observatory</h1>\n"
        "  <p>High on the limestone ridge stood the OBSERVATORY_SEXTANT_SENTINEL beneath a copper dome, "
        "aligned precisely with the MERIDIAN_COMMON_MOTIF engraved into the marble floor.</p>\n"
        "  <p>Astronomers logged transit timings by pendulum beat, comparing each star altitude against "
        "almanac tables printed decades earlier in the capital.</p>\n"
        "  <p>Clear winter air sharpened the horizon until distant headlands appeared like etched ink "
        "strokes above the silver sea.</p>\n"
        "</body>\n</html>\n"
    ).encode("utf-8")

    ch3 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE html>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en">\n'
        '<head><title>Chapter Three: Equinox</title>'
        '<link rel="stylesheet" type="text/css" href="styles.css"/></head>\n'
        "<body>\n"
        "  <h1>Chapter Three: Equinox</h1>\n"
        "  <p>When daylight balanced night the EQUINOX_CHRONOMETER_SENTINEL chimed across the courtyard, "
        "marking the final entry of the MERIDIAN_COMMON_MOTIF expedition journal.</p>\n"
        "  <p>Bound in linen and stamped with compass roses, the completed atlas awaited voyages yet "
        "uncharted beyond the outer reefs.</p>\n"
        "</body>\n</html>\n"
    ).encode("utf-8")

    colophon = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE html>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en">\n'
        '<head><title>Colophon</title>'
        '<link rel="stylesheet" type="text/css" href="styles.css"/></head>\n'
        "<body>\n"
        "  <h2>Colophon</h2>\n"
        "  <p>Set in traditional serif proportions for archival reading.</p>\n"
        "</body>\n</html>\n"
    ).encode("utf-8")

    return [
        ("OEBPS/ch1.xhtml", ch1),
        ("OEBPS/ch2.xhtml", ch2),
        ("OEBPS/ch3.xhtml", ch3),
        ("OEBPS/colophon.xhtml", colophon),
    ]


def make_valid_epub2(out_dir: Path) -> FixtureSpec:
    """Spec-compliant EPUB 2.0.1 with NCX nested TOC, cover, and non-linear spine item."""
    opf = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="bookid">\n'
        '  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">\n'
        f"    <dc:title>{_PARITY_TITLE}</dc:title>\n"
        f'    <dc:creator opf:role="aut">{_PARITY_AUTHOR}</dc:creator>\n'
        f"    <dc:language>{_PARITY_LANG}</dc:language>\n"
        '    <dc:identifier id="bookid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>\n'
        '    <meta name="cover" content="cover-img"/>\n'
        "  </metadata>\n"
        "  <manifest>\n"
        '    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>\n'
        '    <item id="css" href="styles.css" media-type="text/css"/>\n'
        '    <item id="cover-img" href="cover.png" media-type="image/png"/>\n'
        '    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch2" href="ch2.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch3" href="ch3.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="colophon" href="colophon.xhtml" media-type="application/xhtml+xml"/>\n'
        "  </manifest>\n"
        '  <spine toc="ncx">\n'
        '    <itemref idref="ch1"/>\n'
        '    <itemref idref="ch2"/>\n'
        '    <itemref idref="ch3"/>\n'
        '    <itemref idref="colophon" linear="no"/>\n'
        "  </spine>\n"
        "</package>\n"
    ).encode("utf-8")

    ncx = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">\n'
        "  <head>\n"
        '    <meta name="dtb:uid" content="urn:uuid:11111111-2222-3333-4444-555555555555"/>\n'
        '    <meta name="dtb:depth" content="2"/>\n'
        "  </head>\n"
        f"  <docTitle><text>{_PARITY_TITLE}</text></docTitle>\n"
        "  <navMap>\n"
        '    <navPoint id="np-1" playOrder="1">\n'
        "      <navLabel><text>Chapter One: Harbor</text></navLabel>\n"
        '      <content src="ch1.xhtml"/>\n'
        '      <navPoint id="np-1-1" playOrder="2">\n'
        "        <navLabel><text>Section 1.1: Lantern</text></navLabel>\n"
        '        <content src="ch1.xhtml#sec-lantern"/>\n'
        "      </navPoint>\n"
        "    </navPoint>\n"
        '    <navPoint id="np-2" playOrder="3">\n'
        "      <navLabel><text>Chapter Two: Observatory</text></navLabel>\n"
        '      <content src="ch2.xhtml"/>\n'
        "    </navPoint>\n"
        '    <navPoint id="np-3" playOrder="4">\n'
        "      <navLabel><text>Chapter Three: Equinox</text></navLabel>\n"
        '      <content src="ch3.xhtml"/>\n'
        "    </navPoint>\n"
        "  </navMap>\n"
        "</ncx>\n"
    ).encode("utf-8")

    entries = [
        ("META-INF/container.xml", _container_xml("OEBPS/content.opf")),
        ("OEBPS/content.opf", opf),
        ("OEBPS/toc.ncx", ncx),
        ("OEBPS/styles.css", _PARITY_CSS),
        ("OEBPS/cover.png", make_minimal_png()),
        *_parity_chapters(),
    ]
    path = write_epub_zip(out_dir / "valid_epub2.epub", entries)
    return FixtureSpec(
        path=path,
        kind="valid_epub2",
        expected_title=_PARITY_TITLE,
        expected_author=_PARITY_AUTHOR,
        expected_language=_PARITY_LANG,
        expected_chapters=3,
        toc_labels=_PARITY_TOC_LABELS,
        sentinels=dict(_PARITY_SENTINELS),
    )


def make_valid_epub3(out_dir: Path) -> FixtureSpec:
    """Spec-compliant EPUB 3.0 with Nav TOC, cover, and identical content to valid_epub2."""
    opf = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bookid">\n'
        '  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">\n'
        f"    <dc:title>{_PARITY_TITLE}</dc:title>\n"
        f"    <dc:creator>{_PARITY_AUTHOR}</dc:creator>\n"
        f"    <dc:language>{_PARITY_LANG}</dc:language>\n"
        '    <dc:identifier id="bookid">urn:uuid:11111111-2222-3333-4444-555555555555</dc:identifier>\n'
        '    <meta property="dcterms:modified">2025-01-01T00:00:00Z</meta>\n'
        "  </metadata>\n"
        "  <manifest>\n"
        '    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>\n'
        '    <item id="css" href="styles.css" media-type="text/css"/>\n'
        '    <item id="cover-img" href="cover.png" media-type="image/png" properties="cover-image"/>\n'
        '    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch2" href="ch2.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch3" href="ch3.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="colophon" href="colophon.xhtml" media-type="application/xhtml+xml"/>\n'
        "  </manifest>\n"
        '  <spine page-progression-direction="ltr">\n'
        '    <itemref idref="ch1"/>\n'
        '    <itemref idref="ch2"/>\n'
        '    <itemref idref="ch3"/>\n'
        '    <itemref idref="colophon" linear="no"/>\n'
        "  </spine>\n"
        "</package>\n"
    ).encode("utf-8")

    nav = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!DOCTYPE html>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">\n'
        "<head><title>Table of Contents</title></head>\n"
        "<body>\n"
        '  <nav epub:type="toc" id="toc">\n'
        "    <h1>Table of Contents</h1>\n"
        "    <ol>\n"
        '      <li><a href="ch1.xhtml">Chapter One: Harbor</a>\n'
        "        <ol>\n"
        '          <li><a href="ch1.xhtml#sec-lantern">Section 1.1: Lantern</a></li>\n'
        "        </ol>\n"
        "      </li>\n"
        '      <li><a href="ch2.xhtml">Chapter Two: Observatory</a></li>\n'
        '      <li><a href="ch3.xhtml">Chapter Three: Equinox</a></li>\n'
        "    </ol>\n"
        "  </nav>\n"
        "</body>\n</html>\n"
    ).encode("utf-8")

    entries = [
        ("META-INF/container.xml", _container_xml("OEBPS/package.opf")),
        ("OEBPS/package.opf", opf),
        ("OEBPS/nav.xhtml", nav),
        ("OEBPS/styles.css", _PARITY_CSS),
        ("OEBPS/cover.png", make_minimal_png()),
        *_parity_chapters(),
    ]
    path = write_epub_zip(out_dir / "valid_epub3.epub", entries)
    return FixtureSpec(
        path=path,
        kind="valid_epub3",
        expected_title=_PARITY_TITLE,
        expected_author=_PARITY_AUTHOR,
        expected_language=_PARITY_LANG,
        expected_chapters=3,
        toc_labels=_PARITY_TOC_LABELS,
        sentinels=dict(_PARITY_SENTINELS),
    )


def make_minimal_empty(out_dir: Path) -> FixtureSpec:
    """Minimal valid EPUB 3 with 1 empty chapter body and no Nav/NCX (spine fallback)."""
    opf = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">\n'
        '  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">\n'
        "    <dc:title>Minimal Empty Book</dc:title>\n"
        "    <dc:language>en</dc:language>\n"
        '    <dc:identifier id="uid">urn:uuid:empty-0001</dc:identifier>\n'
        '    <meta property="dcterms:modified">2025-01-01T00:00:00Z</meta>\n'
        "  </metadata>\n"
        "  <manifest>\n"
        '    <item id="ch1" href="empty.xhtml" media-type="application/xhtml+xml"/>\n'
        "  </manifest>\n"
        "  <spine>\n"
        '    <itemref idref="ch1"/>\n'
        "  </spine>\n"
        "</package>\n"
    ).encode("utf-8")

    empty_ch = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Empty</title></head>'
        "<body></body></html>\n"
    ).encode("utf-8")

    path = write_epub_zip(
        out_dir / "minimal_empty.epub",
        [
            ("META-INF/container.xml", _container_xml("OEBPS/content.opf")),
            ("OEBPS/content.opf", opf),
            ("OEBPS/empty.xhtml", empty_ch),
        ],
    )
    return FixtureSpec(
        path=path,
        kind="minimal_empty",
        expected_title="Minimal Empty Book",
        expected_language="en",
        expected_chapters=1,
    )


def make_corrupt_truncated(out_dir: Path) -> FixtureSpec:
    """Corrupt/truncated ZIP archive (missing central directory)."""
    valid_tmp = out_dir / "_tmp_for_truncate.epub"
    write_epub_zip(
        valid_tmp,
        [("META-INF/container.xml", _container_xml("OEBPS/content.opf"))],
    )
    raw = valid_tmp.read_bytes()
    valid_tmp.unlink()
    corrupt_path = out_dir / "corrupt_truncated.epub"
    corrupt_path.write_bytes(raw[:40])
    return FixtureSpec(path=corrupt_path, kind="corrupt_truncated")


def make_missing_container(out_dir: Path) -> FixtureSpec:
    """Valid ZIP archive missing META-INF/container.xml."""
    path = write_epub_zip(
        out_dir / "missing_container.epub",
        [("OEBPS/readme.txt", b"No container.xml present in this archive.\n")],
    )
    return FixtureSpec(path=path, kind="missing_container")


def make_broken_opf(out_dir: Path) -> FixtureSpec:
    """Valid ZIP and container.xml pointing to malformed XML OPF."""
    broken_opf = b'<?xml version="1.0"?><package><metadata><dc:title>Unclosed Title'
    path = write_epub_zip(
        out_dir / "broken_opf.epub",
        [
            ("META-INF/container.xml", _container_xml("OEBPS/content.opf")),
            ("OEBPS/content.opf", broken_opf),
        ],
    )
    return FixtureSpec(path=path, kind="broken_opf")


def make_path_traversal(
    out_dir: Path,
    *,
    variant: str = "manifest",
) -> FixtureSpec:
    """EPUB attempting directory traversal (`../../etc/passwd`)."""
    if variant == "container":
        entries = [
            ("META-INF/container.xml", _container_xml("../../etc/passwd")),
        ]
        filename = "path_traversal_container.epub"
    else:
        opf = (
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">\n'
            '  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">\n'
            "    <dc:title>Traversal Attempt</dc:title>\n"
            "    <dc:language>en</dc:language>\n"
            '    <dc:identifier id="uid">urn:uuid:traversal-0001</dc:identifier>\n'
            '    <meta property="dcterms:modified">2025-01-01T00:00:00Z</meta>\n'
            "  </metadata>\n"
            "  <manifest>\n"
            '    <item id="escape" href="../../etc/passwd" media-type="application/xhtml+xml"/>\n'
            "  </manifest>\n"
            "  <spine>\n"
            '    <itemref idref="escape"/>\n'
            "  </spine>\n"
            "</package>\n"
        ).encode("utf-8")
        entries = [
            ("META-INF/container.xml", _container_xml("OEBPS/content.opf")),
            ("OEBPS/content.opf", opf),
        ]
        filename = "path_traversal.epub"

    path = write_epub_zip(out_dir / filename, entries)
    return FixtureSpec(
        path=path,
        kind=f"path_traversal_{variant}",
        forbidden_tokens=("root:x:0:0", "/bin/bash", "/sbin/nologin"),
    )


def make_malformed_html_and_scripts(out_dir: Path) -> FixtureSpec:
    """Valid EPUB 3 with malformed HTML5 plus script/style/form/hidden/display:none canaries."""
    opf = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">\n'
        '  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">\n'
        "    <dc:title>Malformed HTML Recovery</dc:title>\n"
        "    <dc:creator>Resilience Tester</dc:creator>\n"
        "    <dc:language>en</dc:language>\n"
        '    <dc:identifier id="uid">urn:uuid:malformed-html-0001</dc:identifier>\n'
        '    <meta property="dcterms:modified">2025-01-01T00:00:00Z</meta>\n'
        "  </metadata>\n"
        "  <manifest>\n"
        '    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>\n'
        "  </manifest>\n"
        "  <spine>\n"
        '    <itemref idref="ch1"/>\n'
        "  </spine>\n"
        "</package>\n"
    ).encode("utf-8")

    # Intentionally NOT well-formed XML: unclosed tags, bare &, mismatched nesting
    malformed_html = (
        "<!DOCTYPE html>\n"
        "<html>\n"
        "<head><title>Recovery Chapter</title>\n"
        "<style>.hidden-rule { content: 'LEAK_STYLE_CANARY_991'; }</style>\n"
        "<script>var secret = 'LEAK_SCRIPT_CANARY_992';</script>\n"
        "</head>\n"
        "<body>\n"
        "  <h1>Recovery & Resilience\n"
        "  <p>Opening paragraph with <b>unclosed bold and <i>mismatched italic</b></i>\n"
        "  <div><span>VISIBLE_RECOVERY_SENTINEL_777</div></span>\n"
        "  <script>console.log('LEAK_BODY_SCRIPT_CANARY_993');</script>\n"
        '  <form action="/submit"><input type="text" value="LEAK_FORM_INPUT_994">'
        "<button>LEAK_FORM_BUTTON_995</button></form>\n"
        "  <div hidden>LEAK_HIDDEN_ATTR_CANARY_996</div>\n"
        '  <p style="display:none">LEAK_DISPLAY_NONE_CANARY_997</p>\n'
        "  <p>Trailing visible prose after stripped elements.\n"
        "</body>\n"
    ).encode("utf-8")

    path = write_epub_zip(
        out_dir / "malformed_html_and_scripts.epub",
        [
            ("META-INF/container.xml", _container_xml("OEBPS/content.opf")),
            ("OEBPS/content.opf", opf),
            ("OEBPS/ch1.xhtml", malformed_html),
        ],
    )
    return FixtureSpec(
        path=path,
        kind="malformed_html_and_scripts",
        expected_title="Malformed HTML Recovery",
        expected_author="Resilience Tester",
        expected_language="en",
        expected_chapters=1,
        sentinels={"visible": "VISIBLE_RECOVERY_SENTINEL_777"},
        forbidden_tokens=(
            "LEAK_STYLE_CANARY_991",
            "LEAK_SCRIPT_CANARY_992",
            "LEAK_BODY_SCRIPT_CANARY_993",
            "LEAK_FORM_INPUT_994",
            "LEAK_FORM_BUTTON_995",
            "LEAK_HIDDEN_ATTR_CANARY_996",
            "LEAK_DISPLAY_NONE_CANARY_997",
        ),
    )


def make_unicode_cjk_emoji(out_dir: Path) -> FixtureSpec:
    """EPUB 3 with UTF-8 BOM, accented Latin, CJK, RTL Arabic, emoji, and percent-encoded href."""
    bom = b"\xef\xbb\xbf"
    opf = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">\n'
        '  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">\n'
        "    <dc:title>Café &amp; 日本語 Atlas 🚀</dc:title>\n"
        "    <dc:creator>Renée Müller</dc:creator>\n"
        "    <dc:language>mul</dc:language>\n"
        '    <dc:identifier id="uid">urn:uuid:unicode-0001</dc:identifier>\n'
        '    <meta property="dcterms:modified">2025-01-01T00:00:00Z</meta>\n'
        "  </metadata>\n"
        "  <manifest>\n"
        '    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch2" href="chapter%20two.xhtml" media-type="application/xhtml+xml"/>\n'
        "  </manifest>\n"
        "  <spine>\n"
        '    <itemref idref="ch1"/>\n'
        '    <itemref idref="ch2"/>\n'
        "  </spine>\n"
        "</package>\n"
    ).encode("utf-8")

    ch1 = bom + (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Unicode Chapter 1</title></head>\n'
        "<body>\n"
        "  <h1>Multilingual Reading</h1>\n"
        "  <p>Accented Latin: café résumé naïve Über.</p>\n"
        "  <p>CJK samples: 日本語電子書籍テスト and 中文排版测试 and 한국어.</p>\n"
        "  <p>RTL Arabic: مرحبا بالعالم.</p>\n"
        "  <p>Emoji sequences: 📚 ✨ 🚀 👩‍💻.</p>\n"
        "</body></html>\n"
    ).encode("utf-8")

    ch2 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Chapter Two</title></head>\n'
        "<body>\n"
        "  <h1>Percent Encoded Path</h1>\n"
        "  <p>Loaded cleanly from PERCENT_ENCODED_CHAPTER_SENTINEL inside chapter two.</p>\n"
        "</body></html>\n"
    ).encode("utf-8")

    path = write_epub_zip(
        out_dir / "unicode_cjk_emoji.epub",
        [
            ("META-INF/container.xml", bom + _container_xml("OEBPS/content.opf")),
            ("OEBPS/content.opf", bom + opf),
            ("OEBPS/ch1.xhtml", ch1),
            ("OEBPS/chapter two.xhtml", ch2),
        ],
    )
    return FixtureSpec(
        path=path,
        kind="unicode_cjk_emoji",
        expected_title="Café & 日本語 Atlas 🚀",
        expected_author="Renée Müller",
        expected_language="mul",
        expected_chapters=2,
        sentinels={
            "latin": "résumé",
            "cjk": "日本語電子書籍テスト",
            "arabic": "مرحبا",
            "emoji": "🚀",
            "percent_path": "PERCENT_ENCODED_CHAPTER_SENTINEL",
        },
    )


def _generate_prose_paragraphs(seed_tag: str, word_count: int) -> str:
    """Deterministically generate realistic multi-paragraph prose of ~word_count words."""
    vocab = [
        "lantern", "harbor", "compass", "velvet", "chronicle", "archipelago",
        "meridian", "telescope", "manuscript", "parchment", "library", "horizon",
        "windward", "astrolabe", "voyage", "starlight", "timber", "currents",
        "quietly", "across", "beneath", "through", "beyond", "toward",
        "charted", "measured", "studied", "gathered", "preserved", "recorded",
        "distant", "steady", "ancient", "slender", "northern", "silver",
    ]
    paragraphs: list[str] = []
    words_emitted = 0
    p_idx = 0
    while words_emitted < word_count:
        p_words: list[str] = []
        target_p_len = min(75, word_count - words_emitted)
        for i in range(target_p_len):
            w = vocab[(p_idx * 17 + i * 7 + len(seed_tag)) % len(vocab)]
            if i == 0:
                w = w.capitalize()
            if i > 0 and i % 14 == 0 and i < target_p_len - 1:
                w = w + "."
                p_words.append(w)
                continue
            p_words.append(w)
        sentence = " ".join(p_words)
        if not sentence.endswith("."):
            sentence += "."
        paragraphs.append(f"  <p>{sentence}</p>")
        words_emitted += target_p_len
        p_idx += 1
    return "\n".join(paragraphs)


def make_rich_elements_css(out_dir: Path) -> FixtureSpec:
    """5-chapter EPUB 3 with external/embedded/inline CSS, rich HTML elements, and long prose."""
    opf = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">\n'
        '  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">\n'
        "    <dc:title>Typography &amp; Structure Compendium</dc:title>\n"
        "    <dc:creator>Aldous Mercer</dc:creator>\n"
        "    <dc:language>en</dc:language>\n"
        '    <dc:identifier id="uid">urn:uuid:rich-css-0001</dc:identifier>\n'
        '    <meta property="dcterms:modified">2025-01-01T00:00:00Z</meta>\n'
        "  </metadata>\n"
        "  <manifest>\n"
        '    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>\n'
        '    <item id="css" href="styles/book.css" media-type="text/css"/>\n'
        '    <item id="cover-img" href="images/cover.png" media-type="image/png" properties="cover-image"/>\n'
        '    <item id="fig1" href="images/fig1.png" media-type="image/png"/>\n'
        '    <item id="ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch2" href="text/ch2.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch3" href="text/ch3.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch4" href="text/ch4.xhtml" media-type="application/xhtml+xml"/>\n'
        '    <item id="ch5" href="text/ch5.xhtml" media-type="application/xhtml+xml"/>\n'
        "  </manifest>\n"
        "  <spine>\n"
        '    <itemref idref="ch1"/>\n'
        '    <itemref idref="ch2"/>\n'
        '    <itemref idref="ch3"/>\n'
        '    <itemref idref="ch4"/>\n'
        '    <itemref idref="ch5"/>\n'
        "  </spine>\n"
        "</package>\n"
    ).encode("utf-8")

    nav = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">\n'
        "<head><title>Contents</title></head>\n"
        '<body><nav epub:type="toc"><ol>\n'
        '  <li><a href="text/ch1.xhtml">Chapter 1: Long Prose</a></li>\n'
        '  <li><a href="text/ch2.xhtml">Chapter 2: Blockquotes and Lists</a></li>\n'
        '  <li><a href="text/ch3.xhtml">Chapter 3: Tables and Code</a></li>\n'
        '  <li><a href="text/ch4.xhtml">Chapter 4: Figures and Footnotes</a></li>\n'
        '  <li><a href="text/ch5.xhtml">Chapter 5: Line-Breaking Stress</a></li>\n'
        "</ol></nav></body></html>\n"
    ).encode("utf-8")

    book_css = (
        "body { font-family: Georgia, serif; line-height: 1.45; margin: 1.2em; }\n"
        "h1, h2, h3 { break-after: avoid; margin-top: 1.2em; }\n"
        "blockquote { margin-left: 2em; font-style: italic; break-inside: avoid; }\n"
        ".suppressed { display: none !important; }\n"
        "pre { font-family: monospace; margin: 1em 0; }\n"
        "table { width: 100%; border-collapse: collapse; }\n"
    ).encode("utf-8")

    ch1 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml">\n'
        '<head><title>Chapter 1: Long Prose</title>'
        '<link rel="stylesheet" type="text/css" href="../styles/book.css"/>'
        "<style>p.lead { text-indent: 0; font-weight: bold; }</style></head>\n"
        "<body>\n"
        "  <h1>Chapter 1: Long Prose</h1>\n"
        '  <p class="lead" style="margin-bottom: 1em;">RICH_HEADING_PROSE_SENTINEL opens the '
        "extended typography chapter designed to span multiple pages across viewports.</p>\n"
        '  <p class="suppressed">RICH_CSS_HIDDEN_CANARY_881</p>\n'
        f"{_generate_prose_paragraphs('ch1', 1500)}\n"
        "</body></html>\n"
    ).encode("utf-8")

    ch2 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml">\n'
        '<head><title>Chapter 2: Blockquotes and Lists</title>'
        '<link rel="stylesheet" type="text/css" href="../styles/book.css"/></head>\n'
        "<body>\n"
        "  <h1>Chapter 2: Blockquotes and Lists</h1>\n"
        "  <h2>Selected Epigraph</h2>\n"
        "  <blockquote><p>RICH_BLOCKQUOTE_SENTINEL: Good typography is invisible until it breaks.</p></blockquote>\n"
        "  <h3>Ordered and Unordered Lists</h3>\n"
        "  <ul><li>First bullet with <strong>bold</strong> and <em>italic</em></li>"
        "<li>RICH_LIST_ITEM_SENTINEL second bullet</li></ul>\n"
        "  <ol><li>Step one</li><li>Step two</li></ol>\n"
        "  <hr/>\n"
        f"{_generate_prose_paragraphs('ch2', 250)}\n"
        "</body></html>\n"
    ).encode("utf-8")

    ch3 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml">\n'
        '<head><title>Chapter 3: Tables and Code</title>'
        '<link rel="stylesheet" type="text/css" href="../styles/book.css"/></head>\n'
        "<body>\n"
        "  <h1>Chapter 3: Tables and Code</h1>\n"
        "  <table><thead><tr><th>Metric</th><th>Value</th></tr></thead>\n"
        "  <tbody><tr><td>Budget</td><td>RICH_TABLE_CELL_SENTINEL</td></tr></tbody></table>\n"
        "  <pre><code>fn knuth_plass() { let _ = \"RICH_CODE_BLOCK_SENTINEL\"; }</code></pre>\n"
        f"{_generate_prose_paragraphs('ch3', 250)}\n"
        "</body></html>\n"
    ).encode("utf-8")

    ch4 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">\n'
        '<head><title>Chapter 4: Figures and Footnotes</title>'
        '<link rel="stylesheet" type="text/css" href="../styles/book.css"/></head>\n'
        "<body>\n"
        "  <h1>Chapter 4: Figures and Footnotes</h1>\n"
        '  <p>Refer to Figure 1<sup><a href="#fn1">1</a></sup> for the layout diagram.</p>\n'
        '  <figure><img src="../images/fig1.png" alt="Layout Diagram"/><figcaption>Figure 1</figcaption></figure>\n'
        '  <aside id="fn1" epub:type="footnote"><p>RICH_FOOTNOTE_SENTINEL explanatory note.</p></aside>\n'
        f"{_generate_prose_paragraphs('ch4', 250)}\n"
        "</body></html>\n"
    ).encode("utf-8")

    long_token = "Supercalifragilistic" * 6  # 120-char unbreakable token
    ch5 = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml">\n'
        '<head><title>Chapter 5: Line-Breaking Stress</title>'
        '<link rel="stylesheet" type="text/css" href="../styles/book.css"/></head>\n'
        "<body>\n"
        "  <h1>Chapter 5: Line-Breaking Stress</h1>\n"
        f"  <p>RICH_STRESS_SENTINEL with long unbreakable token {long_token} and hyphenated-compound-words.</p>\n"
        f"{_generate_prose_paragraphs('ch5', 300)}\n"
        "</body></html>\n"
    ).encode("utf-8")

    path = write_epub_zip(
        out_dir / "rich_elements_css.epub",
        [
            ("META-INF/container.xml", _container_xml("EPUB/package.opf")),
            ("EPUB/package.opf", opf),
            ("EPUB/nav.xhtml", nav),
            ("EPUB/styles/book.css", book_css),
            ("EPUB/images/cover.png", make_minimal_png((30, 60, 90))),
            ("EPUB/images/fig1.png", make_minimal_png((180, 90, 40))),
            ("EPUB/text/ch1.xhtml", ch1),
            ("EPUB/text/ch2.xhtml", ch2),
            ("EPUB/text/ch3.xhtml", ch3),
            ("EPUB/text/ch4.xhtml", ch4),
            ("EPUB/text/ch5.xhtml", ch5),
        ],
    )
    return FixtureSpec(
        path=path,
        kind="rich_elements_css",
        expected_title="Typography & Structure Compendium",
        expected_author="Aldous Mercer",
        expected_language="en",
        expected_chapters=5,
        toc_labels=(
            "Chapter 1: Long Prose",
            "Chapter 2: Blockquotes and Lists",
            "Chapter 3: Tables and Code",
            "Chapter 4: Figures and Footnotes",
            "Chapter 5: Line-Breaking Stress",
        ),
        sentinels={
            "heading_prose": "RICH_HEADING_PROSE_SENTINEL",
            "blockquote": "RICH_BLOCKQUOTE_SENTINEL",
            "list_item": "RICH_LIST_ITEM_SENTINEL",
            "table_cell": "RICH_TABLE_CELL_SENTINEL",
            "code_block": "RICH_CODE_BLOCK_SENTINEL",
            "footnote": "RICH_FOOTNOTE_SENTINEL",
            "stress": "RICH_STRESS_SENTINEL",
        },
        forbidden_tokens=("RICH_CSS_HIDDEN_CANARY_881",),
    )


def make_realistic_book(out_dir: Path) -> FixtureSpec:
    """12-chapter realistic EPUB 3 (~24,000 words) with nested Part->Chapter TOC & sentinels."""
    num_chapters = 12
    words_per_ch = 2000

    manifest_items = [
        '    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>',
        '    <item id="css" href="styles.css" media-type="text/css"/>',
        '    <item id="cover-img" href="cover.png" media-type="image/png" properties="cover-image"/>',
    ]
    spine_refs = []
    entries: list[tuple[str, bytes]] = []
    sentinels: dict[str, str] = {
        "recurring_motif": "VELVET_COMPASS_MOTIF",
        "multiword_phrase": "northern lighthouse keeper",
    }

    for i in range(num_chapters):
        ch_num = i + 1
        cid = f"ch{ch_num:02d}"
        href = f"{cid}.xhtml"
        manifest_items.append(
            f'    <item id="{cid}" href="{href}" media-type="application/xhtml+xml"/>'
        )
        spine_refs.append(f'    <itemref idref="{cid}"/>')
        unique_tok = f"REALISTIC_CHAPTER_{ch_num:02d}_SENTINEL"
        sentinels[f"ch{i}"] = unique_tok

        extra_phrase = (
            " The northern lighthouse keeper recorded every signal." if i in (0, 5, 11) else ""
        )
        body = (
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en">\n'
            f'<head><title>Chapter {ch_num}</title>'
            '<link rel="stylesheet" type="text/css" href="styles.css"/></head>\n'
            "<body>\n"
            f"  <h1>Chapter {ch_num}: Crossing {ch_num}</h1>\n"
            f"  <p>Entry {unique_tok} echoes the VELVET_COMPASS_MOTIF across the archipelago.{extra_phrase}</p>\n"
            f"{_generate_prose_paragraphs(cid, words_per_ch)}\n"
            "</body></html>\n"
        ).encode("utf-8")
        entries.append((f"OEBPS/{href}", body))

    opf = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">\n'
        '  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">\n'
        "    <dc:title>Chronicles of the Twelve Crossings</dc:title>\n"
        "    <dc:creator>Eleanor Sterling</dc:creator>\n"
        "    <dc:language>en</dc:language>\n"
        '    <dc:identifier id="uid">urn:uuid:realistic-book-0012</dc:identifier>\n'
        '    <meta property="dcterms:modified">2025-01-01T00:00:00Z</meta>\n'
        "  </metadata>\n"
        "  <manifest>\n"
        + "\n".join(manifest_items)
        + "\n  </manifest>\n"
        "  <spine>\n"
        + "\n".join(spine_refs)
        + "\n  </spine>\n"
        "</package>\n"
    ).encode("utf-8")

    part_blocks = []
    toc_labels: list[str] = []
    for p_idx in range(3):
        part_title = f"Part {p_idx + 1}"
        toc_labels.append(part_title)
        start_ch = p_idx * 4 + 1
        ch_links = []
        for c in range(start_ch, start_ch + 4):
            label = f"Chapter {c}: Crossing {c}"
            toc_labels.append(label)
            ch_links.append(f'        <li><a href="ch{c:02d}.xhtml">{label}</a></li>')
        part_blocks.append(
            f'      <li><a href="ch{start_ch:02d}.xhtml">{part_title}</a>\n'
            "        <ol>\n"
            + "\n".join(ch_links)
            + "\n        </ol>\n      </li>"
        )

    nav = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">\n'
        "<head><title>Table of Contents</title></head>\n"
        '<body><nav epub:type="toc"><ol>\n'
        + "\n".join(part_blocks)
        + "\n</ol></nav></body></html>\n"
    ).encode("utf-8")

    all_entries = [
        ("META-INF/container.xml", _container_xml("OEBPS/package.opf")),
        ("OEBPS/package.opf", opf),
        ("OEBPS/nav.xhtml", nav),
        ("OEBPS/styles.css", _PARITY_CSS),
        ("OEBPS/cover.png", make_minimal_png((20, 45, 70))),
        *entries,
    ]
    path = write_epub_zip(out_dir / "realistic_book.epub", all_entries)
    return FixtureSpec(
        path=path,
        kind="realistic_book",
        expected_title="Chronicles of the Twelve Crossings",
        expected_author="Eleanor Sterling",
        expected_language="en",
        expected_chapters=num_chapters,
        toc_labels=tuple(toc_labels),
        sentinels=sentinels,
    )


FIXTURE_CATALOG: dict[str, Callable[[Path], FixtureSpec]] = {
    "valid_epub2": make_valid_epub2,
    "valid_epub3": make_valid_epub3,
    "minimal_empty": make_minimal_empty,
    "corrupt_truncated": make_corrupt_truncated,
    "missing_container": make_missing_container,
    "broken_opf": make_broken_opf,
    "path_traversal": make_path_traversal,
    "malformed_html_and_scripts": make_malformed_html_and_scripts,
    "unicode_cjk_emoji": make_unicode_cjk_emoji,
    "rich_elements_css": make_rich_elements_css,
    "realistic_book": make_realistic_book,
}
