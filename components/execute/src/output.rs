//! Required response encoding of component-owned operation results.
use crate::contract::Failure;
use serde::Serialize;
use serde_json::{Value, json};
use std::io::{self, Write};

/// Certify Execute's owned execution boundary, not rollback or external effects.
pub fn cancel_work_stopped(product: &protocol::interfaces::execute::ResultProduct) -> bool {
    use protocol::interfaces::execute::ResultProduct;
    let ResultProduct::Evidence(result) = product else { return false; };
    let failure = result.failure.as_ref()
        .or_else(|| result.batch.as_ref()?.failure.as_ref())
        .or_else(|| result.discovery.as_ref()?.failure.as_ref());
    // Execute stops dispatch at the first failure. A clean cancellation is
    // generated before dispatch. A cancellation during a child invocation
    // requires the correlated receipt collected at that process boundary.
    failure.is_some_and(|f| f.code == "cancelled" && (!f.effects_uncertain ||
        f.details.as_ref().and_then(|d| d.get(protocol::report::CANCEL_WORK_STOPPED))
            .and_then(Value::as_bool) == Some(true)))
}

pub const MAX_RESPONSE_BYTES: usize = 16_777_216;

#[derive(Debug, Serialize)]
pub struct Error {
    pub code: String,
    pub message: &'static str,
}
#[derive(Debug, Serialize)]
pub struct Response {
    pub trace_id: protocol::correlation::TraceId,
    pub protocol: &'static str,
    pub version: u8,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settlement: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
    pub result: Value,
}
/// Execute-owned public classifications; never render opaque tool payloads.
pub fn failure_message(code: &str) -> &'static str {
    match code {
        "runtime_route_missing" => "No runtime Gate route is configured for the requested tool",
        "unknown_tool" => "Requested tool is not in the discovered tool set",
        "tool_discovery_failed" => "Could not discover the configured tool",
        "duplicate_tool_name" => "Tool discovery returned a duplicate tool name",
        "tool_response_invalid" => "Tool returned an invalid response",
        "tool_diagnostics_unstructured" => "Tool diagnostics did not satisfy the reporting contract",
        "tool_request_invalid" => "Tool request does not satisfy its contract",
        "tool_request_limit" => "Tool request exceeded the declared byte limit",
        "subprocess_spawn_failed" => "Could not start the tool process",
        "subprocess_wait_failed" | "subprocess_settlement_uncertain" => "Tool process settlement could not be established",
        "subprocess_drain_uncertain" => "Tool output could not be fully drained",
        "evidence_capture_failed" => "Required tool evidence capture failed",
        "output_delivery_failed" => "Could not deliver the Execute output",
        "output_encode_failed" | "response_limit" => "Could not encode Execute output within its declared contract",
        "cancelled" => "Execute operation cancelled",
        "input_invalid" | "input_incomplete" | "input_limit" | "invalid_cli" => "Request does not satisfy the Execute contract",
        _ => "Tool execution could not complete; see the linked report and structured result",
    }
}
impl Response {
    pub fn from_operation(operation: Result<Value, Failure>, request_id: Option<String>, trace_id: protocol::correlation::TraceId) -> Self {
        let result = match operation {
            Ok(result) => result,
            Err(failure) => json!({"failure":failure}),
        };
        // These slots contain only Execute-owned evidence, not opaque tool responses.
        let mut failures = vec![];
        fn collect(value: &Value, failures: &mut Vec<Failure>) {
            if let Some(value) = value.get("failure").filter(|v| !v.is_null()) {
                failures.push(serde_json::from_value(value.clone()).expect("owned failure"));
            }
        }
        collect(&result, &mut failures);
        for slot in ["discovery", "batch"] {
            collect(&result[slot], &mut failures);
        }

        if let Some(exchanges) = result["discovery"]["exchanges"].as_array() {
            for exchange in exchanges { collect(exchange, &mut failures); }
        }
        if let Some(results) = result["batch"]["results"].as_array() {
            for call in results {
                collect(call, &mut failures);
                collect(&call["exchange"], &mut failures);
            }
        }
        let failure = failures.iter().find(|f| f.effects_uncertain).or(failures.first());
        Self {
            trace_id,
            protocol: "mrc-component",
            version: 1,
            status: failure.map_or("completed", Failure::status),
            request_id,
            settlement: failure.filter(|f| f.effects_uncertain).map(|_| "uncertain"),
            error: failure.map(|f| Error {
                code: f.code.clone(),
                // Never put dependency payloads, paths or arguments in error messages.
                message: failure_message(&f.code),
            }),
            result,
        }
    }
}

fn product(response: &Response) -> Value {
    let mut result=response.result.clone();
    result["status"]=json!(response.status);
    result["result_complete"]=json!(response.status=="completed");
    let mut product=json!({"protocol":"mrc-component","version":1,"trace_id":response.trace_id,"result":result});
    if let Some(id)=&response.request_id { product["request_id"]=json!(id); }
    product
}

