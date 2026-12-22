//! Minimal streaming WHATWG Server-Sent Events (SSE) parser (pure `std`).
//!
//! Callers should decode incoming byte chunks with streaming lossy UTF-8 before passing text to
//! [`SseParser::push`].

use std::collections::VecDeque;
use std::time::Duration;

/// One dispatched Server-Sent Event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SseEvent {
    /// Event type (`"message"` when no `event:` field was set or it was empty).
    pub event: String,
    /// Event payload with multi-line `data:` values joined by `'\n'`.
    pub data: String,
    /// Last event ID, persisted across events until overwritten by a NUL-free `id:` field.
    pub id: String,
    /// Optional reconnection delay parsed from an ASCII-digits-only `retry:` field.
    pub retry: Option<Duration>,
}

/// Incremental WHATWG HTML §9.2.6 event-stream parser.
///
/// Handles `\r\n`, `\r`, and `\n` line endings (including `\r\n` split across chunks), strips at
/// most one leading UTF-8 BOM (`\u{feff}`), skips `:comment` lines, strips at most one leading
/// space (`0x20`) after `:`, treats fields without `:` as having an empty value, ignores `id:`
/// values containing NUL (`\0`), parses `retry:` only when composed solely of ASCII digits, and
/// suppresses blank-line dispatches when no `data:` line was seen for the event.
#[derive(Debug, Default)]
pub struct SseParser {
    started: bool,
    pending_cr: bool,
    line_buf: String,
    event_type: String,
    data: String,
    last_event_id: String,
    retry: Option<Duration>,
    ready: VecDeque<SseEvent>,
}

impl SseParser {
    /// Creates a new parser with an empty last-event-ID buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds the next UTF-8 text chunk into the parser.
    ///
    /// Complete events are queued and can be drained with [`Self::pop_event`]. Unterminated
    /// trailing events at EOF are intentionally not dispatched per the WHATWG SSE specification.
    pub fn push(&mut self, mut chunk: &str) {
        if !self.started && !chunk.is_empty() {
            self.started = true;
            chunk = chunk.strip_prefix('\u{feff}').unwrap_or(chunk);
        }
        if chunk.is_empty() {
            return;
        }

        let bytes = chunk.as_bytes();
        let mut start = 0usize;
        if self.pending_cr {
            self.pending_cr = false;
            if bytes[0] == b'\n' {
                start = 1;
            }
        }

        let mut i = start;
        while i < bytes.len() {
            match bytes[i] {
                b'\r' | b'\n' => {
                    let is_cr = bytes[i] == b'\r';
                    let seg = &chunk[start..i];
                    if self.line_buf.is_empty() {
                        self.process_line(seg);
                    } else {
                        let mut line = std::mem::take(&mut self.line_buf);
                        line.push_str(seg);
                        self.process_line(&line);
                        line.clear();
                        self.line_buf = line;
                    }
                    if is_cr && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                        i += 2;
                    } else {
                        self.pending_cr = is_cr && i + 1 == bytes.len();
                        i += 1;
                    }
                    start = i;
                }
                _ => {
                    i += 1;
                }
            }
        }

