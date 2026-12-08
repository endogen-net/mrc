//! Required response encoding and its byte bound; never truncates shell evidence.
use crate::outcome::{Error, Response, Status};
use serde_json::json;

pub fn encode(response: &mut Response) -> serde_json::Result<Vec<u8>> {
    encode_bounded(response, crate::contract::OUTPUT_LIMIT)
}
fn encode_bounded(response: &mut Response, limit: usize) -> serde_json::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&product(response)?)?;
    if bytes.len() > limit {
        let original_status = response.status.clone();
        let original_error = response.error.take();
        let original = response.result.take();
        let mut result = json!({
            "result_complete": false,
            "omitted_payloads": ["operation_result"],
            "operation_status": original_status,
        });
        if let Some(error) = original_error { result["operation_error"] = json!(error); }
        if let Some(original) = original {
            for name in ["exit_code", "signal", "command_success", "process_settled"] {
                if let Some(value) = original.get(name) { result[name] = value.clone(); }
            }
            if let Some(files) = original.get("capture_setup").and_then(|v| v.get("created_files")).and_then(|v| v.as_array()) {
                result["capture_files_created"] = json!(files.len());
            }
            // Metadata summaries do not imply retrieval or complete raw recording.
            for stream in ["stdout", "stderr"] {
                if let Some(evidence) = original.get(stream) {
                    let mut summary = json!({});
                    for name in ["bytes_observed", "eof"] {
                        if let Some(value) = evidence.get(name) { summary[name] = value.clone(); }
                    }
                    summary["recording_selected"] = json!(evidence.get("retained").is_some_and(|v| !v.is_null()));
                    summary["recording_complete"] = json!(evidence.get("retained").and_then(|v| v.get("complete")).and_then(|v| v.as_bool()).unwrap_or(false));
                    result[stream] = summary;
                }
            }
        }
        response.status = if response.settlement.is_some() { Status::Failed } else { Status::Limit };
        response.error = Some(Error { code: "response_limit".into(), message: "Serialized response exceeds the declared byte bound; operation payload omitted".into() });
        response.result = Some(result);
        bytes = serde_json::to_vec(&product(response)?)?;
        if bytes.len() > limit {
            return Err(serde_json::Error::io(std::io::Error::other("bounded overflow response exceeds limit")));
        }
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn product(response: &Response) -> serde_json::Result<serde_json::Value> {
    let mut result=response.result.clone().unwrap_or_else(|| json!({"result_complete":false}));
    if response.status != Status::Completed {
        result["result_complete"] = json!(false);
        result["operation_status"] = json!(response.status);
    }
    // Operation diagnostics belong to the tool result consumed by the model,
    // not solely to the executable's operator stderr channel.
    if let Some(error) = &response.error { result["error"] = json!(error); }
    if let Some(settlement) = &response.settlement { result["settlement"] = json!(settlement); }
    let mut product=json!({"protocol":"mrc-component","version":1,"result":result});
    product["trace_id"] = json!(response.trace_id.ok_or_else(|| serde_json::Error::io(std::io::Error::other("product has no admitted trace")))?);
    if let Some(id)=&response.request_id { product["request_id"]=json!(id); }
    Ok(product)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcome::Settlement;
    #[test]
    fn bound_counts_serialized_bytes_excluding_newline() {
        let mut response = Response::completed(Some("exact".into()), json!({"text":"\"\n\u{0000}é"}));
        response.trace_id = Some(mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let exact = serde_json::to_vec(&product(&response).unwrap()).unwrap();
        assert_eq!(encode_bounded(&mut response, exact.len()).unwrap(), [exact, vec![b'\n']].concat());
    }
    #[test]
    fn overflow_preserves_effects_without_claiming_retrieval() {
        let mut response = Response::completed(Some("overflow".into()), json!({
            "exit_code":7,"signal":null,"command_success":false,"process_settled":true,
            "stdout":{"excerpt":{"data":"X".repeat(crate::contract::OUTPUT_LIMIT)},"bytes_observed":99,"eof":true,"retained":null}
        }));
        response.trace_id = Some(mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let bytes = encode(&mut response).unwrap();
        assert!(bytes.len() - 1 <= crate::contract::OUTPUT_LIMIT);
        assert_eq!(response.status, Status::Limit);
        assert_eq!(response.error.as_ref().unwrap().code, "response_limit");
        let result = response.result.unwrap();
        assert_eq!(result["exit_code"], 7);
        assert_eq!(result["process_settled"], true);
        assert_eq!(result["result_complete"], false);
        assert_eq!(result["stdout"]["recording_selected"], false);
        assert!(result["stdout"].get("excerpt").is_none());
    }
    #[test]
    fn overflow_preserves_uncertainty_and_original_failure() {
        let mut response = Response { trace_id: Some(mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap()), protocol:"mrc-component".into(),version:1,request_id:None,
            status:Status::Failed,settlement:Some(Settlement::Uncertain),warnings:vec![],
            error:Some(Error {code:"process_cleanup_uncertain".into(),message:"Cleanup unknown".into()}),
            result:Some(json!({"stderr":"X".repeat(crate::contract::OUTPUT_LIMIT),"process_settled":false})) };
        encode(&mut response).unwrap();
        assert_eq!(response.status, Status::Failed);
        assert!(matches!(response.settlement, Some(Settlement::Uncertain)));
        assert_eq!(response.result.unwrap()["operation_error"]["code"], "process_cleanup_uncertain");
    }
}
