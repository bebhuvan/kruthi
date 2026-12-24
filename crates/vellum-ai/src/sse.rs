//! Spec-compliant Server-Sent Events (SSE) incremental parser.

use std::io::BufRead;

use crate::error::AiError;

/// A single parsed SSE event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// Optional `event:` field name (e.g. Anthropic `"content_block_delta"`).
    pub event: Option<String>,
    /// Joined `data:` payload lines (separated by `'\n'`).
    pub data: String,
}

/// Incremental WHATWG EventSource reader over any `BufRead`.
///
/// Handles:
/// - Both `\n` and `\r\n` line endings
/// - `: comment` keep-alive lines (e.g. OpenRouter `: OPENROUTER PROCESSING`)
/// - Multi-line `data:` fields joined with `\n`
/// - Named `event:` fields
/// - Flushing a trailing event at EOF even when the final blank line is omitted
pub struct SseReader<R: BufRead> {
    reader: R,
    line_buf: String,
    first_line: bool,
}

impl<R: BufRead> SseReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            line_buf: String::with_capacity(512),
            first_line: true,
        }
    }

    /// Reads and returns the next complete SSE event, or `Ok(None)` at EOF.
    pub fn next_event(&mut self) -> Result<Option<SseEvent>, AiError> {
        let mut event_name: Option<String> = None;
        let mut data_lines: Vec<String> = Vec::new();
        let mut has_data = false;

        loop {
            self.line_buf.clear();
            let bytes_read = self.reader.read_line(&mut self.line_buf)?;
            if bytes_read == 0 {
                if has_data {
                    return Ok(Some(SseEvent {
                        event: event_name,
                        data: data_lines.join("\n"),
                    }));
                }
                return Ok(None);
            }

            let line = self
                .line_buf
                .strip_suffix('\n')
                .unwrap_or(&self.line_buf);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let line = if self.first_line {
                self.first_line = false;
                line.strip_prefix('\u{feff}').unwrap_or(line)
            } else {
                line
            };

            if line.is_empty() {
                if has_data {
                    return Ok(Some(SseEvent {
                        event: event_name,
                        data: data_lines.join("\n"),
                    }));
                }
                // Blank line after comments or an event with no data resets event name.
                event_name = None;
                continue;
            }

            // Comment / keep-alive line (e.g. `: OPENROUTER PROCESSING`).
            if line.starts_with(':') {
                continue;
            }

            let (field, value) = match line.split_once(':') {
                Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                None => (line, ""),
            };

            match field {
                "event" => {
                    event_name = Some(value.to_string());
                }
                "data" => {
                    data_lines.push(value.to_string());
                    has_data = true;
                }
                // `id`, `retry`, and unknown fields are ignored per spec.
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn parses_crlf_comments_multiline_and_named_events() {
        let raw = concat!(
            ": OPENROUTER PROCESSING\r\n",
            "\r\n",
            "event: content_block_delta\r\n",
            "data: {\"text\":\"hello\"}\r\n",
            "\r\n",
            "data: line1\n",
            "data: line2\n",
            "\n",
            "data: final-without-trailing-blank"
        );

        let mut reader = SseReader::new(Cursor::new(raw.as_bytes()));

        let e1 = reader.next_event().unwrap().unwrap();
        assert_eq!(e1.event.as_deref(), Some("content_block_delta"));
        assert_eq!(e1.data, "{\"text\":\"hello\"}");

        let e2 = reader.next_event().unwrap().unwrap();
        assert_eq!(e2.event, None);
        assert_eq!(e2.data, "line1\nline2");

        let e3 = reader.next_event().unwrap().unwrap();
        assert_eq!(e3.event, None);
        assert_eq!(e3.data, "final-without-trailing-blank");

        assert_eq!(reader.next_event().unwrap(), None);
    }

    #[test]
    fn preserves_extra_leading_spaces_in_data() {
        let raw = "data:  two-spaces\n\n";
        let mut reader = SseReader::new(Cursor::new(raw.as_bytes()));
        let e = reader.next_event().unwrap().unwrap();
        // Per WHATWG spec, only a single space after ':' is stripped.
        assert_eq!(e.data, " two-spaces");
    }

    #[test]
    fn adversarial_strips_leading_utf8_bom_on_first_line() {
        let raw_data = "\u{feff}data: {\"hello\":1}\n\ndata: {\"hello\":2}\n\n";
        let mut reader = SseReader::new(Cursor::new(raw_data.as_bytes()));
        let e1 = reader.next_event().unwrap().expect("first event must not be dropped");
        assert_eq!(e1.event, None);
        assert_eq!(e1.data, "{\"hello\":1}");
        let e2 = reader.next_event().unwrap().expect("second event");
        assert_eq!(e2.data, "{\"hello\":2}");
        assert_eq!(reader.next_event().unwrap(), None);

        let raw_named = "\u{feff}event: content_block_delta\r\ndata: bom-named\r\n\r\n";
        let mut reader2 = SseReader::new(Cursor::new(raw_named.as_bytes()));
        let en = reader2.next_event().unwrap().expect("named event after BOM");
        assert_eq!(en.event.as_deref(), Some("content_block_delta"));
        assert_eq!(en.data, "bom-named");
        assert_eq!(reader2.next_event().unwrap(), None);
    }
}