        if start < chunk.len() {
            self.line_buf.push_str(&chunk[start..]);
        }
    }

    /// Removes and returns the next complete event in FIFO order.
    pub fn pop_event(&mut self) -> Option<SseEvent> {
        self.ready.pop_front()
    }

    fn process_line(&mut self, line: &str) {
        if line.is_empty() {
            if let Some(event) = self.dispatch() {
                self.ready.push_back(event);
            }
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((name, rest)) => (name, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line, ""),
        };
        match field {
            "event" => {
                self.event_type.clear();
                self.event_type.push_str(value);
            }
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" => {
                if !value.contains('\0') {
                    self.last_event_id.clear();
                    self.last_event_id.push_str(value);
                }
            }
            "retry" => {
                if !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(ms) = value.parse::<u64>()
                {
                    self.retry = Some(Duration::from_millis(ms));
                }
            }
            _ => {}
        }
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        if self.data.is_empty() {
            self.event_type.clear();
            self.retry = None;
            return None;
        }
        if self.data.ends_with('\n') {
            self.data.pop();
        }
        let event = if self.event_type.is_empty() {
            "message".to_owned()
        } else {
            std::mem::take(&mut self.event_type)
        };
        let data = std::mem::take(&mut self.data);
        let retry = self.retry.take();
        Some(SseEvent {
            event,
            data,
            id: self.last_event_id.clone(),
            retry,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_chunks(chunks: &[&str]) -> Vec<SseEvent> {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        for chunk in chunks {
            parser.push(chunk);
            while let Some(ev) = parser.pop_event() {
                events.push(ev);
            }
        }
        events
    }

    #[test]
    fn parses_basic_multiline_and_chunk_splits() {
        let events = parse_chunks(&[
            "data: Hel",
            "",
            "lo\n",
            "data: world\n\n",
            "event: custom\ndata: one\ndata: two\n\n",
            "data: unterminated\n",
        ]);
        assert_eq!(
            events,
            vec![
                SseEvent {
                    event: "message".to_owned(),
                    data: "Hello\nworld".to_owned(),
                    ..Default::default()
                },
                SseEvent {
                    event: "custom".to_owned(),
                    data: "one\ntwo".to_owned(),
                    ..Default::default()
                },
            ]
        );
    }

    #[test]
    fn handles_all_line_endings_and_split_crlf() {
        let events = parse_chunks(&[
            "data: lf\n\n",
            "data: crlf\r\n\r\n",
            "data: split\r",
            "\ndata: line2\r",
            "\n\r",
            "\n",
            "data: cr\r\r",
            "data: mixed\r\n\n",
        ]);
        let payloads: Vec<&str> = events.iter().map(|e| e.data.as_str()).collect();
        assert_eq!(payloads, vec!["lf", "crlf", "split\nline2", "cr", "mixed"]);
    }

    #[test]
    fn mid_chunk_cr_does_not_leak_pending_cr_across_chunk_boundary() {
        let data_of = |chunks: &[&str]| -> Vec<String> {
            parse_chunks(chunks).into_iter().map(|e| e.data).collect()
        };
        assert_eq!(data_of(&["data: a\rdata: b", "\n\n"]), vec!["a\nb"]);
        assert_eq!(data_of(&["data: a\r\rdata: b", "\n\n"]), vec!["a", "b"]);
        assert_eq!(
            data_of(&["data: a\rdata: b", "\ndata: c\n\n"]),
            vec!["a\nb\nc"]
        );
        assert_eq!(data_of(&["data: a\r", "", "\n\n"]), vec!["a"]);
        assert_eq!(data_of(&["data: a\r", "\n", "\n"]), vec!["a"]);
        assert_eq!(data_of(&["data: a\r\n", "\n"]), vec!["a"]);
    }

    #[test]
    fn strips_single_leading_bom_only() {
        assert_eq!(
            parse_chunks(&["\u{feff}data: ok\n\n"])
                .into_iter()
                .map(|e| e.data)
                .collect::<Vec<_>>(),
            vec!["ok"]
        );
        assert_eq!(
            parse_chunks(&["", "\u{feff}", "data: split\n\n"])
                .into_iter()
                .map(|e| e.data)
                .collect::<Vec<_>>(),
            vec!["split"]
        );
        assert_eq!(
            parse_chunks(&["\u{feff}\u{feff}data: ignored\n\ndata: after\n\n"])
                .into_iter()
                .map(|e| e.data)
                .collect::<Vec<_>>(),
            vec!["after"]
        );
        assert_eq!(
            parse_chunks(&["\u{feff}", "\u{feff}data: ignored\n\ndata: after\n\n"])
                .into_iter()
                .map(|e| e.data)
                .collect::<Vec<_>>(),
            vec!["after"]
        );
        assert!(parse_chunks(&["\u{feff}"]).is_empty());
    }

    #[test]
    fn handles_comments_single_space_strip_and_colonless_fields() {
        let events = parse_chunks(&[
            ": comment line\n\n",
            "data:no-space\n\n",
            "data: one-space\n\n",
            "data:  two-spaces\n\n",
            "data\n\n",
            "data\ndata\n\n",
            "event: stale\n\ndata: reset\n\n",
            "unknown: ignored\ndata: kept\n\n",
        ]);
        assert_eq!(
            events,
            vec![
                SseEvent {
                    event: "message".to_owned(),
                    data: "no-space".to_owned(),
                    ..Default::default()
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: "one-space".to_owned(),
                    ..Default::default()
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: " two-spaces".to_owned(),
                    ..Default::default()
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: String::new(),
                    ..Default::default()
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: "\n".to_owned(),
                    ..Default::default()
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: "reset".to_owned(),
                    ..Default::default()
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: "kept".to_owned(),
                    ..Default::default()
                },
            ]
        );
    }

    #[test]
    fn handles_id_persistence_nul_rejection_and_retry() {
        let events = parse_chunks(&[
            "id: 1\nretry: 2500\ndata: first\n\n",
            "id: bad\0id\nretry: +100\ndata: second\n\n",
            "retry: 12ms\nretry: \ndata: third\n\n",
            "id\ndata: fourth\n\n",
            "id: 9\n\ndata: fifth\n\n",
        ]);
        assert_eq!(
            events,
            vec![
                SseEvent {
                    event: "message".to_owned(),
                    data: "first".to_owned(),
                    id: "1".to_owned(),
                    retry: Some(Duration::from_millis(2500)),
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: "second".to_owned(),
                    id: "1".to_owned(),
                    retry: None,
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: "third".to_owned(),
                    id: "1".to_owned(),
                    retry: None,
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: "fourth".to_owned(),
                    id: String::new(),
                    retry: None,
                },
                SseEvent {
                    event: "message".to_owned(),
                    data: "fifth".to_owned(),
                    id: "9".to_owned(),
                    retry: None,
                },
            ]
        );
    }
}
