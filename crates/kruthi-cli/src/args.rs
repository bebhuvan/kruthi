//! Zero-bloat hand-rolled CLI argument parser for `kruthi-cli`.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Help { topic: Option<String> },
    Version,
    Inspect(InspectArgs),
    Paginate(PaginateArgs),
    Links(LinksArgs),
    Search(SearchArgs),
    Bench(BenchArgs),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectArgs {
    pub epub_path: String,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinksArgs {
    pub epub_path: String,
    pub chapter: u32,
    pub limit: u32,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaginateArgs {
    pub epub_path: String,
    pub chapter: u32,
    pub width: f32,
    pub height: f32,
    pub font_size: f32,
    pub line_height: f32,
    pub margin: f32,
    pub page: Option<u32>,
    pub fonts: Vec<String>,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchArgs {
    pub epub_path: String,
    pub query: String,
    pub db: Option<String>,
    pub limit: u32,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchArgs {
    pub chapters: u32,
    pub words_per_chapter: u32,
    pub epub: Option<String>,
    pub db: Option<String>,
    pub iterations: u32,
    pub strict: bool,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgError(pub String);

impl fmt::Display for ArgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn parse_args<I, S>(iter: I) -> Result<Command, ArgError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let raw: Vec<String> = iter.into_iter().map(Into::into).collect();
    if raw.is_empty() {
        return Err(ArgError("missing subcommand".to_string()));
    }

    // Handle global flags placed before the subcommand (e.g. `kruthi-cli --help` or `kruthi-cli --json inspect ...`).
    let mut pre_json = false;
    let mut idx = 0usize;
    while idx < raw.len() {
        match raw[idx].as_str() {
            "-h" | "--help" => return Ok(Command::Help { topic: None }),
            "-V" | "--version" => return Ok(Command::Version),
            "--json" => {
                pre_json = true;
                idx += 1;
            }
            _ => break,
        }
    }

    if idx >= raw.len() {
        return Err(ArgError("missing subcommand".to_string()));
    }

    let sub = raw[idx].as_str();
    let rest = &raw[idx + 1..];

    match sub {
        "help" => {
            let topic = rest.first().cloned();
            Ok(Command::Help { topic })
        }
        "inspect" => parse_inspect(rest, pre_json),
        "paginate" => parse_paginate(rest, pre_json),
        "links" => parse_links(rest, pre_json),
        "search" => parse_search(rest, pre_json),
        "bench" => parse_bench(rest, pre_json),
        other => Err(ArgError(format!("unknown subcommand '{other}'"))),
    }
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    if let Some((flag, val)) = arg.split_once('=') {
        (flag, Some(val))
    } else {
        (arg, None)
    }
}

fn next_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    args: &'a [String],
    i: &mut usize,
) -> Result<&'a str, ArgError> {
    if let Some(v) = inline {
        return Ok(v);
    }
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| ArgError(format!("missing value for {flag}")))
}

fn parse_u32_flag(flag: &str, raw: &str) -> Result<u32, ArgError> {
    raw.parse::<u32>()
        .map_err(|_| ArgError(format!("invalid {flag}: '{raw}' (expected non-negative integer)")))
}

fn parse_f32_flag(flag: &str, raw: &str) -> Result<f32, ArgError> {
    let val = raw
        .parse::<f32>()
        .map_err(|_| ArgError(format!("invalid {flag}: '{raw}' (expected number)")))?;
    if !val.is_finite() {
        return Err(ArgError(format!("invalid {flag}: must be finite")));
    }
    Ok(val)
}

fn parse_inspect(args: &[String], mut json: bool) -> Result<Command, ArgError> {
    let mut positionals = Vec::new();
    let mut after_sep = false;
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        if !after_sep && arg == "--" {
            after_sep = true;
            i += 1;
            continue;
        }
        if !after_sep && arg.starts_with('-') {
            match arg.as_str() {
                "-h" | "--help" => {
                    return Ok(Command::Help {
                        topic: Some("inspect".to_string()),
                    });
                }
                "--json" => json = true,
                other => return Err(ArgError(format!("unknown flag for inspect: '{other}'"))),
            }
        } else {
            positionals.push(arg.clone());
        }
        i += 1;
    }

    if positionals.is_empty() {
        return Err(ArgError("inspect requires <epub-path>".to_string()));
    }
    if positionals.len() > 1 {
        return Err(ArgError(format!(
            "unexpected extra argument for inspect: '{}'",
            positionals[1]
        )));
    }

    Ok(Command::Inspect(InspectArgs {
        epub_path: positionals.remove(0),
        json,
    }))
}

