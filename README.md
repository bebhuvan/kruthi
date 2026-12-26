# Kruthi

A free, open source ebook reader for Linux, Windows and Mac, in English and Kannada.

![The shelves in Kruthi, with the books being read on the first shelf and the spines of finished ones below](site/img/library-w.webp)

![Moby-Dick open at two pages, with marked passages and a note in the margin](site/img/moby-w-white.webp)

| Notes from every book, on one page | Typefaces, sizes, spacing and backgrounds |
| :--- | :--- |
| ![The Notes page, with passages from two books](site/img/notes-w.webp) | ![Settings, beside a page that shows the result](site/img/settings-w.webp) |

**A lean, native, zero-bloat open-source e-book engine.**

Kruthi is built from the ground up in Rust to be the fastest, cleanest, most robust e-book reading engine across Desktop (Linux, Windows, macOS), Mobile (Android, iOS), and Web (WASM)—with **zero WebView shells**, **zero Electron/Tauri bloat**, and **zero gimmicks**.

## Core Principles

1. **Pure Native Performance:** No embedded web browsers. Dedicated book typesetting (Knuth-Plass optimal line breaking, deterministic pagination, sub-millisecond page turns) in a lean Rust core.
2. **Reuse Commodity Plumbing, Own the Hard Parts:** Battle-tested crates for ZIP, HTML5, CSS parsing, Unicode, and SQLite FTS5. Custom-built typesetting, pagination, highlight anchoring, local-first sync, and book-native AI.
3. **EPUB First, Done to Perfection:** v1 focuses exclusively on reflowable EPUB 2 & 3 with a format-agnostic data model so fixed-layout formats (like PDF) can plug in later without compromising EPUB quality.
4. **Future-Proof Native AI:** Direct BYOK & local-model support (OpenAI, Anthropic, Gemini, OpenRouter, Ollama) with dynamic model discovery + arbitrary model IDs and spoiler-free reading boundaries.
5. **Open Source From Day One:** Clean architecture, strict performance budgets, and zero mandatory SaaS lock-in.

## Workspace Crates

Strict one-way DAG (`{kruthi-app, kruthi-cli} -> kruthi-core -> {kruthi-epub, kruthi-layout, kruthi-store, kruthi-ai}`):

| Crate | Role |
| :--- | :--- |
| `kruthi-epub` | Lazy EPUB 2 & 3 reader (`META-INF/container.xml`, OPF, NCX/Nav TOC), HTML5 `ArenaSink` -> Document IR, book CSS cascade, synthetic stress-EPUB generator |
| `kruthi-layout` | Text shaping with real fonts (`FontSet`), Kannada syllables and hyphenation, Knuth-Plass optimal line breaking, widow/orphan & heading `keep-with-next` pagination, renderer-agnostic Display List + hit-testing, resilient 4-tier `Locator` / `HighlightAnchor` |
| `kruthi-store` | SQLite + external-content FTS5 (~750-word chunks, BM25 snippets), library catalog, reading progress, highlights/notes CRUD, append-only HLC sync op-log |
| `kruthi-ai` | Multi-provider streaming client (OpenAI, Anthropic, Gemini, OpenRouter, Ollama/OpenAI-compatible), dynamic `/models` discovery + arbitrary custom model IDs, fail-closed spoiler-free context builder |
| `kruthi-core` | Unified `Send`, FFI-ready `KruthiEngine` facade with bounded chapter display-list LRU cache (`1..=6` chapters) and streaming chapter-by-chapter FTS5 indexing |
| `kruthi-cli` | Zero-bloat CLI (`inspect`, `paginate`, `links`, `search`, `bench`) with hand-rolled argument parser and strict budget verification |
| `kruthi-app` | The desktop reader, `kruthi`: shelves, covers and pages drawn in Rust with `vello_cpu` in a `winit` window |

## The Desktop App

```bash
cargo run --release -p kruthi-app                 # open the library
cargo run --release -p kruthi-app -- book.epub    # and add a book to it
packaging/linux/package.sh                        # make a folder to install from
packaging/mac/package.sh                          # on a Mac, make a disk image
packaging/windows/package.sh                      # on Windows, in Git Bash, make a zip file
```

Books are copied into Kruthi's own folder, `~/.local/share/kruthi` on Linux, `%LOCALAPPDATA%\Kruthi` on Windows and `~/Library/Application Support/Kruthi` on a Mac (or `KRUTHI_HOME`), so a download can be deleted once it is added.

| Keys | |
| :--- | :--- |
| Right, Space, Page Down / Left, Page Up | Turn the page |
| T / C | Type and paper / Contents |
| F, / | Find words in the book |
| B | Bookmark the page |
| R | Read aloud from this page, or stop |
| N | Show or hide your notes beside the page |
| Ctrl+C / Ctrl+V | Copy the chosen passage / Paste into a note |
| Backspace | Back to where a link was followed |
| Escape | Close what is open, then the book |
| Ctrl+O | Add books |
| F11 | Full screen |
| Any letter in the library | Find a book |

