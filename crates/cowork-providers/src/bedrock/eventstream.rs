use aws_smithy_eventstream::frame::{DecodedFrame, MessageFrameDecoder, write_message_to};
use aws_smithy_types::event_stream::{Header, HeaderValue, Message};
use bytes::BytesMut;
use cowork_inference::ProviderTransportError;
use serde_json::{Value, json};

const MAX_EVENTSTREAM_FRAME_BYTES: usize = 24 * 1024 * 1024;
const EVENTSTREAM_PRELUDE_BYTES: usize = 12;
const EVENTSTREAM_MIN_FRAME_BYTES: usize = 16;

fn validate_eventstream_prelude(prelude: &[u8]) -> Result<usize, ProviderTransportError> {
    let total_len = u32::from_be_bytes([prelude[0], prelude[1], prelude[2], prelude[3]]) as usize;
    let header_len = u32::from_be_bytes([prelude[4], prelude[5], prelude[6], prelude[7]]) as usize;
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
    Ok(total_len)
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
    buffer: BytesMut,
    decoder: MessageFrameDecoder,
    /// Remaining body bytes (excluding the 12-byte prelude already consumed by `self.decoder`)
    /// when a validated frame is currently in progress.
    expected_body_len: Option<usize>,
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
            let need_in_buf = match self.expected_body_len {
                Some(body_len) => body_len,
                None => {
                    let need_prelude = EVENTSTREAM_PRELUDE_BYTES.saturating_sub(self.buffer.len());
                    let take = need_prelude.min(chunk.len());
                    self.buffer.extend_from_slice(&chunk[..take]);
                    chunk = &chunk[take..];
                    if self.buffer.len() < EVENTSTREAM_PRELUDE_BYTES {
                        break;
                    }
                    match validate_eventstream_prelude(&self.buffer) {
                        Ok(total_len) => total_len,
                        Err(err) => {
                            self.buffer.clear();
                            return Err(err);
                        }
                    }
                }
            };
            let take = need_in_buf
                .saturating_sub(self.buffer.len())
                .min(chunk.len());
            if take > 0 {
                self.buffer.extend_from_slice(&chunk[..take]);
                chunk = &chunk[take..];
            }
            match self.decoder.decode_frame(&mut self.buffer) {
                Ok(DecodedFrame::Incomplete) => {
                    if self.expected_body_len.is_none() {
                        self.expected_body_len = Some(need_in_buf - EVENTSTREAM_PRELUDE_BYTES);
                    }
                    break;
                }
                Ok(DecodedFrame::Complete(msg)) => {
                    self.expected_body_len = None;
                    decoded.push(decode_smithy_message(&msg)?);
                }
                Err(err) => {
                    self.expected_body_len = None;
                    self.buffer.clear();
                    self.decoder = MessageFrameDecoder::new();
                    return Err(ProviderTransportError::protocol(format!(
                        "Bedrock EventStream frame decode error: {err}"
                    )));
                }
            }
        }

        Ok(decoded)
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty() && self.expected_body_len.is_none()
    }
}

fn header_string(msg: &Message, name: &str) -> Option<String> {
    msg.headers()
        .iter()
        .find(|h| h.name().as_str() == name)
        .and_then(|h| h.value().as_string().ok())
        .map(|s| s.as_str().to_string())
}

fn decode_smithy_message(msg: &Message) -> Result<BedrockDecodedEvent, ProviderTransportError> {
    let msg_type = header_string(msg, ":message-type").unwrap_or_else(|| "event".to_string());
    let payload_bytes = msg.payload().as_ref();

    if msg_type == "exception" || msg_type == "error" {
        let exception_type = header_string(msg, ":exception-type")
            .or_else(|| header_string(msg, ":error-code"))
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
            header_string(msg, ":error-message").unwrap_or_else(|| exception_type.clone())
        };

        return Ok(BedrockDecodedEvent::Exception {
            exception_type,
            message,
        });
    }

    let event_type = header_string(msg, ":event-type").unwrap_or_default();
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

pub fn encode_eventstream_json_frame(
    event_type: &str,
    payload: &Value,
) -> Result<Vec<u8>, ProviderTransportError> {
    let payload_bytes = serde_json::to_vec(payload).map_err(|err| {
        ProviderTransportError::protocol(format!("Failed to serialize EventStream payload: {err}"))
    })?;
    let message = Message::new(payload_bytes)
        .add_header(Header::new(
            ":message-type",
            HeaderValue::String("event".into()),
        ))
        .add_header(Header::new(
            ":event-type",
            HeaderValue::String(event_type.to_string().into()),
        ))
        .add_header(Header::new(
            ":content-type",
            HeaderValue::String("application/json".into()),
        ));

    let mut buf = Vec::new();
    write_message_to(&message, &mut buf).map_err(|err| {
        ProviderTransportError::protocol(format!("Failed to encode EventStream frame: {err}"))
    })?;
    Ok(buf)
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
    let message = Message::new(payload_bytes)
        .add_header(Header::new(
            ":message-type",
            HeaderValue::String("exception".into()),
        ))
        .add_header(Header::new(
            ":exception-type",
            HeaderValue::String(exception_type.to_string().into()),
        ))
        .add_header(Header::new(
            ":content-type",
            HeaderValue::String("application/json".into()),
        ));

    let mut buf = Vec::new();
    write_message_to(&message, &mut buf).map_err(|err| {
        ProviderTransportError::protocol(format!(
            "Failed to encode EventStream exception frame: {err}"
        ))
    })?;
    Ok(buf)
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

    #[test]
    fn rejects_invalid_or_oversized_frame_preludes_before_decoding() {
        for bad in [
            prelude(0xFFFF_FFFF, 0),
            prelude((MAX_EVENTSTREAM_FRAME_BYTES + 1) as u32, 0),
            prelude(0, 0),
            prelude(15, 0),
            prelude(16, 1),
            prelude(20, 5),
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