fn parse_paginate(args: &[String], mut json: bool) -> Result<Command, ArgError> {
    let mut positionals = Vec::new();
    let mut after_sep = false;
    let mut chapter = 0u32;
    let mut width = 600.0f32;
    let mut height = 800.0f32;
    let mut font_size = 16.0f32;
    let mut line_height = 1.5f32;
    let mut margin = 40.0f32;
    let mut page: Option<u32> = None;
    let mut fonts = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !after_sep && arg == "--" {
            after_sep = true;
            i += 1;
            continue;
        }
        if !after_sep && arg.starts_with('-') {
            let (flag, inline) = split_flag(arg);
            match flag {
                "-h" | "--help" => {
                    return Ok(Command::Help {
                        topic: Some("paginate".to_string()),
                    });
                }
                "--json" => {
                    if inline.is_some() {
                        return Err(ArgError("--json does not take a value".to_string()));
                    }
                    json = true;
                }
                "--chapter" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    chapter = parse_u32_flag(flag, v)?;
                }
                "--width" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    width = parse_f32_flag(flag, v)?;
                }
                "--height" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    height = parse_f32_flag(flag, v)?;
                }
                "--font-size" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    font_size = parse_f32_flag(flag, v)?;
                }
                "--line-height" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    line_height = parse_f32_flag(flag, v)?;
                }
                "--margin" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    margin = parse_f32_flag(flag, v)?;
                }
                "--page" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    page = Some(parse_u32_flag(flag, v)?);
                }
                "--font" => fonts.push(next_value(flag, inline, args, &mut i)?.to_string()),
                other => return Err(ArgError(format!("unknown flag for paginate: '{other}'"))),
            }
        } else {
            positionals.push(arg.clone());
        }
        i += 1;
    }

    if positionals.is_empty() {
        return Err(ArgError("paginate requires <epub-path>".to_string()));
    }
    if positionals.len() > 1 {
        return Err(ArgError(format!(
            "unexpected extra argument for paginate: '{}'",
            positionals[1]
        )));
    }

    if width <= 0.0 {
        return Err(ArgError("invalid --width: must be > 0".to_string()));
    }
    if height <= 0.0 {
        return Err(ArgError("invalid --height: must be > 0".to_string()));
    }
    if font_size <= 0.0 {
        return Err(ArgError("invalid --font-size: must be > 0".to_string()));
    }
    if line_height <= 0.0 {
        return Err(ArgError("invalid --line-height: must be > 0".to_string()));
    }
    if margin < 0.0 {
        return Err(ArgError("invalid --margin: must be >= 0".to_string()));
    }
    if margin * 2.0 >= width || margin * 2.0 >= height {
        return Err(ArgError(
            "invalid --margin: margin * 2 must be smaller than both --width and --height"
                .to_string(),
        ));
    }

    Ok(Command::Paginate(PaginateArgs {
        epub_path: positionals.remove(0),
        chapter,
        width,
        height,
        font_size,
        line_height,
        margin,
        page,
        fonts,
        json,
    }))
}

fn parse_search(args: &[String], mut json: bool) -> Result<Command, ArgError> {
    let mut positionals = Vec::new();
    let mut after_sep = false;
    let mut db: Option<String> = None;
    let mut limit = 20u32;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !after_sep && arg == "--" {
            after_sep = true;
            i += 1;
            continue;
        }
        if !after_sep && arg.starts_with('-') {
            let (flag, inline) = split_flag(arg);
            match flag {
                "-h" | "--help" => {
                    return Ok(Command::Help {
                        topic: Some("search".to_string()),
                    });
                }
                "--json" => {
                    if inline.is_some() {
                        return Err(ArgError("--json does not take a value".to_string()));
                    }
                    json = true;
                }
                "--db" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    db = Some(v.to_string());
                }
                "--limit" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    limit = parse_u32_flag(flag, v)?;
                }
                other => return Err(ArgError(format!("unknown flag for search: '{other}'"))),
            }
        } else {
            positionals.push(arg.clone());
        }
        i += 1;
    }

    if positionals.len() < 2 {
        return Err(ArgError("search requires <epub-path> <query>".to_string()));
    }
    if positionals.len() > 2 {
        return Err(ArgError(format!(
            "unexpected extra argument for search: '{}'",
            positionals[2]
        )));
    }

    Ok(Command::Search(SearchArgs {
        epub_path: positionals.remove(0),
        query: positionals.remove(0),
        db,
        limit,
        json,
    }))
}

