//! Synthetic EPUB 2/3 fixture generator and deterministic stress-book generator.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Cursor, Seek, Write};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::EpubError;
use crate::opf::EpubVersion;

/// Configuration for generating deterministic stress-test EPUB books.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StressConfig {
    /// Number of chapters (default: 100).
    pub chapters: usize,
    /// Approximate number of words per chapter (default: 10_000 -> ~1M words / ~3,000 pages).
    pub words_per_chapter: usize,
    /// Deterministic PRNG seed.
    pub seed: u64,
    /// Target EPUB specification version.
    pub version: EpubVersion,
}

impl Default for StressConfig {
    fn default() -> Self {
        Self {
            chapters: 100,
            words_per_chapter: 10_000,
            seed: 0x5645_4C4C_554D_0001,
            version: EpubVersion::V3,
        }
    }
}

/// Sentinel phrases deterministically placed in early, middle, and late chapters
/// for full-text search recall and benchmark verification.
pub const STRESS_SENTINELS: &[(&str, usize)] = &[
    ("kruthi_quantum_archipelago", 0),
    ("chronicle_of_the_obsidian_loom", 49),
    ("epilogue_meridian_resonance", 99),
];

/// Valid 67-byte 1x1 PNG used as a synthetic cover image.
const COVER_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
    0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
    0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8,
    0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
    0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

const CONTAINER_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

const BOOK_CSS: &str = r#"
body {
    font-family: Georgia, serif;
    line-height: 1.5;
    color: #222222;
}
h1, h2, h3 {
    font-family: "Helvetica Neue", sans-serif;
    text-align: center;
    page-break-after: avoid;
}
p {
    text-align: justify;
    text-indent: 1.2em;
    margin: 0 0 0.6em 0;
}
p.lead {
    text-indent: 0;
    font-size: 1.1em;
}
blockquote {
    margin: 0.8em 1.5em;
    font-style: italic;
}
.secret {
    display: none;
}
.callout {
    background-color: #f4f1ea;
    padding: 0.5em 1em;
}
"#;

/// Generate a rich multi-chapter synthetic EPUB 2 or EPUB 3 fixture in memory.
pub fn generate_sample_epub(version: EpubVersion) -> Result<Vec<u8>, EpubError> {
    let mut cursor = Cursor::new(Vec::new());
    write_sample_epub_to(version, &mut cursor)?;
    Ok(cursor.into_inner())
}

/// Generate a deterministic stress-test EPUB in memory.
pub fn generate_stress_epub(config: &StressConfig) -> Result<Vec<u8>, EpubError> {
    let mut cursor = Cursor::new(Vec::new());
    write_stress_epub_to(config, &mut cursor)?;
    Ok(cursor.into_inner())
}

/// Stream a deterministic stress-test EPUB directly to a file on disk without
/// buffering the entire archive in RAM.
pub fn write_stress_epub(
    config: &StressConfig,
    path: impl AsRef<Path>,
) -> Result<(), EpubError> {
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    write_stress_epub_to(config, writer)
}

