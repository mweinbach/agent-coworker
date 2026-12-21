use cowork_inference::ProviderTransportError;
use serde_json::{Value, json};

const MAX_EVENTSTREAM_FRAME_BYTES: usize = 24 * 1024 * 1024;
const MAX_EVENTSTREAM_HEADER_BYTES: usize = 128 * 1024;
const MAX_RETAINED_BUFFER_BYTES: usize = 256 * 1024;
const EVENTSTREAM_PRELUDE_BYTES: usize = 12;
const EVENTSTREAM_TRAILER_BYTES: usize = 4;
const EVENTSTREAM_MIN_FRAME_BYTES: usize = EVENTSTREAM_PRELUDE_BYTES + EVENTSTREAM_TRAILER_BYTES;
const HEADER_TYPE_STRING: u8 = 7;

fn read_u16_be(bytes: &[u8], pos: &mut usize) -> Result<u16, ProviderTransportError> {
    let slice = take_bytes(bytes, pos, 2, "truncated header length")?;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn take_bytes<'a>(
    bytes: &'a [u8],
    pos: &mut usize,
    len: usize,
    reason: &str,
) -> Result<&'a [u8], ProviderTransportError> {
    let end = pos
        .checked_add(len)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| {
            ProviderTransportError::protocol(format!(
                "Bedrock EventStream frame decode error: {reason}"
            ))
        })?;
    let slice = &bytes[*pos..end];
    *pos = end;
    Ok(slice)
}

fn validate_eventstream_prelude(prelude: &[u8]) -> Result<(usize, usize), ProviderTransportError> {
    let total_len = read_u32_be(prelude, 0) as usize;
    let header_len = read_u32_be(prelude, 4) as usize;
    if !(EVENTSTREAM_MIN_FRAME_BYTES..=MAX_EVENTSTREAM_FRAME_BYTES).contains(&total_len) {
        return Err(ProviderTransportError::protocol(format!(
            "Bedrock EventStream frame length {total_len} out of bounds ({EVENTSTREAM_MIN_FRAME_BYTES}..={MAX_EVENTSTREAM_FRAME_BYTES})"
        )));
    }
    if header_len > total_len - EVENTSTREAM_MIN_FRAME_BYTES {
        return Err(ProviderTransportError::protocol(format!(
            "Bedrock EventStream header length {header_len} exceeds frame bounds (total_len={total_len})"
        )));
    }
    if header_len == 1 || header_len > MAX_EVENTSTREAM_HEADER_BYTES {
        return Err(ProviderTransportError::protocol(format!(
            "Bedrock EventStream header length {header_len} is invalid"
        )));
    }
    let prelude_crc = read_u32_be(prelude, 8);
    let expected_crc = crc32fast::hash(&prelude[..8]);
    if prelude_crc != expected_crc {
        return Err(ProviderTransportError::protocol(format!(
            "Bedrock EventStream frame decode error: prelude CRC mismatch (expected {expected_crc:#010x}, got {prelude_crc:#010x})"
        )));
    }
    Ok((total_len, header_len))
}

#[derive(Debug, Clone, PartialEq)]
pub enum BedrockDecodedEvent {
    Event {
        event_type: String,
        payload: Value,
    },
    Exception {
        exception_type: String,
        message: String,
    },
}

#[derive(Debug, Default)]
pub struct BedrockStreamFrameDecoder {
    buffer: Vec<u8>,
    /// Validated `(total_len, header_len)` for the frame currently accumulating in `self.buffer`.
    current_frame: Option<(usize, usize)>,
}

