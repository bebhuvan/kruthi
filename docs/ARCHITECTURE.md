# Vellum — Architecture & Engineering Specification

> **Ethos:** Extremely lean. Zero bloat, zero WebView shells, zero gimmicks. Pure performance and maintainable Rust muscle.

---

## 1. Strategic Decisions

1. **No WebView / No Browser Shells:** No Electron, no Tauri, no Capacitor. Books do not need a full web browser—they need world-class typesetting, deterministic pagination, low memory usage, and instant search.
2. **Shared Rust Core (`libvellum`) + Native Frontends:**
   - The entire engine (EPUB parsing, CSS cascade, Knuth-Plass typesetting, pagination, full-text search, highlights/notes, local-first sync, and AI) lives in a platform-independent Rust workspace.
   - Frontends (Linux GTK4 / Windows WinUI / macOS & iOS SwiftUI / Android Jetpack Compose / Web WASM+Canvas, or a pure Rust GPU UI) consume `vellum-core` via FFI (UniFFI / C ABI / WASM).
3. **EPUB First, Format-Agnostic Boundaries:**
   - v1 solves reflowable **EPUB 2 & EPUB 3** to perfection.
   - Core traits (`BookSource`, `Locator`, `HighlightAnchor`, `SearchDocument`) are format-agnostic so a separate PDF engine (e.g., PDFium/MuPDF) can be added in v2 without rewriting storage, sync, search, or AI.

---

## 2. Hard Performance Budgets

Every milestone must be verified against a generated stress-test EPUB (e.g., 100 chapters, ~3,000 pages / ~1,000,000 words) via `vellum-cli bench`:

| Metric | Target |
| :--- | :--- |
| Open EPUB & parse metadata + spine + TOC | **< 20 ms** |
| Parse + typeset + paginate a standard chapter | **< 10 ms** |
| Full-text search across an entire book | **< 5 ms** |
| Page turn / display-list lookup | **< 1 ms** |
| Core engine steady-state memory | **< 40 MB** |

---

## 3. Lean Workspace Architecture

Keep the workspace minimal—6 focused crates with strict one-way dependencies and zero circular coupling:

```text
vellum/
├── Cargo.toml
├── README.md
├── docs/
│   └── ARCHITECTURE.md
└── crates/
    ├── vellum-epub/      # EPUB 2 & 3 container, OPF, TOC, HTML5 -> clean Document IR, CSS cascade
    ├── vellum-layout/    # Knuth-Plass line breaking, pagination, display lists, canonical locators
    ├── vellum-store/     # SQLite + FTS5 full-text search, library, highlights, notes, sync op-log
    ├── vellum-ai/        # Multi-provider BYOK/local AI, dynamic model IDs, spoiler-free context
    ├── vellum-core/      # Unified engine facade (FFI / UniFFI / WASM ready)
    └── vellum-cli/       # CLI inspector, stress-EPUB generator, and microsecond benchmark suite
```

### Dependency Graph

```text
vellum-cli ──▶ vellum-core ──┬──▶ vellum-epub
                             ├──▶ vellum-layout ──▶ vellum-epub (IR types)
                             ├──▶ vellum-store
                             └──▶ vellum-ai
```

---

## 4. Reuse vs. Build Ourselves