Drag over a passage, or press a word twice, to colour it, write a note beside it, copy it, or see what a word means. Settings hold the type for English (six typefaces, among them Atkinson Hyperlegible for weak eyesight and OpenDyslexic) and Kannada (three), its size and weight, the room between lines, letters and words, margins, whether lines end evenly, the background, when pages turn dark, one page or two, what Kruthi opens with, covers, and whether finished books show their spines. Notes in the library lists every mark from every book, and saves them as a text file.

On a Mac, use Command in place of Ctrl.

The [betas](https://github.com/bebhuvan/kruthi/releases/tag/beta) for Windows, Mac and Linux are built and tested by `.github/workflows/beta.yml`. Those for Windows and Mac are not signed by a known developer yet, so both systems warn before they open them the first time.

To look at the screens without a window, see `crates/kruthi-app/examples/screens.rs`.

**Dictionaries.** Kruthi comes without one. Meaning offers a free one for Kannada (Alar) or English (Open English WordNet), which your browser fetches and you then choose in Kruthi, as the app itself never uses the internet. See [tools/dictionaries](tools/dictionaries/README.md).

**Reading aloud** uses the voices of your system. Windows, Macs and Android phones come with some, though not always for Kannada. On Linux it needs Speech Dispatcher (`spd-say`) or eSpeak NG.

**Screen readers** are told what is on the screen: through AccessKit on a computer, and through Android's own interface for TalkBack. This is new, and has not been tried yet by people who use one every day. Links and footnotes inside a page cannot be followed with one yet. Please [say what does not work](https://github.com/bebhuvan/kruthi/issues).

Not built yet: dropping files on the window under Wayland.

## Build & Test

```bash
# Run the full workspace test suite
cargo test --workspace

# Lint with zero warnings
cargo clippy --workspace --all-targets -- -D warnings

# Build optimized release binary (opt-level = 3, lto = "thin", codegen-units = 1)
cargo build --release -p kruthi-cli
```

## CLI Usage (`kruthi-cli`)

```bash
# Inspect EPUB metadata, spine count, and nested TOC
./target/release/kruthi-cli inspect book.epub --json

# Paginate a chapter with custom viewport & inspect a specific page display list
./target/release/kruthi-cli paginate book.epub --chapter 0 --width 600 --height 800 --font-size 16 --page 0 --json

# List the links in a chapter, where they lead, and the text of footnotes
./target/release/kruthi-cli links book.epub --chapter 0 --json

# Set the text with real fonts, tried in order for each letter. `--page` then also lists the glyphs and their fonts
./target/release/kruthi-cli paginate book.epub --font EBGaramond.ttf --font TiroKannada-Regular.ttf --page 0 --json

# Index & search an EPUB (optionally reusing a persistent SQLite database)
./target/release/kruthi-cli search book.epub "search query" --db library.sqlite --limit 20 --json

# Run the full 100-chapter / 1M-word stress benchmark with strict budget enforcement
./target/release/kruthi-cli bench --chapters 100 --words-per-chapter 10000 --strict --json
```

**Exit codes:** `0` = success, `1` = runtime error, `2` = CLI usage/argument error, `3` = `bench --strict` budget violation.

## Performance Benchmarks (Release)

Measured via `./target/release/kruthi-cli bench --chapters 100 --words-per-chapter 10000 --strict --json` on a generated 100-chapter, 4,100-page, 1,002,043-word stress EPUB:

| Metric | Target Budget | Measured (Release Median) | Status |
| :--- | :--- | :--- | :--- |
| Open EPUB (metadata + spine + TOC) | `< 20.0 ms` | **1.125 ms** | PASS |
| Cold chapter parse + typeset + paginate | `< 10.0 ms` | **5.408 ms** | PASS |
| Full-text search across 1M-word book | `< 5.0 ms` | **0.376 ms** | PASS |
| Cached page turn / display-list lookup | `< 1.0 ms` | **0.015 ms** | PASS |
| Steady-state core memory (Linux `VmRSS`) | `< 40.0 MB` | **16.863 MB** | PASS |

These use estimated letter widths. With real fonts, laying out 10,000 words took about 6 ms in English and 40 ms in Kannada the first time, and 3 ms and 10 ms once the words are known.

## Website

The site in `site/` is plain HTML, CSS and one small script, with nothing to build. To see it, run `python3 -m http.server -d site` and open http://localhost:8000. GitHub Pages publishes it from `main` with `.github/workflows/website.yml`.

The pictures of the app in `site/img/` were drawn by the app itself with its `screens` example. Those of pages are there once for each background.

## Documentation

- [Architecture & Engineering Specification](docs/ARCHITECTURE.md)

## Licence

Kruthi is free to use, change and share under either the [MIT licence](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), whichever suits you. The fonts in `crates/kruthi-app/fonts/` keep their own licence, the SIL Open Font License, which stands beside them.
