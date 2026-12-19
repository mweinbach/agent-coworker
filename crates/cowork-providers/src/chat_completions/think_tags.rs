#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThinkTagSplitState {
    pub in_think: bool,
    pub pending: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThinkTagChunkOutput {
    pub thinking_text: String,
    pub visible_text: String,
}

/// Incrementally splits inline `<think ...>...</think>` blocks from streaming text chunks across
/// arbitrary chunk boundaries without matching `<thinker>` or leaking tag markup.
pub fn split_think_tagged_text_chunk(
    state: &mut ThinkTagSplitState,
    chunk: &str,
) -> ThinkTagChunkOutput {
    let mut out = ThinkTagChunkOutput::default();
    if chunk.is_empty() {
        return out;
    }

    let mut buf = String::with_capacity(state.pending.len() + chunk.len());
    buf.push_str(&state.pending);
    buf.push_str(chunk);
    state.pending.clear();

    let mut cursor = 0usize;
    while cursor < buf.len() {
        let rest = &buf[cursor..];
        let Some(lt_rel) = rest.find('<') else {
            if state.in_think {
                out.thinking_text.push_str(rest);
            } else {
                out.visible_text.push_str(rest);
            }
            break;
        };

        if lt_rel > 0 {
            let before = &rest[..lt_rel];
            if state.in_think {
                out.thinking_text.push_str(before);
            } else {
                out.visible_text.push_str(before);
            }
            cursor += lt_rel;
            continue;
        }

        // `rest` starts with '<'
        if !state.in_think {
            const OPEN_PREFIX: &str = "<think";
            if rest.len() < OPEN_PREFIX.len() {
                if OPEN_PREFIX
                    .as_bytes()
                    .get(..rest.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(rest.as_bytes()))
                {
                    state.pending.push_str(rest);
                    break;
                }
                out.visible_text.push('<');
                cursor += 1;
                continue;
            }

            if rest.as_bytes()[..OPEN_PREFIX.len()].eq_ignore_ascii_case(OPEN_PREFIX.as_bytes()) {
                let after = &rest[OPEN_PREFIX.len()..];
                if after.is_empty() {
                    // Could still become `<think>`, `<think attr>`, or `<thinker>`
                    state.pending.push_str(rest);
                    break;
                }
                let next_byte = after.as_bytes()[0];
                if next_byte == b'>' {
                    state.in_think = true;
                    cursor += OPEN_PREFIX.len() + 1;
                    continue;
                }
                if next_byte.is_ascii_whitespace() {
                    match scan_think_open_tag_tail(after) {
                        OpenTagTail::Complete(len) => {
                            state.in_think = true;
                            cursor += OPEN_PREFIX.len() + len;
                            continue;
                        }
                        OpenTagTail::Incomplete => {
                            state.pending.push_str(rest);
                            break;
                        }
                        // Visible prose such as `<think about it, a > b`
                        OpenTagTail::Invalid => {}
                    }
                }
            }

            // Not a `<think>` opening tag (e.g. `<thinker>` or `<div>`)
            out.visible_text.push('<');
            cursor += 1;
        } else {
            const CLOSE_PREFIX: &str = "</think";
            if rest.len() < CLOSE_PREFIX.len() {
                if CLOSE_PREFIX
                    .as_bytes()
                    .get(..rest.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(rest.as_bytes()))
                {
                    state.pending.push_str(rest);
                    break;
                }
                out.thinking_text.push('<');
                cursor += 1;
                continue;
            }

            if rest.as_bytes()[..CLOSE_PREFIX.len()].eq_ignore_ascii_case(CLOSE_PREFIX.as_bytes()) {
                let after = &rest[CLOSE_PREFIX.len()..];
                let trimmed_ws = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
                let ws_len = after.len() - trimmed_ws.len();
                if ws_len <= MAX_OPEN_TAG_TAIL_BYTES {
                    if trimmed_ws.is_empty() {
                        state.pending.push_str(rest);
                        break;
                    }
                    if trimmed_ws.as_bytes()[0] == b'>' {
                        state.in_think = false;
                        cursor += CLOSE_PREFIX.len() + ws_len + 1;
                        continue;
                    }
                }
            }

            out.thinking_text.push('<');
            cursor += 1;
        }
    }

    out
}

/// Longest `<think ...>` attribute tail buffered while waiting for the closing `>`.
const MAX_OPEN_TAG_TAIL_BYTES: usize = 256;