fn write_sample_epub_to<W: Write + Seek>(
    version: EpubVersion,
    writer: W,
) -> Result<(), EpubError> {
    let mut zip = ZipWriter::new(writer);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    // Entry 0: uncompressed mimetype
    zip.start_file("mimetype", stored)?;
    zip.write_all(b"application/epub+zip")?;

    zip.start_file("META-INF/container.xml", deflated)?;
    zip.write_all(CONTAINER_XML.as_bytes())?;

    zip.start_file("OEBPS/styles/book.css", deflated)?;
    zip.write_all(BOOK_CSS.as_bytes())?;

    zip.start_file("OEBPS/images/cover.png", deflated)?;
    zip.write_all(COVER_PNG)?;

    let opf = match version {
        EpubVersion::V2 => r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="bookid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
    <dc:title>The Kruthi Specimen</dc:title>
    <dc:creator opf:role="aut">Ada Lovelace</dc:creator>
    <dc:creator opf:role="aut">Donald Knuth</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="bookid">urn:uuid:kruthi-sample-v2</dc:identifier>
    <dc:publisher>Kruthi Press</dc:publisher>
    <dc:description>A synthetic EPUB 2 specimen for testing Kruthi.</dc:description>
    <dc:subject>Typography</dc:subject>
    <dc:subject>Systems</dc:subject>
    <dc:date>2026-01-01</dc:date>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="css" href="styles/book.css" media-type="text/css"/>
    <item id="cover-img" href="images/cover.png" media-type="image/png"/>
    <item id="ch1" href="text/ch01.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="text/ch02.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch3" href="text/ch03.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx" page-progression-direction="ltr">
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
    <itemref idref="ch3"/>
  </spine>
</package>
"#,
        EpubVersion::V3 => r##"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bookid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title id="t1">The Kruthi Specimen</dc:title>
    <meta refines="#t1" property="title-type">main</meta>
    <dc:creator>Ada Lovelace</dc:creator>
    <dc:creator>Donald Knuth</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="bookid">urn:uuid:kruthi-sample-v3</dc:identifier>
    <dc:publisher>Kruthi Press</dc:publisher>
    <dc:description>A synthetic EPUB 3 specimen for testing Kruthi.</dc:description>
    <dc:subject>Typography</dc:subject>
    <dc:subject>Systems</dc:subject>
    <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="css" href="styles/book.css" media-type="text/css"/>
    <item id="cover-img" href="images/cover.png" media-type="image/png" properties="cover-image"/>
    <item id="ch1" href="text/ch01.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="text/ch02.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch3" href="text/ch03.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx" page-progression-direction="ltr">
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
    <itemref idref="ch3"/>
  </spine>
</package>
"##,
    };

    zip.start_file("OEBPS/content.opf", deflated)?;
    zip.write_all(opf.as_bytes())?;

    let ncx = r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:kruthi-sample"/></head>
  <docTitle><text>The Kruthi Specimen</text></docTitle>
  <navMap>
    <navPoint id="np1" playOrder="1">
      <navLabel><text>Chapter 1: Foundations</text></navLabel>
      <content src="text/ch01.xhtml"/>
      <navPoint id="np1a" playOrder="2">
        <navLabel><text>Section 1.1: Craft</text></navLabel>
        <content src="text/ch01.xhtml#sec1-1"/>
      </navPoint>
    </navPoint>
    <navPoint id="np2" playOrder="3">
      <navLabel><text>Chapter 2: Structures</text></navLabel>
      <content src="text/ch02.xhtml"/>
    </navPoint>
    <navPoint id="np3" playOrder="4">
      <navLabel><text>Chapter 3: Epilogue</text></navLabel>
      <content src="text/ch03.xhtml"/>
    </navPoint>
  </navMap>
</ncx>
"#;
    zip.start_file("OEBPS/toc.ncx", deflated)?;
    zip.write_all(ncx.as_bytes())?;

    if version == EpubVersion::V3 {
        let nav = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>Table of Contents</title></head>
<body>
  <nav epub:type="toc" id="toc">
    <h1>Contents</h1>
    <ol>
      <li>
        <a href="text/ch01.xhtml">Chapter 1: Foundations</a>
        <ol>
          <li><a href="text/ch01.xhtml#sec1-1">Section 1.1: Craft</a></li>
        </ol>
      </li>
      <li><a href="text/ch02.xhtml">Chapter 2: Structures</a></li>
      <li><a href="text/ch03.xhtml">Chapter 3: Epilogue</a></li>
    </ol>
  </nav>
</body>
</html>
"#;
        zip.start_file("OEBPS/nav.xhtml", deflated)?;
        zip.write_all(nav.as_bytes())?;
    }

    let ch1 = r##"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head>
  <title>Chapter 1: Foundations</title>
  <link rel="stylesheet" type="text/css" href="../styles/book.css"/>
  <style>.highlight { color: #8b0000; }</style>
</head>
<body>
  <script>console.log("must be stripped");</script>
  <h1>Chapter 1: Foundations</h1>
  <p class="lead">Typography is the craft of endowing <strong>human language</strong> with a <em>durable</em> visual form — even in a café with 日本語 and 📖.</p>
  <p class="secret">This hidden CSS paragraph must not appear.</p>
  <p hidden="hidden">This hidden-attribute paragraph must not appear.</p>
  <h2 id="sec1-1">Section 1.1: Craft</h2>
  <p>Consider inline <code>let x = 42;</code>, a note<sup><a href="#fn1">1</a></sup>, and a<br/>forced line break.</p>
  <blockquote><p>Good design is as little design as possible.</p></blockquote>
  <aside epub:type="footnote" id="fn1"><p>Footnote text for reference one.</p></aside>
</body>
</html>
"##;
    zip.start_file("OEBPS/text/ch01.xhtml", deflated)?;
    zip.write_all(ch1.as_bytes())?;

    let ch2 = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
  <title>Chapter 2: Structures</title>
  <link rel="stylesheet" type="text/css" href="../styles/book.css"/>
</head>
<body>
  <h1>Chapter 2: Structures</h1>
  <ul>
    <li>First unordered item</li>
    <li>Second unordered item</li>
  </ul>
  <ol start="3">
    <li>Third ordered item</li>
    <li>Fourth ordered item</li>
  </ol>
  <table>
    <thead><tr><th>Metric</th><th>Budget</th></tr></thead>
    <tbody><tr><td>Open</td><td>&lt; 20 ms</td></tr></tbody>
  </table>
  <figure>
    <img src="../images/cover.png" alt="Specimen Cover" width="1" height="1"/>
    <figcaption>Figure 1: Cover pixel</figcaption>
  </figure>
  <pre>fn main() {
    println!("kruthi");
}</pre>
  <hr/>
</body>
</html>
"#;
    zip.start_file("OEBPS/text/ch02.xhtml", deflated)?;
    zip.write_all(ch2.as_bytes())?;

    let ch3 = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
  <title>Chapter 3: Epilogue</title>
  <link rel="stylesheet" type="text/css" href="../styles/book.css"/>
</head>
<body>
  <h1>Chapter 3: Epilogue</h1>
  <div class="callout" style="text-align: right;">
    <p>Every great book ends cleanly, leaving space for the reader to reflect.</p>
  </div>
</body>
</html>
"#;
    zip.start_file("OEBPS/text/ch03.xhtml", deflated)?;
    zip.write_all(ch3.as_bytes())?;

    zip.finish()?;
    Ok(())
}

fn write_stress_epub_to<W: Write + Seek>(
    config: &StressConfig,
    writer: W,
) -> Result<(), EpubError> {
    let mut zip = ZipWriter::new(writer);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    // Entry 0: uncompressed mimetype
    zip.start_file("mimetype", stored)?;
    zip.write_all(b"application/epub+zip")?;

    zip.start_file("META-INF/container.xml", deflated)?;
    zip.write_all(CONTAINER_XML.as_bytes())?;

    zip.start_file("OEBPS/styles/book.css", deflated)?;
    zip.write_all(BOOK_CSS.as_bytes())?;

    zip.start_file("OEBPS/images/cover.png", deflated)?;
    zip.write_all(COVER_PNG)?;

    // Build OPF
    let mut opf = String::with_capacity(1024 + config.chapters * 140);
    let ver_str = match config.version {
        EpubVersion::V2 => "2.0",
        EpubVersion::V3 => "3.0",
    };
    let _ = write!(
        opf,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="{ver_str}" unique-identifier="bookid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Kruthi Stress Chronicle</dc:title>
    <dc:creator>Kruthi Generator</dc:creator>
    <dc:language>en</dc:language>
    <dc:identifier id="bookid">urn:uuid:kruthi-stress-{seed:016x}</dc:identifier>
    <dc:publisher>Kruthi Benchmark Suite</dc:publisher>
    <meta name="cover" content="cover-img"/>
    <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="css" href="styles/book.css" media-type="text/css"/>
    <item id="cover-img" href="images/cover.png" media-type="image/png" properties="cover-image"/>
"#,
        seed = config.seed
    );
    if config.version == EpubVersion::V3 {
        opf.push_str(
            "    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n",
        );
    }
    for ch in 0..config.chapters {
        let _ = writeln!(
            opf,
            "    <item id=\"ch{ch:04}\" href=\"text/ch{ch:04}.xhtml\" media-type=\"application/xhtml+xml\"/>"
        );
    }
    opf.push_str("  </manifest>\n  <spine toc=\"ncx\" page-progression-direction=\"ltr\">\n");
    for ch in 0..config.chapters {
        let _ = writeln!(opf, "    <itemref idref=\"ch{ch:04}\"/>");
    }
    opf.push_str("  </spine>\n</package>\n");

    zip.start_file("OEBPS/content.opf", deflated)?;
    zip.write_all(opf.as_bytes())?;

    // Build NCX
    let mut ncx = String::with_capacity(512 + config.chapters * 140);
    ncx.push_str(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:kruthi-stress"/></head>
  <docTitle><text>Kruthi Stress Chronicle</text></docTitle>
  <navMap>
"#,
    );
    for ch in 0..config.chapters {
        let num = ch + 1;
        let _ = writeln!(
            ncx,
            "    <navPoint id=\"np{num}\" playOrder=\"{num}\"><navLabel><text>Chapter {num}</text></navLabel><content src=\"text/ch{ch:04}.xhtml\"/></navPoint>"
        );
    }
    ncx.push_str("  </navMap>\n</ncx>\n");
    zip.start_file("OEBPS/toc.ncx", deflated)?;
    zip.write_all(ncx.as_bytes())?;

    // Build EPUB 3 Nav
    if config.version == EpubVersion::V3 {
        let mut nav = String::with_capacity(512 + config.chapters * 80);
        nav.push_str(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>Table of Contents</title></head>
<body>
  <nav epub:type="toc" id="toc">
    <h1>Contents</h1>
    <ol>
"#,
        );
        for ch in 0..config.chapters {
            let num = ch + 1;
            let _ = writeln!(
                nav,
                "      <li><a href=\"text/ch{ch:04}.xhtml\">Chapter {num}</a></li>"
            );
        }
        nav.push_str("    </ol>\n  </nav>\n</body>\n</html>\n");
        zip.start_file("OEBPS/nav.xhtml", deflated)?;
        zip.write_all(nav.as_bytes())?;
    }

    // Stream chapters one by one using a reusable String buffer
    let mut rng = XorShift64::new(config.seed);
    let mut ch_buf = String::with_capacity(config.words_per_chapter * 8 + 1024);

    for ch in 0..config.chapters {
        ch_buf.clear();
        let num = ch + 1;
        let _ = write!(
            ch_buf,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<head>
  <title>Chapter {num}</title>
  <link rel="stylesheet" type="text/css" href="../styles/book.css"/>
</head>
<body>
  <h1>Chapter {num}</h1>
"#
        );

        let mut remaining = config.words_per_chapter;
        let mut para_idx = 0usize;

        // Inject any sentinel phrases targeting this chapter
        let mut sentinels_for_ch: Vec<&str> = Vec::new();
        if config.chapters > 0 {
            for &(phrase, target) in STRESS_SENTINELS {
                let mapped = target.min(config.chapters - 1);
                if mapped == ch {
                    sentinels_for_ch.push(phrase);
                }
            }
        }

        while remaining > 0 {
            if para_idx > 0 && para_idx.is_multiple_of(12) {
                let sec = para_idx / 12;
                let _ = writeln!(ch_buf, "  <h2>Section {num}.{sec}</h2>");
            }

            let target_words = (60 + (rng.next_u64() % 51) as usize).min(remaining);
            let is_quote = para_idx > 0 && para_idx.is_multiple_of(17);
            if is_quote {
                ch_buf.push_str("  <blockquote><p>");
            } else if para_idx == 0 {
                ch_buf.push_str("  <p class=\"lead\">");
            } else {
                ch_buf.push_str("  <p>");
            }

            if para_idx == 1 && !sentinels_for_ch.is_empty() {
                for phrase in &sentinels_for_ch {
                    let _ = write!(ch_buf, "The archive recorded {phrase} in the ledger. ");
                }
                sentinels_for_ch.clear();
            }

            let mut w_in_para = 0usize;
            while w_in_para < target_words {
                let sent_len = (10 + (rng.next_u64() % 13) as usize).min(target_words - w_in_para);
                for s_i in 0..sent_len {
                    let word = VOCAB[(rng.next_u64() as usize) % VOCAB.len()];
                    if s_i == 0 {
                        let mut chars = word.chars();
                        if let Some(first) = chars.next() {
                            for up in first.to_uppercase() {
                                ch_buf.push(up);
                            }
                            ch_buf.push_str(chars.as_str());
                        }
                    } else if s_i == 4 && sent_len > 8 && (para_idx + s_i).is_multiple_of(5) {
                        ch_buf.push_str("<em>");
                        ch_buf.push_str(word);
                        ch_buf.push_str("</em>");
                    } else if s_i == 7 && sent_len > 10 && (para_idx + s_i).is_multiple_of(7) {
                        ch_buf.push_str("<strong>");
                        ch_buf.push_str(word);
                        ch_buf.push_str("</strong>");
                    } else {
                        ch_buf.push_str(word);
                    }

                    if s_i + 1 < sent_len {
                        if s_i == sent_len / 2 && sent_len > 12 {
                            ch_buf.push_str(", ");
                        } else {
                            ch_buf.push(' ');
                        }
                    } else {
                        ch_buf.push('.');
                    }
                }
                w_in_para += sent_len;
                if w_in_para < target_words {
                    ch_buf.push(' ');
                }
            }

            if is_quote {
                ch_buf.push_str("</p></blockquote>\n");
            } else {
                ch_buf.push_str("</p>\n");
            }

            remaining -= target_words;
            para_idx += 1;
        }

        // If chapter was very short (< 2 paragraphs), still inject any remaining sentinels
        if !sentinels_for_ch.is_empty() {
            ch_buf.push_str("  <p>");
            for phrase in sentinels_for_ch {
                let _ = write!(ch_buf, "Sentinel {phrase}. ");
            }
            ch_buf.push_str("</p>\n");
        }

        ch_buf.push_str("</body>\n</html>\n");

        let entry_name = format!("OEBPS/text/ch{ch:04}.xhtml");
        zip.start_file(&entry_name, deflated)?;
        zip.write_all(ch_buf.as_bytes())?;
    }

    zip.finish()?;
    Ok(())
}

/// Deterministic xorshift64 PRNG (zero external RNG dependencies).
struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }
}

