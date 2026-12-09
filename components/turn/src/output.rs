//! Required response encoding boundary. Never write a partial or oversized reply.
use crate::{
    Outcome,
    contract::{Failure, ProviderCompleted, ResponseResult},
    definitions::MAX_OUTPUT_BYTES,
};
use std::io::{self, Write};

fn wire_product(outcome: &Outcome) -> mrc_wire_provider::turn::Product<crate::replay::Replay> {
    let evidence = mrc_wire_provider::turn::Evidence {
        result_complete: outcome.status == crate::Status::Completed,
        turn: outcome.result.clone(),
        provider_response: outcome.provider_response.as_ref().map(|v| v.as_object().expect("provider response object").clone()),
        provider_events: outcome.provider_events.clone(),
        provider_error: outcome.provider_error.as_ref().map(|v| v.as_object().expect("provider error object").clone()),
    };
    let product = mrc_wire_provider::turn::Product(protocol::component::Product {
        protocol: protocol::component::ComponentProtocol::Component, version: 1,
        trace_id: outcome.trace_id.expect("admitted turn product"),
        request_id: outcome.request_id.clone(), result: evidence,
    });
    product
}
pub fn product(outcome: &Outcome) -> serde_json::Value {
    serde_json::to_value(wire_product(outcome)).expect("turn product encoding")
}