impl BedrockStreamFrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_bytes(
        &mut self,
        mut chunk: &[u8],
    ) -> Result<Vec<BedrockDecodedEvent>, ProviderTransportError> {
        let mut decoded = Vec::new();
        while !chunk.is_empty() {
            let (total_len, header_len) = match self.current_frame {
                Some(frame) => frame,
                None => {
                    let need_prelude = EVENTSTREAM_PRELUDE_BYTES - self.buffer.len();
                    let take = need_prelude.min(chunk.len());
                    self.buffer.extend_from_slice(&chunk[..take]);
                    chunk = &chunk[take..];
                    if self.buffer.len() < EVENTSTREAM_PRELUDE_BYTES {
                        break;
                    }
                    let frame = match validate_eventstream_prelude(&self.buffer) {
                        Ok(frame) => frame,
                        Err(err) => {
                            self.reset();
                            return Err(err);
                        }
                    };
                    self.current_frame = Some(frame);
                    frame
                }
            };
            let take = (total_len - self.buffer.len()).min(chunk.len());
            if take > 0 {
                self.buffer.extend_from_slice(&chunk[..take]);
                chunk = &chunk[take..];
            }
            if self.buffer.len() < total_len {
                break;
            }
            let result = decode_eventstream_frame(&self.buffer, header_len);
            self.reset();
            decoded.push(result?);
        }

        Ok(decoded)
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty() && self.current_frame.is_none()
    }

    fn reset(&mut self) {
        self.current_frame = None;
        if self.buffer.capacity() > MAX_RETAINED_BUFFER_BYTES {
            self.buffer = Vec::new();
        } else {
            self.buffer.clear();
        }
    }
}

fn decode_headers(headers: &[u8]) -> Result<Vec<(&str, Option<&str>)>, ProviderTransportError> {
    let mut pos = 0;
    let mut parsed = Vec::new();
    while pos < headers.len() {
        let name_len =
            take_bytes(headers, &mut pos, 1, "truncated header name length")?[0] as usize;
        let name_bytes = take_bytes(headers, &mut pos, name_len, "truncated header name")?;
        let name = std::str::from_utf8(name_bytes).map_err(|_| {
            ProviderTransportError::protocol(
                "Bedrock EventStream frame decode error: invalid UTF-8 header name",
            )
        })?;
        let value_type = take_bytes(headers, &mut pos, 1, "truncated header value type")?[0];
        let string_val = match value_type {
            0 | 1 => None, // bool_true / bool_false
            2 => {
                take_bytes(headers, &mut pos, 1, "truncated byte header")?;
                None
            }
            3 => {
                take_bytes(headers, &mut pos, 2, "truncated short header")?;
                None
            }
            4 => {
                take_bytes(headers, &mut pos, 4, "truncated int header")?;
                None
            }
            5 | 8 => {
                // long / timestamp
                take_bytes(headers, &mut pos, 8, "truncated 64-bit header")?;
                None
            }
            6 => {
                let len = read_u16_be(headers, &mut pos)? as usize;
                take_bytes(headers, &mut pos, len, "truncated bytes header")?;
                None
            }
            HEADER_TYPE_STRING => {
                let len = read_u16_be(headers, &mut pos)? as usize;
                let val_bytes = take_bytes(headers, &mut pos, len, "truncated string header")?;
                let val = std::str::from_utf8(val_bytes).map_err(|_| {
                    ProviderTransportError::protocol(
                        "Bedrock EventStream frame decode error: invalid UTF-8 header value",
                    )
                })?;
                Some(val)
            }
            9 => {
                take_bytes(headers, &mut pos, 16, "truncated uuid header")?;
                None
            }
            other => {
                return Err(ProviderTransportError::protocol(format!(
                    "Bedrock EventStream frame decode error: unknown header value type {other}"
                )));
            }
        };
        parsed.push((name, string_val));
    }
    Ok(parsed)
}

fn header_string(headers: &[(&str, Option<&str>)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| *k == name)
        .and_then(|(_, v)| *v)
        .map(str::to_owned)
}

