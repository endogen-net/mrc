//! Encode a complete bounded response before any stdout delivery.
use crate::{
    contract::OUTPUT_LIMIT,
    core_contract::Failure,
    protocol::{Error, Response, ResponseResult, Undeliverable},
};
use std::io::{self, Write};
struct Buffer {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}
impl Write for Buffer {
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
fn bounded(response: &Response, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut buffer = Buffer {
        bytes: Vec::new(),
        limit,
        exceeded: false,
    };
    if let Some(result)=&response.result { ::protocol::validation::Validate::validate(result).map_err(|_|Failure::new("output_encode_failed"))?; }
    serde_json::to_writer(&mut buffer, response).map_err(|_| {
        Failure::new(if buffer.exceeded {
            "response_limit"
        } else {
            "output_encode_failed"
        })
    })?;
    buffer.bytes.push(b'\n');
    Ok(buffer.bytes)
}
pub fn encode(response: &mut Response) -> Result<Vec<u8>, Failure> {
    encode_with_limit(response, OUTPUT_LIMIT)
}
fn encode_with_limit(response: &mut Response, limit: usize) -> Result<Vec<u8>, Failure> {
    match bounded(response, limit) {
        Err(error) if error.code == "response_limit" => {
            let Some(ResponseResult::Complete(result)) = response.result.take() else {
                return Err(error);
            };
            response.result = Some(ResponseResult::Undeliverable(Undeliverable {
                result_complete: false,
                run_id: result.run_id,
                turns: result.turns,
                tool_calls_completed: result.tool_calls_completed,
                history_complete: false,
                recording:result.recording,
            }));
            response.status = if response.settlement.is_some() {
                "failed"
            } else {
                "limit"
            };
            response.error = Some(Error {
                code: "response_limit",
                message: "Run result exceeds response bound; omitted payloads are not recoverable through this response",
            });
            bounded(response, limit)
        }
        result => result,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Error, ResultData};
    fn response(status: &'static str, uncertain: bool) -> Response {
        Response {
            cancel_work_stopped:false,
            links:Default::default(),
            trace_id: "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
            protocol: "mrc-component",
            version: 1,
            status,
            request_id: Some("correlation".into()),
            error: (status != "completed").then_some(Error {
                code: "endpoint_failed",
                message: "Run failed",
            }),
            settlement: uncertain.then_some("uncertain"),
            result: Some(ResponseResult::Complete(ResultData {
                output_format:None,
                refusal:None,
                carry_forward:None,
                result_complete: status == "completed",
                run_id: "0".repeat(32),
                texts: vec!["\"\\\n".repeat(500)],
                turns: 2,
                tool_calls_completed: 3,
                evidence: None,
                recording:None,
                error_details: None,
            })),
        }
    }
    #[test]
    fn exact_bound_accounts_for_serialization_and_excludes_lf() {
        let mut r = response("completed", false);
        let expected = serde_json::to_vec(&r).unwrap();
        let bytes = encode_with_limit(&mut r, expected.len()).unwrap();
        assert_eq!(&bytes[..bytes.len() - 1], expected);
        assert_eq!(bytes.last(), Some(&b'\n'));
        let bytes = encode_with_limit(&mut r, expected.len() - 1).unwrap();
        assert!(bytes.len() - 1 < expected.len());
        assert_eq!(r.status, "limit");
    }
    #[test]
    fn oversized_results_preserve_counters_uncertainty_and_correlation_not_payloads() {
        for (status, uncertain) in [
            ("completed", false),
            ("failed", false),
            ("cancelled", false),
            ("limit", false),
            ("failed", true),
        ] {
            let mut r = response(status, uncertain);
            let bytes = encode_with_limit(&mut r, 1024).unwrap();
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(r.status, if uncertain { "failed" } else { "limit" });
            assert_eq!(r.error.as_ref().unwrap().code, "response_limit");
            assert!(v.get("status").is_none());
            assert_eq!(v["result"]["result_complete"], false);
            assert_eq!(v["request_id"], "correlation");
            assert_eq!(v["result"]["history_complete"], false);
            assert_eq!(v["result"]["turns"], 2);
            assert_eq!(v["result"]["tool_calls_completed"], 3);
            for key in ["history", "texts", "artifacts"] {
                assert!(v["result"].get(key).is_none());
            }
            assert_eq!(r.settlement.is_some(), uncertain);
            assert!(v.get("settlement").is_none());
        }
    }
    #[test]
    fn tiny_bound_fails_without_partial_output() {
        assert_eq!(
            encode_with_limit(&mut response("completed", false), 10)
                .unwrap_err()
                .code,
            "response_limit"
        );
    }
}