struct BoundedBuffer {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}
impl Write for BoundedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            self.exceeded = true;
            return Err(io::Error::other("response limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn bounded(outcome: &Outcome, limit: usize) -> Result<Vec<u8>, Failure> {
    if outcome.trace_id.is_none() { return Err(Failure::new("output_encode_failed")); }
    let product = wire_product(outcome);
    protocol::validation::Validate::validate(&product)
        .map_err(|_| Failure::new("output_encode_failed"))?;
    let mut buffer = BoundedBuffer {
        bytes: Vec::new(),
        limit,
        exceeded: false,
    };
    serde_json::to_writer(&mut buffer, &serde_json::to_value(product).map_err(|_| Failure::new("output_encode_failed"))?).map_err(|_| {
        Failure::new(if buffer.exceeded {
            "response_limit"
        } else {
            "output_encode_failed"
        })
    })?;
    buffer.bytes.push(b'\n');
    Ok(buffer.bytes)
}
/// Replace an undeliverable completed result with a bounded, truthful limit.
/// The final outcome is also the one used for terminal observations.
pub fn encode(outcome: &mut Outcome) -> Result<Vec<u8>, Failure> {
    encode_with_limit(outcome, MAX_OUTPUT_BYTES as usize)
}
fn encode_with_limit(outcome: &mut Outcome, limit: usize) -> Result<Vec<u8>, Failure> {
    match bounded(outcome, limit) {
        Err(error) if error.code == "response_limit" => {
            if !matches!(outcome.result, Some(ResponseResult::Complete(_))) {
                return Err(error);
            }
            let trace_id = outcome.trace_id;
            let request_id = outcome.request_id.take();
            *outcome = Outcome::from_result(Err(Failure::new("response_limit")));
            outcome.request_id = request_id; outcome.trace_id = trace_id;
            outcome.result = Some(ResponseResult::Undeliverable(ProviderCompleted {
                provider_completed: true,
            }));
            bounded(outcome, limit)
        }
        result => result,
    }
}
/// Bounded update encoder. Delivery belongs to the executable adapter.
pub struct StreamEncoder {
    trace_id: protocol::TraceId,
    request_id: Option<String>,
    sequence: u64,
    bytes: usize,
}
impl StreamEncoder {
    pub fn new(trace_id: protocol::TraceId, request_id: Option<String>) -> Self {
        Self { trace_id, request_id, sequence: 0, bytes: 0 }
    }
    pub fn encode(&mut self, delta: &mrc_wire_provider::turn::TextDelta, timestamp_ms: i64) -> Result<Vec<Vec<u8>>, Failure> {
        use mrc_wire_provider::turn::{DeltaData, DeltaType, StreamData, StreamFrame};
        use protocol::validation::Validate;
        delta.validate().map_err(|_| Failure::uncertain("output_encode_failed"))?;
        let mut remaining = delta.text.as_str();
        let mut lines = Vec::new();
        let mut sequence = self.sequence;
        let mut bytes = self.bytes;
        while !remaining.is_empty() {
            let mut end = remaining.len().min(crate::definitions::MAX_DELTA_TEXT_BYTES);
            while !remaining.is_char_boundary(end) { end -= 1; }
            let piece = mrc_wire_provider::turn::TextDelta {
                channel: delta.channel, phase: delta.phase, output_index: delta.output_index, part_index: delta.part_index, text: remaining[..end].into(),
            };
            sequence += 1;
            bytes += serde_json::to_vec(&piece.text).expect("text JSON").len();
            let frame: StreamFrame = StreamFrame(protocol::component::Product {
                protocol: protocol::component::ComponentProtocol::Component, version: 1,
                trace_id: self.trace_id, request_id: self.request_id.clone(),
                result: StreamData::Delta(DeltaData { kind: DeltaType::TextDelta, sequence, timestamp_ms, delta: piece }),
            });
            frame.validate().map_err(|_| Failure::uncertain("output_encode_failed"))?;
            let mut line = serde_json::to_vec(&frame).map_err(|_| Failure::uncertain("output_encode_failed"))?;
            line.push(b'\n');
            if bytes > crate::definitions::MAX_STREAM_BYTES {
                let mut failure=Failure::uncertain("response_limit");
                failure.facts=serde_json::json!({"boundary":"turn_text","observed_bytes":bytes,"limit_bytes":crate::definitions::MAX_STREAM_BYTES}).as_object().unwrap().clone();
                return Err(failure);
            }
            lines.push(line); remaining = &remaining[end..];
        }
        self.sequence = sequence; self.bytes = bytes;
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Status, contract::Turn};
    use serde_json::json;
    #[test]
    fn delta_frames_split_utf8_and_enforce_cumulative_budget_without_truncation() {
        use protocol::codec;
        use mrc_wire_provider::turn::{TextDelta, TextChannel, StreamFrame, StreamData};
        let trace = protocol::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap();
        let mut encoder = StreamEncoder::new(trace, Some("turn-1".into()));
        let delta = TextDelta { channel: TextChannel::Answer, phase: None, output_index: 1, part_index: 2, text: "界\n\"".repeat(5000) };
        let lines = encoder.encode(&delta, 12).unwrap(); assert!(lines.len() > 1);
        let mut text = String::new();
        for (index, line) in lines.iter().enumerate() {
            assert!(line.len() <= 65536);
            let frame: StreamFrame = codec::decode(line, 65536).unwrap();
            let StreamData::Delta(data) = frame.0.result else { panic!("delta") };
            assert_eq!(data.sequence, index as u64 + 1); assert_eq!(data.delta.part_index, 2);
            text.push_str(&data.delta.text);
        }
        assert_eq!(text, delta.text);
        encoder.bytes = crate::definitions::MAX_STREAM_BYTES - 1;
        let sequence = encoder.sequence;
        assert_eq!(encoder.encode(&delta, 13).unwrap_err().code, "response_limit");
        assert_eq!(encoder.sequence, sequence); // rejected event is not partially encoded
    }
    fn completed(text: String) -> Outcome {
        let replay = serde_json::from_value(json!({"version":1,"provider":"openai_responses",
            "output":[{"type":"message","role":"assistant","status":"completed",
                       "content":[{"type":"output_text","text":text}]}]}))
        .unwrap();
        let mut outcome = Outcome::from_result(Ok(Turn {
            text,
            calls: vec![],
            replay,
            usage: None,
            provider_response: json!({"status":"completed"}),
            provider_events:vec![],
        }));
        outcome.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        outcome.request_id = Some("correlation".into());
        outcome
    }
    #[test]
    fn producer_rejects_malformed_completed_call_using_shared_contract() {
        let mut outcome = completed("reply".into());
        outcome.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        if let Some(ResponseResult::Complete(result)) = &mut outcome.result {
            result.calls.push(crate::contract::Call {
                id: String::new(), name: "exec".into(), arguments: serde_json::json!({}),
            });
        }
        assert_eq!(bounded(&outcome, 4096).unwrap_err().code, "output_encode_failed");
    }
    #[test]
    fn exact_serialized_bound_includes_escaping_envelope_and_id_not_newline() {
        let mut outcome = completed("\"\\\n".repeat(100));
        outcome.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let expected = serde_json::to_vec(&product(&outcome)).unwrap();
        assert!(expected.len() > 100 * 3 * 2);
        let line = encode_with_limit(&mut outcome, expected.len()).unwrap();
        assert_eq!(&line[..line.len() - 1], expected);
        assert_eq!(outcome.status, Status::Completed);
        let value: serde_json::Value = serde_json::from_slice(&line).unwrap();
        protocol::codec::decode::<mrc_wire_provider::turn::Product>(&serde_json::to_vec(&value).unwrap(), crate::definitions::MAX_OUTPUT_BYTES as usize)
            .unwrap();
        let line = encode_with_limit(&mut outcome, expected.len() - 1).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&line).unwrap();
        let checked = value.clone();
        protocol::codec::decode::<mrc_wire_provider::turn::Product>(&serde_json::to_vec(&checked).unwrap(), crate::definitions::MAX_OUTPUT_BYTES as usize)
            .unwrap();
        for marker in [serde_json::json!(false), serde_json::json!(null)] {
            let mut bad = value.clone();
            bad["result"]["turn"]["provider_completed"] = marker;
            assert!(
                protocol::codec::decode::<mrc_wire_provider::turn::Product>(&serde_json::to_vec(&bad).unwrap(), crate::definitions::MAX_OUTPUT_BYTES as usize)
                    .is_err()
            );
        }
        assert_eq!(outcome.status,Status::Limit);
        assert_eq!(outcome.error.as_ref().unwrap().code,"response_limit");
        assert_eq!(value["result"],json!({"result_complete":false,"turn":{"provider_completed":true}}));
        assert_eq!(value["request_id"], "correlation");
        assert!(value.get("settlement").is_none());
        assert!(line.len() - 1 < expected.len() - 1);
    }
    #[test]
    fn actual_bound_does_not_truncate_or_claim_recoverability() {
        let mut outcome = completed("x".repeat(MAX_OUTPUT_BYTES as usize / 2));
        outcome.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let line = encode(&mut outcome).unwrap();
        assert!(line.len() - 1 <= MAX_OUTPUT_BYTES as usize);
        assert_eq!(outcome.status, Status::Limit);
        assert!(line.len() < 1024);
        assert!(!String::from_utf8(line).unwrap().contains("continuation"));
    }
    #[test]
    fn unknown_settlement_is_not_replaced_by_a_known_limit() {
        let mut outcome = Outcome::from_result(Err(Failure::uncertain("provider_stream_limit")));
        outcome.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let before = serde_json::to_vec(&product(&outcome)).unwrap();
        assert_eq!(&encode(&mut outcome).unwrap()[..before.len()], before);
        assert!(encode_with_limit(&mut outcome, 1).is_err());
        assert_eq!(outcome.status, Status::Failed);
    }
}
