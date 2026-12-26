# Kruthi — Architecture & Engineering Specification

> **Ethos:** Extremely lean. Zero bloat, zero WebView shells, zero gimmicks. Pure performance and maintainable Rust muscle.

---

## 1. Strategic Decisions

1. **No WebView / No Browser Shells:** No Electron, no Tauri, no Capacitor. Books do not need a full web browser—they need world-class typesetting, deterministic pagination, low memory usage, and instant search.
2. **Shared Rust Core (`libkruthi`) + Native Frontends:**
   - The entire engine (EPUB parsing, CSS cascade, Knuth-Plass typesetting, pagination, full-text search, highlights/notes, local-first sync, and AI) lives in a platform-independent Rust workspace.
   - The desktop app (`kruthi-app`) is Rust as well and draws every screen itself, so it looks the same on Linux, Windows and macOS. The Android app (`kruthi-android`) is the same code with screens made for a phone. Other frontends can use `kruthi-core` the same way or through FFI (UniFFI / C ABI / WASM).
3. **EPUB First, Format-Agnostic Boundaries:**
   - v1 solves reflowable **EPUB 2 & EPUB 3** to perfection.
   - Core traits (`BookSource`, `Locator`, `HighlightAnchor`, `SearchDocument`) are format-agnostic so a separate PDF engine (e.g., PDFium/MuPDF) can be added in v2 without rewriting storage, sync, search, or AI.

---

## 2. Hard Performance Budgets

Every milestone is verified against a generated stress-test EPUB (100 chapters, 4,100 pages / 1,002,043 words) via `./target/release/kruthi-cli bench --chapters 100 --words-per-chapter 10000 --strict --json` built with the release profile (`opt-level = 3`, `lto = "thin"`, `codegen-units = 1`):

| Metric | Target | Measured (Release Median) |
| :--- | :--- | :--- |
| Open EPUB & parse metadata + spine + TOC | **< 20 ms** | **1.125 ms** |
| Parse + typeset + paginate a standard chapter | **< 10 ms** | **5.408 ms** |
| Full-text search across an entire book | **< 5 ms** | **0.376 ms** |
| Page turn / display-list lookup | **< 1 ms** | **0.015 ms** |
| Core engine steady-state memory (`VmRSS`) | **< 40 MB** | **16.863 MB** |

---

## 3. Lean Workspace Architecture

Keep the workspace minimal—8 focused crates with strict one-way dependencies and zero circular coupling:

```text
kruthi/
├── Cargo.toml
├── README.md
├── docs/
│   └── ARCHITECTURE.md
├── android/              # The Android app around kruthi-android: a window, the keyboard, files
└── crates/
    ├── kruthi-epub/      # EPUB 2 & 3 container, OPF, TOC, HTML5 -> clean Document IR, CSS cascade
    ├── kruthi-layout/    # Knuth-Plass line breaking, pagination, display lists, canonical locators
    ├── kruthi-store/     # SQLite + FTS5 full-text search, library, highlights, notes, sync op-log
    ├── kruthi-ai/        # Multi-provider BYOK/local AI, dynamic model IDs, spoiler-free context
    ├── kruthi-core/      # Unified engine facade (FFI / UniFFI / WASM ready)
    ├── kruthi-app/       # The reader: shelves, covers and pages, drawn in Rust
    ├── kruthi-android/   # Lets the Android app call kruthi-app
    └── kruthi-cli/       # CLI inspector, stress-EPUB generator, and microsecond benchmark suite
```

### Dependency Graph

```text
kruthi-android ─▶ kruthi-app ──┐
                  kruthi-cli ──┴▶ kruthi-core ─┬──▶ kruthi-epub
                                               ├──▶ kruthi-layout ──▶ kruthi-epub (IR types)
                                               ├──▶ kruthi-store
                                               └──▶ kruthi-ai
```

---

## 4. Reuse vs. Build Ourselves