/// Varied literary English vocabulary (2..=13 characters) for realistic Knuth-Plass line breaking.
const VOCAB: &[&str] = &[
    "the", "of", "and", "to", "in", "a", "that", "was", "with", "for", "on", "as", "by", "from",
    "at", "into", "over", "under", "through", "across", "beneath", "beyond", "between", "within",
    "light", "shadow", "lantern", "harbor", "meridian", "compass", "voyage", "archive", "parchment",
    "vellum", "ink", "margin", "chapter", "manuscript", "chronicle", "library", "galley", "folio",
    "stone", "river", "valley", "mountain", "horizon", "wind", "rain", "mist", "ember", "silver",
    "copper", "iron", "glass", "cedar", "oak", "pine", "willow", "meadow", "cliff", "shore",
    "vessel", "sail", "anchor", "rudder", "current", "tide", "beacon", "tower", "bridge", "arch",
    "courtyard", "cloister", "corridor", "chamber", "staircase", "window", "balcony", "terrace",
    "quiet", "ancient", "distant", "narrow", "deep", "clear", "bright", "faint", "steady", "swift",
    "patient", "careful", "silent", "solitary", "luminous", "weathered", "intricate", "delicate",
    "resilient", "measured", "certain", "sudden", "gentle", "austere", "velvet", "amber", "slate",
    "walked", "turned", "listened", "watched", "carried", "opened", "traced", "recorded", "remembered",
    "gathered", "followed", "crossed", "paused", "waited", "spoke", "wrote", "studied", "measured",
    "shaped", "carved", "folded", "bound", "returned", "wandered", "observed", "considered",
    "morning", "evening", "twilight", "midnight", "autumn", "winter", "spring", "summer", "season",
    "century", "moment", "hour", "silence", "echo", "whisper", "murmur", "rhythm", "cadence",
    "pattern", "structure", "balance", "harmony", "proportion", "clarity", "precision", "craft",
    "scholar", "navigator", "architect", "printer", "binder", "traveler", "keeper", "artisan",
    "astronomer", "cartographer", "historian", "storyteller", "witness", "messenger", "apprentice",
    "northward", "eastward", "southward", "westward", "slowly", "quietly", "clearly", "steadily",
];