### Battle-Tested Open-Source Components to Reuse
Keep `Cargo.toml` lean—audit every crate, avoid bloated transitive dependency trees:
- **ZIP / Container:** `zip` (random-access streaming without unpacking to disk)
- **XML (OPF / NCX / container.xml):** `roxmltree` (zero-copy, fast)
- **HTML5 Parsing:** `html5ever` (Servo's spec-compliant HTML5 parser) or `tl` / `scraper` (prefer `html5ever` for spec compliance on real-world malformed EPUBs)
- **CSS Parsing:** `cssparser` (or lean book-subset CSS parser built on `cssparser`)
- **Storage & Search:** `rusqlite` with `bundled` SQLite + `FTS5` (zero external system dependency, millisecond full-text search)
- **Serialization & IDs:** `serde`, `serde_json`, `uuid` (or ULID/UUIDv7 for time-ordered sync ops)
- **HTTP / Streaming (AI):** `ureq` or `reqwest` (keep lean—minimal features, `rustls-tls`)

### What We Build & Maintain Ourselves (Core IP)
1. **Clean Book Document IR (`vellum-epub`):**
   - Strips web-app noise while preserving semantic book structure: headings, paragraphs, inline spans (bold/italic/code/superscript/links), blockquotes, lists, tables, images, footnotes/asides, and chapter breaks.
   - Book-specific CSS cascade that cleanly merges publisher styles with user overrides (font family, size, line height, margins, themes).
2. **Knuth-Plass Typesetting & Pagination Engine (`vellum-layout`):**
   - Optimal paragraph line breaking (Knuth-Plass dynamic programming with configurable glue/penalty/demerits and greedy fallback for pathological lines).
   - Widow/orphan control, `keep-with-next` for headings, clean page breaks, and deterministic page numbering across a viewport `(width, height, font_metrics)`.
   - Outputs a renderer-agnostic **Page Display List** (positioned text runs, rules, images, hit-testable character spans) so any native frontend (Metal, Vulkan, Direct2D, Skia, Vello, Canvas) can render at 120fps.
   - **Resilient Locators & Highlight Anchoring:** Byte/char offsets + chapter index + EPUB CFI string + text-quote context (`prefix`, `exact`, `suffix`) so highlights never break on reflow or font-size changes.
3. **Local-First Store & Sync Op-Log (`vellum-store`):**
   - SQLite schema for `books`, `chapters_fts` (FTS5 virtual table with BM25 ranking & snippet extraction), `reading_progress`, `highlights`, `notes`, and `sync_ops` (append-only, timestamped/HLC-ordered operations for conflict-free sync across devices via WebDAV/S3/self-hosted later).
4. **Book-Native, Future-Proof AI (`vellum-ai`):**
   - Unified `AiProvider` trait supporting: **OpenAI**, **Anthropic**, **Google Gemini**, **OpenRouter**, and **any OpenAI-compatible local/custom endpoint** (Ollama, LM Studio, vLLM).
   - **Zero-hardcoded model lock-in:** Dynamic `/models` catalog fetching + free-text arbitrary model IDs so new models work immediately without app updates.
   - **Spoiler-Free Context Builder:** Strictly bounds context retrieval (chapter text + FTS search hits + user highlights) to `<= current_reading_locator` by default, preventing AI spoilers.

---

## 5. Backend Build Milestones

1. **M1 — Workspace & `vellum-epub`:**
   - Cargo workspace setup with release optimization (`lto = "thin"`, `codegen-units = 1`).
   - Full EPUB 2 & 3 reader: `META-INF/container.xml`, OPF metadata/manifest/spine, NCX & EPUB3 Nav TOC, resource lookup, HTML5 → `Document` IR, book CSS cascade.
   - Synthetic EPUB generator for unit tests and large stress-test books.
2. **M2 — `vellum-layout`:**
   - Pluggable `TextMeasurer` trait (with fast deterministic monospace/proportional metrics for headless layout & tests, ready for HarfBuzz/Parley shaping in native shells).
   - Knuth-Plass optimal line-breaking algorithm + pagination engine (widow/orphan control, heading keep-with-next).
   - Display list output + hit-testing + resilient `Locator` / `HighlightAnchor` resolution.
3. **M3 — `vellum-store`:**
   - SQLite + FTS5 library, chapter indexing, sub-5ms full-text search with snippets, reading state, highlights/notes CRUD, and append-only sync op-log export/merge.
4. **M4 — `vellum-ai`:**
   - Provider-agnostic client (OpenAI, Anthropic, Gemini, OpenRouter, Ollama/OpenAI-compatible), dynamic model listing + custom model IDs, streaming support, and spoiler-free book context assembly.
   - Thorough unit tests using local mock HTTP/trait tests (no real API keys required to test).
5. **M5 — `vellum-core` & `vellum-cli` Verification:**
   - Unified `VellumEngine` API integrating all crates.
   - `vellum-cli` commands (`inspect`, `paginate`, `search`, `bench`) verifying all performance budgets on a generated 3,000-page stress EPUB.
   - Zero warnings under `cargo clippy --workspace --all-targets -- -D warnings`, 100% passing `cargo test --workspace`.