### Battle-Tested Open-Source Components Reused
Few packages are used directly. With all that they bring, about 270 are in the Linux app, most of them for windows, the clipboard, file dialogs and screen readers:
- **ZIP / Container:** `zip` (`deflate` only, random-access streaming without unpacking to disk)
- **XML (OPF / NCX / container.xml):** `roxmltree` (zero-copy, fast)
- **HTML5 Parsing:** `html5ever` with a custom zero-bloat `ArenaSink` (no `markup5ever_rcdom`)
- **CSS Parsing:** `cssparser` powering our book-subset CSS cascade
- **Text shaping:** `harfrust`, the HarfBuzz project's own Rust port, which turns letters into a font's glyphs, and `unicode-segmentation` for the parts of text that belong together
- **Storage & Search:** `rusqlite` (`bundled` + `cache`) with ~750-word `chapter_chunks`, external-content `FTS5` triggers, BM25 snippets, and `PRAGMA cache_size = -8000`
- **Serialization & IDs:** `serde`, `serde_json`, `thiserror`, `uuid` (v7 time-ordered IDs for HLC sync ops)
- **HTTP / Streaming (AI):** `ureq`, behind the `http-ureq` feature of `kruthi-ai`. The apps are built without it, and `tools/verify.sh` fails if they are not
- **Desktop app:** `winit` (windows and input), `softbuffer` (putting a picture in a window), `vello_cpu` (drawing glyphs, pictures and shapes on the processor), `image` (reading covers and pictures), `rfd` (the system's file dialogs) and `jiff` (the hour of the day where the person is, to turn pages dark; the standard library knows only UTC, and `chrono` has no maintainer any more)
- **Screen readers on a computer:** `accesskit` and `accesskit_winit`. Every system has its own way to tell a screen reader what is in a window, and an app that draws everything itself has to speak all three. AccessKit does this for most Rust apps, is maintained, and is used by egui and Bevy among others. On Linux it brings `zbus`, which is most of what it adds
- **Android app:** `jni` and `ndk` (calls from Java, and drawing into the screen's surface). The Java side uses only what Android comes with
- **CLI:** Hand-rolled `std::env::args()` parser + `serde_json` (no `clap`, no `anyhow`, no `tempfile`)

### What We Build & Maintain Ourselves (Core IP)
1. **Clean Book Document IR (`kruthi-epub`):**
   - Strips web-app noise while preserving semantic book structure: headings, paragraphs, inline spans (bold/italic/code/superscript/links), blockquotes, lists, tables, images, footnotes/asides, and chapter breaks.
   - Links lead to a chapter, character and page, including fragments and table of contents entries. A link to a footnote or endnote also returns the note's text. Notes are recognised by `epub:type`/`role`, or in books without those by the note's mark and the link back. Addresses other than `http`, `https`, `mailto` and `tel` are never opened.
   - Book-specific CSS cascade that cleanly merges publisher styles with user overrides (font family, size, line height, margins, themes).
2. **Knuth-Plass Typesetting & Pagination Engine (`kruthi-layout`):**
   - Optimal paragraph line breaking (Knuth-Plass dynamic programming with configurable glue/penalty/demerits and greedy fallback for pathological lines).
   - Widow/orphan control, `keep-with-next` for headings, clean page breaks, and deterministic page numbering across a viewport `(width, height, font_metrics)`.
   - Real fonts through `FontSet`: Kannada letters join, Latin letters kern, and text falls back from one font to the next. The app supplies the font files. Words are shaped once and kept. Without fonts, widths are estimates.
   - Kannada is set by syllable (akshara). Lines, taps and highlights never cut through one, long words divide between syllables with a hyphen, and lines are as tall as the font recommends. Right-to-left lines are not supported yet.
   - Outputs a renderer-agnostic **Page Display List** (positioned text runs, rules, images, hit-testable character spans) so any native frontend (Metal, Vulkan, Direct2D, Skia, Vello, Canvas) can render at 120fps.
   - **Resilient Locators & Highlight Anchoring:** Byte/char offsets + chapter index + EPUB CFI string + text-quote context (`prefix`, `exact`, `suffix`) with 4-tier fallback resolution (`ExactOffset` -> `Cfi` -> `TextQuote` -> `Fuzzy`) so highlights never break on reflow or font-size changes.
3. **Local-First Store & Sync Op-Log (`kruthi-store`):**
   - Shelves (`shelves`) and what the person changed about a book, such as its shelf, title and cover (`book_cards`). These are not in the sync op-log yet.
   - SQLite schema for `books`, `chapter_chunks`, `chapters_fts` (external-content FTS5 virtual table with BM25 ranking & snippet extraction, reading `search_text`, a view that leaves out soft hyphens and joiners), `reading_progress` (with the words around the place, since version 5 of the schema), `highlights`, `notes`, and `sync_ops` (append-only, HLC-ordered operations with LWW + tombstone non-resurrection and deferred replay).
4. **Book-Native, Future-Proof AI (`kruthi-ai`):**
   - Unified `AiProvider` trait supporting: **OpenAI**, **Anthropic**, **Google Gemini**, **OpenRouter**, and **any OpenAI-compatible local/custom endpoint** (Ollama with `/api/tags` fallback, LM Studio, vLLM).
   - **Zero-hardcoded model lock-in:** Dynamic `/models` catalog fetching + free-text arbitrary model IDs so new models work immediately without app updates.
   - **Spoiler-Free Context Builder:** `SpoilerPolicy::StrictUpTo(ReadingPosition)` fails closed by default, strictly bounding chapter text, FTS5 search hits, and user highlights to `<= current_reading_locator` unless `AllowFullBook` is explicitly opted in.
5. **Unified FFI-Ready Facade (`kruthi-core`):**
   - `Send` `KruthiEngine` with flat owned `KruthiError`, fixed-width `u32`/`u64`/`i64`/`f32`/`f64` DTOs (zero `usize` on FFI boundaries), a bounded `1..=6` chapter display-list LRU cache (default `5`), and streaming one-chapter-at-a-time FTS5 indexing.
6. **The Desktop Reader (`kruthi-app`):**
   - `App` takes input and draws into a picture. It knows nothing of the window (`window.rs`), so tests use the whole app without one.
   - Every screen is drawn afresh from type, covers, flat colour and thin lines. Frames are drawn only when something changes.
   - The app's own words are set in Hanken Grotesk and stay small, so that the covers stand out. The words of books, and notes, are in the reader's typeface or EB Garamond.
   - Three things are Kruthi's own. The line under a book, and at the foot of its pages, is thicker as far as the book has been read, in the main colour of its cover. Finished books stand with their spines out, as thick as they are long. Books in Kannada are counted in Kannada numerals.
   - Adding books, counting pages, reading pictures, and finding a cover's main colour and a book's length happen on two other threads (`worker.rs`), which have engines of their own and never write to the library.
   - The library is a folder: `library.sqlite`, `books/`, `covers/`, `settings.json` and `looks.json`. The last holds the colours and lengths that were found (`looks.rs`), and is made again if it is lost.
   - What a screen reader says is put together from what was drawn (`app/described.rs`): words with their places, and the areas that can be pressed. So a new button is described without further work, unless it is only a sign, which needs a name in `name_of`. Nothing is kept while nobody listens.
   - Books are named after what is in them. A new edition of a book gets a file of its own, and the place moves with the words that were being read, which are saved with it. The old file stays, as different books can say they are the same one. If the library's folder is moved, its books are found in the new place.
   - Places are a chapter and a character. A page with only pictures has no characters of its own, so its place also says which picture it is (`CoreLocator::picture`).
   - Pictures are laid out in the shape that their files say they have (`kruthi-epub/src/pictures.rs`), and never stretched. One that would take more than 256 MB is not shown.
   - Dictionaries are files that the person adds, kept in `dictionaries.sqlite` beside the library. The app never fetches them, and only opens their address in the browser. `tools/dictionaries` makes them.
   - Reading aloud (`reader/aloud.rs`) asks the window for one sentence at a time and marks it on the page. The window speaks with what the system has: Speech Dispatcher or `espeak-ng` on Linux, `say` on a Mac, PowerShell's speech on Windows (`window/voice.rs`), and `TextToSpeech` on Android (`Voice.java`). Speech Dispatcher is spoken to in its own language (`window/voice/dispatcher.rs`), because the arguments of its program `spd-say` can be read by anyone on the computer, and it can only silence every program at once. The text of a book is never in a list of processes. Voices that need the internet are left out on Android. On a computer that cannot be known, and is up to the voice that is set there. Voices of our own would be larger than the rest of the app many times over.
   - The controls for type and page are drawn by `reader/controls.rs` wherever they appear: in the panel of a phone, in the one of a computer, and in the settings.
   - Comes with its own fonts, under the SIL Open Font License: EB Garamond, Source Serif 4, Literata, Hanken Grotesk, Atkinson Hyperlegible Next, OpenDyslexic, Tiro Kannada, Benne and Anek Kannada. Literata is there because it was made for reading on screens, Atkinson for weak eyesight, and OpenDyslexic because some people with dyslexia ask for it. They are the files of the projects' own repositories: Literata 3.103, Atkinson Hyperlegible Next 2.001, and OpenDyslexic from its tag v0.91.12, as the files after it were never released. OpenDyslexic is set with ragged lines until even ones are chosen, as it is so wide that even lines have large gaps. A long list of typefaces, or any font from a file, was left out to keep the choice easy.
7. **The Android Reader (`kruthi-android`, `android/`):**
   - In windows narrower than 600 the app draws its phone screens, in the `phone.rs` files of `kruthi-app`. They share the library, the reader and the look of the desktop.
   - The app lives on one thread of its own, which draws into the screen's surface. Nothing is drawn while nothing changes.
   - Text is typed into a hidden field of the system, so every keyboard works, for every script.
   - Android has its own words for screen readers, which `Described.java` uses without a library.
   - Books come from the system's file picker or from other apps, so no permission is asked for. The app cannot use the internet.
   - `packaging/android/` builds the Rust part and tries the app on an emulator, as GitHub does for every push that changes it.

---

## 5. Backend Build Milestones (Complete)

1. **M1 — Workspace & `kruthi-epub` (Complete):**
   - Cargo workspace setup with release optimization (`lto = "thin"`, `codegen-units = 1`).
   - Full EPUB 2 & 3 reader: `META-INF/container.xml`, OPF metadata/manifest/spine, NCX & EPUB3 Nav TOC, resource lookup, HTML5 `ArenaSink` -> `ChapterDocument` IR, book CSS cascade.
   - Synthetic EPUB generator (`generate_sample_epub`, `generate_stress_epub`, `write_stress_epub`).
2. **M2 — `kruthi-layout` (Complete):**
   - Pluggable `TextMeasurer` trait (`FontSet` for real fonts; `ProportionalMeasurer` and `MonospaceMeasurer` for headless layout & tests).
   - Knuth-Plass optimal line-breaking algorithm + pagination engine (widow/orphan control, heading `keep-with-next`).
   - Renderer-agnostic Display List + hit-testing + 4-tier resilient `Locator` / `HighlightAnchor` resolution.
3. **M3 — `kruthi-store` (Complete):**
   - SQLite + chunked FTS5 library, streaming chapter indexing (`index_book_chapters_iter`), sub-millisecond full-text search with snippets, reading state, highlights/notes CRUD, and append-only HLC sync op-log export/merge.
4. **M4 — `kruthi-ai` (Complete):**
   - Provider-agnostic streaming client (OpenAI, Anthropic, Gemini, OpenRouter, Ollama/OpenAI-compatible), dynamic model listing + custom model IDs, SSE streaming with early cancellation, and fail-closed spoiler-free book context assembly.
   - Comprehensive unit & local mock-HTTP tests requiring zero live API keys.
5. **M5 — `kruthi-core` & `kruthi-cli` Verification (Complete):**
   - Unified `KruthiEngine` FFI-ready facade integrating all 4 library crates with bounded chapter LRU cache and streaming indexing.
   - Zero-bloat `kruthi-cli` (`inspect`, `paginate`, `search`, `bench`) verifying all 5 hard performance budgets on a generated 100-chapter / 4,100-page / 1M-word stress EPUB.
   - Zero warnings under `cargo clippy --workspace --all-targets -- -D warnings`, 100% passing `cargo test --workspace`.

---

## 6. CLI Reference (`kruthi-cli`)

| Command | Synopsis |
| :--- | :--- |
| `inspect` | `kruthi-cli inspect <epub-path> [--json]` |
| `paginate` | `kruthi-cli paginate <epub-path> [--chapter 0] [--width 600] [--height 800] [--font-size 16] [--line-height 1.5] [--margin 40] [--font PATH]... [--page P] [--json]` |
| `search` | `kruthi-cli search <epub-path> <query> [--db <path>] [--limit 20] [--json]` |
| `bench` | `kruthi-cli bench [--chapters 100] [--words-per-chapter 10000] [--epub <path>] [--db <path>] [--iterations 10] [--strict] [--json]` |

### Exit Codes & Stream Hygiene
- `0`: Success (including `-h`/`--help` and `-V`/`--version`).
- `1`: Runtime error (missing/corrupt EPUB, I/O, SQLite, out-of-range chapter/page).
- `2`: CLI usage or argument validation error.
- `3`: `bench --strict` hard performance budget violation.
- When `--json` is passed, `stdout` emits **only** valid JSON; warnings and errors always go to `stderr`.
