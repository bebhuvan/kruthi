# Vellum

**A lean, native, zero-bloat open-source e-book engine.**

Vellum is built from the ground up in Rust to be the fastest, cleanest, most robust e-book reading engine across Desktop (Linux, Windows, macOS), Mobile (Android, iOS), and Web (WASM)—with **zero WebView shells**, **zero Electron/Tauri bloat**, and **zero gimmicks**.

## Core Principles

1. **Pure Native Performance:** No embedded web browsers. Dedicated book typesetting (Knuth-Plass optimal line breaking, deterministic pagination, sub-millisecond page turns) in a lean Rust core.
2. **Reuse Commodity Plumbing, Own the Hard Parts:** Battle-tested crates for ZIP, HTML5, CSS parsing, Unicode, and SQLite FTS5. Custom-built typesetting, pagination, highlight anchoring, local-first sync, and book-native AI.
3. **EPUB First, Done to Perfection:** v1 focuses exclusively on reflowable EPUB 2 & 3 with a format-agnostic data model so fixed-layout formats (like PDF) can plug in later without compromising EPUB quality.
4. **Future-Proof Native AI:** Direct BYOK & local-model support (OpenAI, Anthropic, Gemini, OpenRouter, Ollama) with dynamic model discovery + arbitrary model IDs and spoiler-free reading boundaries.
5. **Open Source From Day One:** Clean architecture, strict performance budgets, and zero mandatory SaaS lock-in.

## Documentation

- [Architecture & Engineering Specification](docs/ARCHITECTURE.md)