fn parse_links(args: &[String], mut json: bool) -> Result<Command, ArgError> {
    let mut positionals = Vec::new();
    let mut after_sep = false;
    let mut chapter = 0u32;
    let mut limit = 100u32;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !after_sep && arg == "--" {
            after_sep = true;
            i += 1;
            continue;
        }
        if !after_sep && arg.starts_with('-') {
            let (flag, inline) = split_flag(arg);
            match flag {
                "-h" | "--help" => {
                    return Ok(Command::Help {
                        topic: Some("links".to_string()),
                    });
                }
                "--json" => {
                    if inline.is_some() {
                        return Err(ArgError("--json does not take a value".to_string()));
                    }
                    json = true;
                }
                "--chapter" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    chapter = parse_u32_flag(flag, v)?;
                }
                "--limit" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    limit = parse_u32_flag(flag, v)?;
                }
                other => return Err(ArgError(format!("unknown flag for links: '{other}'"))),
            }
        } else {
            positionals.push(arg.clone());
        }
        i += 1;
    }

    if positionals.is_empty() {
        return Err(ArgError("links requires <epub-path>".to_string()));
    }
    if positionals.len() > 1 {
        return Err(ArgError(format!(
            "unexpected extra argument for links: '{}'",
            positionals[1]
        )));
    }

    Ok(Command::Links(LinksArgs {
        epub_path: positionals.remove(0),
        chapter,
        limit,
        json,
    }))
}

fn parse_bench(args: &[String], mut json: bool) -> Result<Command, ArgError> {
    let mut chapters = 100u32;
    let mut words_per_chapter = 10_000u32;
    let mut epub: Option<String> = None;
    let mut db: Option<String> = None;
    let mut iterations = 10u32;
    let mut strict = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg.starts_with('-') {
            let (flag, inline) = split_flag(arg);
            match flag {
                "-h" | "--help" => {
                    return Ok(Command::Help {
                        topic: Some("bench".to_string()),
                    });
                }
                "--json" => {
                    if inline.is_some() {
                        return Err(ArgError("--json does not take a value".to_string()));
                    }
                    json = true;
                }
                "--strict" => {
                    if inline.is_some() {
                        return Err(ArgError("--strict does not take a value".to_string()));
                    }
                    strict = true;
                }
                "--chapters" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    chapters = parse_u32_flag(flag, v)?;
                }
                "--words-per-chapter" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    words_per_chapter = parse_u32_flag(flag, v)?;
                }
                "--epub" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    epub = Some(v.to_string());
                }
                "--db" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    db = Some(v.to_string());
                }
                "--iterations" => {
                    let v = next_value(flag, inline, args, &mut i)?;
                    iterations = parse_u32_flag(flag, v)?;
                }
                other => return Err(ArgError(format!("unknown flag for bench: '{other}'"))),
            }
        } else {
            return Err(ArgError(format!(
                "unexpected positional argument for bench: '{arg}'"
            )));
        }
        i += 1;
    }

    if chapters == 0 || chapters > MAX_BENCH_CHAPTERS {
        return Err(ArgError(format!(
            "invalid --chapters: must be in 1..={MAX_BENCH_CHAPTERS}"
        )));
    }
    if words_per_chapter == 0 || words_per_chapter > MAX_BENCH_WORDS_PER_CHAPTER {
        return Err(ArgError(format!(
            "invalid --words-per-chapter: must be in 1..={MAX_BENCH_WORDS_PER_CHAPTER}"
        )));
    }
    let total_words = (chapters as u64).saturating_mul(words_per_chapter as u64);
    if total_words > MAX_BENCH_TOTAL_WORDS {
        return Err(ArgError(format!(
            "invalid bench size: chapters * words-per-chapter ({total_words}) exceeds maximum {MAX_BENCH_TOTAL_WORDS}"
        )));
    }
    if iterations == 0 || iterations > MAX_BENCH_ITERATIONS {
        return Err(ArgError(format!(
            "invalid --iterations: must be in 1..={MAX_BENCH_ITERATIONS}"
        )));
    }

    Ok(Command::Bench(BenchArgs {
        chapters,
        words_per_chapter,
        epub,
        db,
        iterations,
        strict,
        json,
    }))
}