// Serialize before delivery, limiting encoded bytes rather than logical payload size.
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
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}
fn bounded(response: &Response, limit: usize) -> Result<Vec<u8>, Failure> {
    let mut buffer = Buffer { bytes: vec![], limit, exceeded: false };
    serde_json::to_writer(&mut buffer, &product(response)).map_err(|_| Failure::new(
        if buffer.exceeded { "response_limit" } else { "output_encode_failed" }
    ))?;
    buffer.bytes.push(b'\n');
    Ok(buffer.bytes)
}
pub fn encode(response: &mut Response, storage_selected: bool) -> Result<Vec<u8>, Failure> {
    encode_with_limit(response, storage_selected, MAX_RESPONSE_BYTES)
}
fn encode_with_limit(
    response: &mut Response, storage_selected: bool, limit: usize,
) -> Result<Vec<u8>, Failure> {
    match bounded(response, limit) {
        Err(failure) if failure.code == "response_limit" => {
            let results = response.result["batch"]["results"].as_array();
            let attempted = results.map_or(0, Vec::len);
            let completed = results.map_or(0, |results| {
                results.iter().filter(|r| r["status"] == "completed").count()
            });
            let original_status = response.status;
            let uncertain = response.settlement.is_some();
            response.result = json!({
                "payloads_complete": false,
                "operation_status": original_status,
                "calls_attempted": attempted,
                "calls_completed": completed,
                "storage_selected": storage_selected,
                "failure": Failure::new("response_limit"),
            });
            response.result["failure"]["effects_uncertain"] = json!(uncertain);
            response.status = if uncertain { "failed" } else { "limit" };
            response.error = Some(Error {
                code: "response_limit".into(),
                message: "Execute result exceeds response bound; omitted payloads are not recoverable through this response.",
            });
            bounded(response, limit)
        }
        result => result,
    }
}

/// Every operation uses the shared evidence/omission product union.
pub fn schema(_operation: &str) -> Value {
    protocol::interfaces::execute::product_schema()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response(op: Result<Value, Failure>, id: Option<String>) -> Response { Response::from_operation(op,id,"00000000-0000-0000-0000-000000000001".parse().unwrap()) }
    fn large_response(status: &'static str, uncertain: bool) -> Response {
        Response {
            trace_id:"00000000-0000-0000-0000-000000000001".parse().unwrap(),
            protocol: "mrc-component", version: 1, status,
            request_id: Some("correlation".into()),
            settlement: uncertain.then_some("uncertain"),
            error: (status != "completed").then_some(Error {
                code: "operation_failed".into(), message: "Operation failed.",
            }),
            result: json!({"batch":{"results":[
                {"status":"completed","response":"\"\\\n".repeat(1024)},
                {"status":"failed"}
            ]}}),
        }
    }
    #[test]
    fn exact_bound_measures_serialized_bytes_excluding_lf() {
        let mut response = large_response("completed", false);
        let expected = serde_json::to_vec(&product(&response)).unwrap();
        let bytes = encode_with_limit(&mut response, false, expected.len()).unwrap();
        assert_eq!(&bytes[..bytes.len() - 1], expected);
        assert_eq!(bytes.last(), Some(&b'\n'));
        let bytes = encode_with_limit(&mut response, false, expected.len() - 1).unwrap();
        assert!(bytes.len() - 1 < expected.len());
        assert_eq!(response.status, "limit");
    }
    #[test]
    fn overflow_preserves_counts_storage_original_outcome_and_uncertainty() {
        for (status, uncertain) in [("completed", false), ("failed", false),
            ("cancelled", false), ("limit", false), ("failed", true)] {
            for selected in [false, true] {
                let mut response = large_response(status, uncertain);
                let bytes = encode_with_limit(&mut response, selected, 1024).unwrap();
                assert!(bytes.len() <= 1025);
                assert_eq!(response.status, if uncertain { "failed" } else { "limit" });
                assert_eq!(response.error.unwrap().code, "response_limit");
                assert_eq!(response.request_id.as_deref(), Some("correlation"));
                assert_eq!(response.settlement.is_some(), uncertain);
                assert_eq!(response.result["failure"]["effects_uncertain"], uncertain);
                assert_eq!(response.result["operation_status"], status);
                assert_eq!(response.result["payloads_complete"], false);
                assert_eq!(response.result["calls_attempted"], 2);
                assert_eq!(response.result["calls_completed"], 1);
                assert_eq!(response.result["storage_selected"], selected);
                assert!(response.result.get("batch").is_none());
                assert!(response.result.get("location").is_none());
            }
        }
    }
    #[test]
    fn impossible_bound_fails_without_delivering_partial_json() {
        assert_eq!(encode_with_limit(&mut large_response("completed", false), false, 10)
            .unwrap_err().code, "response_limit");
    }
    #[test]
    fn opaque_supplement_does_not_override_cancelled_batch_or_completed_results() {
        let value = json!({"batch":{"failure":Failure::new("cancelled"),
            "results":[{"status":"completed"}],
            "supplement":{"failure":Failure::uncertain("tool_failed")}}});
        let response = response(Ok(value), Some("id".into()));
        assert_eq!(response.status, "cancelled");
        assert_eq!(response.settlement, None);
        assert_eq!(response.result["batch"]["results"][0]["status"], "completed");
        assert_eq!(response.request_id.as_deref(), Some("id"));
    }
    #[test]
    fn confirmed_cancellation_limit_and_completion_are_distinct() {
        for (code, status) in [("cancelled", "cancelled"), ("tool_limit", "limit"),
            ("input_invalid", "failed")] {
            let response = response(Err(Failure::new(code)), None);
            assert_eq!(response.status, status);
            assert!(response.settlement.is_none());
        }
        let response = response(Ok(json!({"batch":{"results":[]}})), None);
        assert_eq!(response.status, "completed");
        assert!(response.error.is_none());
    }
}