fn decode_eventstream_frame(
    frame: &[u8],
    header_len: usize,
) -> Result<BedrockDecodedEvent, ProviderTransportError> {
    let body_end = frame.len() - EVENTSTREAM_TRAILER_BYTES;
    let message_crc = read_u32_be(frame, body_end);
    let expected_crc = crc32fast::hash(&frame[..body_end]);
    if message_crc != expected_crc {
        return Err(ProviderTransportError::protocol(format!(
            "Bedrock EventStream frame decode error: message CRC mismatch (expected {expected_crc:#010x}, got {message_crc:#010x})"
        )));
    }

    let headers_end = EVENTSTREAM_PRELUDE_BYTES + header_len;
    let headers = decode_headers(&frame[EVENTSTREAM_PRELUDE_BYTES..headers_end])?;
    let payload_bytes = &frame[headers_end..body_end];

    let msg_type = header_string(&headers, ":message-type").unwrap_or_else(|| "event".to_string());

    if msg_type == "exception" || msg_type == "error" {
        let exception_type = header_string(&headers, ":exception-type")
            .or_else(|| header_string(&headers, ":error-code"))
            .unwrap_or_else(|| "unknownException".to_string());

        let message = if !payload_bytes.is_empty() {
            if let Ok(json_val) = serde_json::from_slice::<Value>(payload_bytes) {
                json_val
                    .get("message")
                    .or_else(|| json_val.get("Message"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| json_val.to_string())
            } else {
                String::from_utf8_lossy(payload_bytes).into_owned()
            }
        } else {
            header_string(&headers, ":error-message").unwrap_or_else(|| exception_type.clone())
        };

        return Ok(BedrockDecodedEvent::Exception {
            exception_type,
            message,
        });
    }

    let event_type = header_string(&headers, ":event-type").unwrap_or_default();
    let payload = if payload_bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice::<Value>(payload_bytes).map_err(|err| {
            ProviderTransportError::protocol(format!(
                "Invalid JSON in Bedrock EventStream frame ({event_type}): {err}"
            ))
        })?
    };

    Ok(BedrockDecodedEvent::Event {
        event_type,
        payload,
    })
}

fn encode_eventstream_frame(headers: &[(&str, &str)], payload: &[u8]) -> Result<Vec<u8>, String> {
    let mut header_bytes = Vec::new();
    for &(name, value) in headers {
        let name_len =
            u8::try_from(name.len()).map_err(|_| "header name exceeds 255 bytes".to_owned())?;
        let val_len = u16::try_from(value.len())
            .map_err(|_| "header value exceeds 65535 bytes".to_owned())?;
        header_bytes.push(name_len);
        header_bytes.extend_from_slice(name.as_bytes());
        header_bytes.push(HEADER_TYPE_STRING);
        header_bytes.extend_from_slice(&val_len.to_be_bytes());
        header_bytes.extend_from_slice(value.as_bytes());
    }
    if header_bytes.len() > MAX_EVENTSTREAM_HEADER_BYTES {
        return Err(format!(
            "headers length {} exceeds maximum {MAX_EVENTSTREAM_HEADER_BYTES}",
            header_bytes.len()
        ));
    }
    let total_len = EVENTSTREAM_MIN_FRAME_BYTES
        .checked_add(header_bytes.len())
        .and_then(|n| n.checked_add(payload.len()))
        .ok_or_else(|| "frame length overflow".to_owned())?;
    if total_len > MAX_EVENTSTREAM_FRAME_BYTES {
        return Err(format!(
            "frame length {total_len} exceeds maximum {MAX_EVENTSTREAM_FRAME_BYTES}"
        ));
    }
    let total_len_u32 = u32::try_from(total_len).map_err(|_| "frame length overflow".to_owned())?;
    let header_len_u32 =
        u32::try_from(header_bytes.len()).map_err(|_| "header length overflow".to_owned())?;

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&total_len_u32.to_be_bytes());
    out.extend_from_slice(&header_len_u32.to_be_bytes());
    let prelude_crc = crc32fast::hash(&out[..8]);
    out.extend_from_slice(&prelude_crc.to_be_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(payload);
    let message_crc = crc32fast::hash(&out);
    out.extend_from_slice(&message_crc.to_be_bytes());
    Ok(out)
}