pub const MAX_BENCH_CHAPTERS: u32 = 10_000;
pub const MAX_BENCH_WORDS_PER_CHAPTER: u32 = 500_000;
pub const MAX_BENCH_TOTAL_WORDS: u64 = 50_000_000;
pub const MAX_BENCH_ITERATIONS: u32 = 10_000;

pub fn help_text(topic: Option<&str>) -> &'static str {
    match topic {
        Some("inspect") => {
            "Usage: kruthi-cli inspect <epub-path> [--json]\n\n\
             Lazily inspect an EPUB file's metadata, spine count, and TOC.\n"
        }
        Some("paginate") => {
            "Usage: kruthi-cli paginate <epub-path> [OPTIONS]\n\n\
             Options:\n\
               --chapter <u32>       0-based spine chapter index (default: 0)\n\
               --width <f32>         Viewport width in px (default: 600)\n\
               --height <f32>        Viewport height in px (default: 800)\n\
               --font-size <f32>     Base font size in px (default: 16)\n\
               --line-height <f32>   Line-height multiplier (default: 1.5)\n\
               --margin <f32>        Uniform page margin in px (default: 40)\n\
               --font <path>         Font to set the text with. Repeat it for more fonts, which\n\
                                     are used for letters the ones before them lack\n\
               --page <u32>          Inspect full display list for 0-based page index\n\
               --json                Emit valid JSON to stdout\n"
        }
        Some("links") => {
            "Usage: kruthi-cli links <epub-path> [--chapter <u32>] [--limit <u32>] [--json]\n\n\
             List the links in a chapter, where they lead, and the text of footnotes.\n\n\
             Options:\n\
               --chapter <u32>       0-based spine chapter index (default: 0)\n\
               --limit <u32>         Maximum links (default: 100)\n\
               --json                Emit valid JSON to stdout\n"
        }
        Some("search") => {
            "Usage: kruthi-cli search <epub-path> <query> [--db <path>] [--limit <u32>] [--json]\n\n\
             Options:\n\
               --db <path>           SQLite database path (in-memory if omitted)\n\
               --limit <u32>         Maximum search hits (default: 20)\n\
               --json                Emit valid JSON to stdout\n"
        }
        Some("bench") => {
            "Usage: kruthi-cli bench [OPTIONS]\n\n\
             Options:\n\
               --chapters <u32>            Stress EPUB chapters (default: 100)\n\
               --words-per-chapter <u32>   Words per chapter (default: 10000)\n\
               --epub <path>               Benchmark an existing EPUB instead of generating one\n\
               --db <path>                 SQLite DB path (temp file cleaned up on exit if omitted)\n\
               --iterations <u32>          Timed iterations per metric (default: 10)\n\
               --strict                    Exit with code 3 if any hard budget fails\n\
               --json                      Emit valid JSON to stdout\n"
        }
        _ => {
            "kruthi-cli — Native, zero-bloat e-book engine CLI\n\n\
             Usage: kruthi-cli <COMMAND> [OPTIONS]\n\n\
             Commands:\n\
               inspect   <epub-path> [--json]\n\
               paginate  <epub-path> [--chapter N] [--width W] [--height H] [--font-size S]\n\
                                     [--line-height L] [--margin M] [--font PATH] [--page P] [--json]\n\
               links     <epub-path> [--chapter N] [--limit N] [--json]\n\
               search    <epub-path> <query> [--db PATH] [--limit N] [--json]\n\
               bench     [--chapters N] [--words-per-chapter N] [--epub PATH] [--db PATH]\n\
                         [--iterations N] [--strict] [--json]\n\n\
             Global Options:\n\
               -h, --help      Print help\n\
               -V, --version   Print version\n\n\
             Exit Codes:\n\
               0  Success\n\
               1  Runtime error\n\
               2  CLI usage / argument error\n\
               3  Benchmark budget violation (with --strict)\n"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_links() {
        let cmd = parse_args(["links", "book.epub", "--chapter=2", "--limit", "5"]).unwrap();
        assert_eq!(
            cmd,
            Command::Links(LinksArgs {
                epub_path: "book.epub".to_string(),
                chapter: 2,
                limit: 5,
                json: false,
            })
        );
        assert!(parse_args(["links"]).is_err());
        assert!(parse_args(["links", "a", "b"]).is_err());
        assert!(parse_args(["links", "a", "--page", "1"]).is_err());
    }

    #[test]
    fn parses_inspect_with_flag_before_and_after() {
        let cmd = parse_args(["inspect", "--json", "book.epub"]).unwrap();
        assert_eq!(
            cmd,
            Command::Inspect(InspectArgs {
                epub_path: "book.epub".to_string(),
                json: true,
            })
        );
        let cmd2 = parse_args(["--json", "inspect", "book.epub"]).unwrap();
        assert_eq!(cmd, cmd2);
    }

    #[test]
    fn parses_paginate_defaults_and_overrides() {
        let cmd = parse_args(["paginate", "book.epub"]).unwrap();
        assert_eq!(
            cmd,
            Command::Paginate(PaginateArgs {
                epub_path: "book.epub".to_string(),
                chapter: 0,
                width: 600.0,
                height: 800.0,
                font_size: 16.0,
                line_height: 1.5,
                margin: 40.0,
                page: None,
                fonts: vec![],
                json: false,
            })
        );

        let cmd2 = parse_args([
            "paginate",
            "book.epub",
            "--chapter=2",
            "--width",
            "500",
            "--height=700",
            "--font-size",
            "18",
            "--line-height=1.6",
            "--margin",
            "30",
            "--page=1",
            "--font",
            "a.ttf",
            "--font=b.ttf",
            "--json",
        ])
        .unwrap();
        assert_eq!(
            cmd2,
            Command::Paginate(PaginateArgs {
                epub_path: "book.epub".to_string(),
                chapter: 2,
                width: 500.0,
                height: 700.0,
                font_size: 18.0,
                line_height: 1.6,
                margin: 30.0,
                page: Some(1),
                fonts: vec!["a.ttf".to_string(), "b.ttf".to_string()],
                json: true,
            })
        );
    }

    #[test]
    fn rejects_invalid_paginate_geometry() {
        assert!(parse_args(["paginate", "book.epub", "--width", "-50"]).is_err());
        assert!(parse_args(["paginate", "book.epub", "--margin", "300"]).is_err());
    }

    #[test]
    fn parses_search_and_bench_defaults() {
        let s = parse_args(["search", "book.epub", "hello world", "--limit=5", "--db", "a.db"])
            .unwrap();
        assert_eq!(
            s,
            Command::Search(SearchArgs {
                epub_path: "book.epub".to_string(),
                query: "hello world".to_string(),
                db: Some("a.db".to_string()),
                limit: 5,
                json: false,
            })
        );

        let b = parse_args(["bench", "--strict", "--json"]).unwrap();
        assert_eq!(
            b,
            Command::Bench(BenchArgs {
                chapters: 100,
                words_per_chapter: 10_000,
                epub: None,
                db: None,
                iterations: 10,
                strict: true,
                json: true,
            })
        );

        assert!(parse_args(["bench", "--chapters", "0"]).is_err());
        assert!(parse_args(["bench", "--iterations", "0"]).is_err());
    }

    #[test]
    fn adversarial_rejects_excessive_bench_bounds() {
        assert!(parse_args(["bench", "--iterations", "4294967295"]).is_err());
        assert!(parse_args(["bench", "--iterations", "10001"]).is_err());
        assert!(parse_args(["bench", "--chapters", "100000000"]).is_err());
        assert!(parse_args(["bench", "--chapters", "10001"]).is_err());
        assert!(parse_args(["bench", "--words-per-chapter", "500001"]).is_err());
        assert!(
            parse_args(["bench", "--chapters", "10000", "--words-per-chapter", "10000"]).is_err()
        );
        // Exact boundary values within total words cap still accepted
        assert!(parse_args([
            "bench",
            "--chapters",
            "10000",
            "--words-per-chapter",
            "5000",
            "--iterations",
            "10000"
        ])
        .is_ok());
    }
}