enum OpenTagTail {
    /// A real tag: the byte length of the tail including the closing `>`.
    Complete(usize),
    /// Valid so far; more input is needed.
    Incomplete,
    /// Not tag syntax, so the `<` is visible text.
    Invalid,
}

/// Scans the text after `<think` (starting with whitespace) and accepts only whitespace and
/// `name="value"` / `name='value'` attributes before `>`.
fn scan_think_open_tag_tail(tail: &str) -> OpenTagTail {
    #[derive(Clone, Copy)]
    enum St {
        Space,
        Name,
        BeforeEq,
        AfterEq,
        Quoted(u8),
        AfterQuote,
    }
    let mut st = St::Space;
    for (i, &b) in tail.as_bytes().iter().enumerate() {
        if i >= MAX_OPEN_TAG_TAIL_BYTES {
            return OpenTagTail::Invalid;
        }
        st = match st {
            St::Space | St::AfterQuote if b == b'>' => return OpenTagTail::Complete(i + 1),
            St::Space | St::AfterQuote if b.is_ascii_whitespace() => St::Space,
            St::Space if b.is_ascii_alphabetic() || b == b'_' || b == b':' => St::Name,
            St::Name if b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'-') => {
                St::Name
            }
            St::Name | St::BeforeEq if b.is_ascii_whitespace() => St::BeforeEq,
            St::Name | St::BeforeEq if b == b'=' => St::AfterEq,
            St::AfterEq if b.is_ascii_whitespace() => St::AfterEq,
            St::AfterEq if b == b'"' || b == b'\'' => St::Quoted(b),
            St::Quoted(q) if b == q => St::AfterQuote,
            St::Quoted(q) => St::Quoted(q),
            _ => return OpenTagTail::Invalid,
        };
    }
    OpenTagTail::Incomplete
}

/// Flushes any trailing buffered tag prefix at end-of-stream.
pub fn flush_think_tag_split_state(state: &mut ThinkTagSplitState) -> ThinkTagChunkOutput {
    let tail = std::mem::take(&mut state.pending);
    if tail.is_empty() {
        return ThinkTagChunkOutput::default();
    }
    if state.in_think {
        ThinkTagChunkOutput {
            thinking_text: tail,
            visible_text: String::new(),
        }
    } else {
        ThinkTagChunkOutput {
            thinking_text: String::new(),
            visible_text: tail,
        }
    }
}

/// Convenience helper for splitting complete strings containing `<think>...</think>` tags.
pub fn split_think_tagged_text(text: &str) -> ThinkTagChunkOutput {
    let mut state = ThinkTagSplitState::default();
    let mut out = split_think_tagged_text_chunk(&mut state, text);
    let tail = flush_think_tag_split_state(&mut state);
    out.thinking_text.push_str(&tail.thinking_text);
    out.visible_text.push_str(&tail.visible_text);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_think_tag_bounds_trailing_whitespace() {
        let mut state = ThinkTagSplitState {
            in_think: true,
            pending: String::new(),
        };
        let at_limit = format!("</think{}", " ".repeat(MAX_OPEN_TAG_TAIL_BYTES));
        let out = split_think_tagged_text_chunk(&mut state, &at_limit);
        assert!(state.in_think);
        assert_eq!(state.pending, at_limit);
        assert!(out.thinking_text.is_empty());
        let closed = split_think_tagged_text_chunk(&mut state, ">done");
        assert!(!state.in_think);
        assert!(state.pending.is_empty());
        assert_eq!(closed.visible_text, "done");

        // One byte over the limit flushes as literal thinking text instead of buffering forever.
        let mut state = ThinkTagSplitState {
            in_think: true,
            pending: String::new(),
        };
        let over_limit = format!("</think{}", " ".repeat(MAX_OPEN_TAG_TAIL_BYTES + 1));
        let out = split_think_tagged_text_chunk(&mut state, &over_limit);
        assert!(state.in_think);
        assert!(state.pending.is_empty());
        assert_eq!(out.thinking_text, over_limit);
        let gt = split_think_tagged_text_chunk(&mut state, ">");
        assert!(state.in_think);
        assert_eq!(gt.thinking_text, ">");
        let end = split_think_tagged_text_chunk(&mut state, "</think>ok");
        assert!(!state.in_think);
        assert_eq!(end.visible_text, "ok");

        // Single-chunk input with > MAX_OPEN_TAG_TAIL_BYTES whitespace stays in thinking too.
        let single = split_think_tagged_text(&format!("<think>{over_limit}>rest</think>after"));
        assert_eq!(single.thinking_text, format!("{over_limit}>rest"));
        assert_eq!(single.visible_text, "after");
    }
}