pub fn encode_eventstream_json_frame(
    event_type: &str,
    payload: &Value,
) -> Result<Vec<u8>, ProviderTransportError> {
    let payload_bytes = serde_json::to_vec(payload).map_err(|err| {
        ProviderTransportError::protocol(format!("Failed to serialize EventStream payload: {err}"))
    })?;
    encode_eventstream_frame(
        &[
            (":message-type", "event"),
            (":event-type", event_type),
            (":content-type", "application/json"),
        ],
        &payload_bytes,
    )
    .map_err(|err| {
        ProviderTransportError::protocol(format!("Failed to encode EventStream frame: {err}"))
    })
}

pub fn encode_eventstream_exception_frame(
    exception_type: &str,
    message_text: &str,
) -> Result<Vec<u8>, ProviderTransportError> {
    let payload_bytes = serde_json::to_vec(&json!({ "message": message_text })).map_err(|err| {
        ProviderTransportError::protocol(format!(
            "Failed to serialize EventStream exception: {err}"
        ))
    })?;
    encode_eventstream_frame(
        &[
            (":message-type", "exception"),
            (":exception-type", exception_type),
            (":content-type", "application/json"),
        ],
        &payload_bytes,
    )
    .map_err(|err| {
        ProviderTransportError::protocol(format!(
            "Failed to encode EventStream exception frame: {err}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prelude(total_len: u32, header_len: u32) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[..4].copy_from_slice(&total_len.to_be_bytes());
        out[4..8].copy_from_slice(&header_len.to_be_bytes());
        out
    }

    fn wrap_raw_frame(header_bytes: &[u8], payload: &[u8]) -> Vec<u8> {
        let total_len = (EVENTSTREAM_MIN_FRAME_BYTES + header_bytes.len() + payload.len()) as u32;
        let header_len = header_bytes.len() as u32;
        let mut out = Vec::with_capacity(total_len as usize);
        out.extend_from_slice(&total_len.to_be_bytes());
        out.extend_from_slice(&header_len.to_be_bytes());
        out.extend_from_slice(&crc32fast::hash(&out[..8]).to_be_bytes());
        out.extend_from_slice(header_bytes);
        out.extend_from_slice(payload);
        out.extend_from_slice(&crc32fast::hash(&out).to_be_bytes());
        out
    }

    #[test]
    fn rejects_invalid_or_oversized_frame_preludes_before_decoding() {
        for bad in [
            prelude(0xFFFF_FFFF, 0),
            prelude((MAX_EVENTSTREAM_FRAME_BYTES + 1) as u32, 0),
            prelude(0, 0),
            prelude(15, 0),
            prelude(16, 1),
            prelude(20, 5),
            prelude(20, 1),
            prelude(EVENTSTREAM_MIN_FRAME_BYTES as u32, 0), // bad prelude CRC
        ] {
            let mut decoder = BedrockStreamFrameDecoder::new();
            let err = decoder
                .push_bytes(&bad)
                .expect_err("invalid prelude must be rejected");
            assert!(
                err.message.contains("Bedrock EventStream"),
                "{}",
                err.message
            );
            assert!(decoder.is_empty());
        }
    }

    #[test]
    fn matches_aws_crt_wire_vector() {
        let encoded =
            encode_eventstream_frame(&[("content-type", "application/json")], b"{'foo':'bar'}")
                .unwrap();
        let expected: &[u8] = &[
            0x00, 0x00, 0x00, 0x3D, 0x00, 0x00, 0x00, 0x20, 0x07, 0xFD, 0x83, 0x96, 0x0C, b'c',
            b'o', b'n', b't', b'e', b'n', b't', b'-', b't', b'y', b'p', b'e', 0x07, 0x00, 0x10,
            b'a', b'p', b'p', b'l', b'i', b'c', b'a', b't', b'i', b'o', b'n', b'/', b'j', b's',
            b'o', b'n', 0x7b, 0x27, 0x66, 0x6f, 0x6f, 0x27, 0x3a, 0x27, 0x62, 0x61, 0x72, 0x27,
            0x7d, 0x8D, 0x9C, 0x08, 0xB1,
        ];
        assert_eq!(encoded, expected);
    }

    #[test]
    fn skips_all_non_string_header_wire_types_and_rejects_bad_crc_or_headers() {
        let mut hdrs = Vec::new();
        let push_hdr = |buf: &mut Vec<u8>, name: &[u8], tag: u8, body: &[u8]| {
            buf.push(name.len() as u8);
            buf.extend_from_slice(name);
            buf.push(tag);
            buf.extend_from_slice(body);
        };
        push_hdr(&mut hdrs, b"t", 0, &[]);
        push_hdr(&mut hdrs, b"f", 1, &[]);
        push_hdr(&mut hdrs, b"b", 2, &[0x7f]);
        push_hdr(&mut hdrs, b"s", 3, &[0x01, 0x02]);
        push_hdr(&mut hdrs, b"i", 4, &[0; 4]);
        push_hdr(&mut hdrs, b"l", 5, &[0; 8]);
        push_hdr(&mut hdrs, b"bin", 6, &[0x00, 0x03, 1, 2, 3]);
        push_hdr(&mut hdrs, b"ts", 8, &[0; 8]);
        push_hdr(&mut hdrs, b"u", 9, &[0; 16]);
        push_hdr(&mut hdrs, b":message-type", 7, b"\x00\x05event");
        push_hdr(&mut hdrs, b":event-type", 7, b"\x00\x04ping");
        let frame = wrap_raw_frame(&hdrs, b"{\"ok\":true}");

        let mut decoder = BedrockStreamFrameDecoder::new();
        let events = decoder.push_bytes(&frame).unwrap();
        assert_eq!(
            events,
            vec![BedrockDecodedEvent::Event {
                event_type: "ping".into(),
                payload: json!({ "ok": true }),
            }]
        );

        let mut bad_crc = frame;
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 0xff;
        assert!(decoder.push_bytes(&bad_crc).is_err());
        assert!(decoder.is_empty());

        for bad_hdr in [
            wrap_raw_frame(&[1, b'x', 10], b""),            // unknown tag
            wrap_raw_frame(&[1, 0xff, 0], b""),             // invalid UTF-8 name
            wrap_raw_frame(&[1, b'x', 7, 0, 1, 0xff], b""), // invalid UTF-8 string value
            wrap_raw_frame(&[1, b'x', 9, 0, 0], b""),       // truncated uuid
        ] {
            assert!(decoder.push_bytes(&bad_hdr).is_err());
            assert!(decoder.is_empty());
        }
    }

    #[test]
    fn decodes_valid_frames_byte_by_byte_and_back_to_back() {
        let frame_a =
            encode_eventstream_json_frame("messageStart", &json!({ "role": "assistant" })).unwrap();
        let frame_b =
            encode_eventstream_json_frame("messageStop", &json!({ "stopReason": "end_turn" }))
                .unwrap();

        let mut decoder = BedrockStreamFrameDecoder::new();
        let mut events = Vec::new();
        for &byte in frame_a.iter().chain(&frame_b) {
            events.extend(decoder.push_bytes(&[byte]).unwrap());
        }
        assert!(decoder.is_empty());
        assert_eq!(events.len(), 2);

        let mut combined = frame_a;
        combined.extend_from_slice(&frame_b);
        let all = decoder.push_bytes(&combined).unwrap();
        assert!(decoder.is_empty());
        assert_eq!(all, events);
    }
}
