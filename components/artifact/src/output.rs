//! Required JSON-line encoding; the bound applies to the entire encoded response.
use crate::{contracts, error::Error, protocol::{Outcome, Status}};
use serde_json::json;

fn product(outcome: &Outcome) -> serde_json::Result<Vec<u8>> {
    let Some(result) = &outcome.result else { return Ok(Vec::new()); };
    let mut result = result.clone();
    if outcome.status != Status::Completed { result["result_complete"] = json!(false); }
    let mut product = json!({"protocol":"mrc-component","version":1,"result":result});
    product["trace_id"] = json!(outcome.trace_id.ok_or_else(|| serde_json::Error::io(std::io::Error::other("product has no admitted trace")))?);
    if let Some(id) = &outcome.request_id { product["request_id"] = json!(id); }
    serde_json::to_vec(&product)
}
pub fn encode(response: &mut Outcome, operation: Option<&str>) -> serde_json::Result<Vec<u8>> {
    encode_bounded(response, operation, contracts::MAX_RESPONSE_BYTES)
}
fn encode_bounded(response: &mut Outcome, operation: Option<&str>, limit: usize) -> serde_json::Result<Vec<u8>> {
    let mut bytes = product(response)?;
    if bytes.len() > limit {
        let mut summary = json!({"result_complete":false, "omitted_payloads":["operation_result"],
            "operation_status":match response.status {
                Status::Completed => "completed", Status::Failed => "failed",
                Status::Cancelled => "cancelled", Status::Limit => "limit",
            }});
        if let Some(operation) = operation { summary["operation"] = json!(operation); }
        if let Some(error) = response.error.take() { summary["operation_error"] = json!(error); }
        if let Some(original) = response.result.take() {
            // These are bounded, owned facts, not a shortened version of the payload.
            // No directory paths, file bytes, previews, issues or symlink targets survive.
            for field in ["artifact_id", "root_creation_attempted", "root_created",
                "allocation_initialized", "allocation_removed", "index_published",
                "symlink_operations_completed", "symlink_metadata_published",
                "entries_observed", "metadata_name",
                "metadata_published", "metadata_durable", "temporary_removed",
                "bytes_read", "offset", "eof", "truncated"] {
                if let Some(value) = original.get(field) { summary[field] = value.clone(); }
            }
            if original.get("cleanup_error").is_some() {
                summary["cleanup_error"] = json!({"code":"cleanup_failed",
                    "message":contracts::error_message("cleanup_failed")});
            }
            if let Some(index) = original.get("index") {
                summary["index_complete"] = index["complete"].clone();
                for (field, source) in [("entries_observed", "entries"), ("issues_observed", "issues")] {
                    if let Some(values) = index.get(source).and_then(|v| v.as_array()) {
                        summary[field] = json!(values.len());
                    }
                }
            }
            if let Some(links) = original.get("symlinks").and_then(|s| s.get("links")).and_then(|v| v.as_array()) {
                summary["symlinks_observed"] = json!(links.len());
            }
            if let Some(error) = original.get("read_error") { summary["read_failed"] = json!(!error.is_null()); }
        }
        response.status = if response.settlement.is_some() { Status::Failed } else { Status::Limit };
        response.error = Some(Error::new("response_limit", contracts::error_message("response_limit")));
        response.result = Some(summary);
        bytes = product(response)?;
        if bytes.len() > limit {
            return Err(serde_json::Error::io(std::io::Error::other("overflow summary exceeds response bound")));
        }
    }
    if !bytes.is_empty() { bytes.push(b'\n'); }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Settlement;

    #[test]
    fn exact_bound_counts_encoded_bytes_not_characters_or_newline() {
        let mut response = Outcome::completed(json!({"text":"\"\n\u{0000}é"}));
        response.trace_id = Some(mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        response.request_id = Some("correlated".into());
        let bytes = product(&response).unwrap();
        assert_eq!(encode_bounded(&mut response, Some("retrieve"), bytes.len()).unwrap(),
            [bytes, vec![b'\n']].concat());
        assert_eq!(response.status, Status::Completed);
    }

    #[test]
    fn overflow_preserves_publication_identity_and_counts_not_entries_or_recoverability() {
        let mut response = Outcome::completed(json!({"artifact_id":"00000000-0000-4000-8000-000000000001",
            "index_published":true, "index":{"complete":true,
                "entries":[{"preview":"X".repeat(contracts::MAX_RESPONSE_BYTES)}], "issues":[]},
            "symlinks":{"links":[]}}));
        response.trace_id = Some(mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        response.request_id = Some("overflow".into());
        let bytes = encode(&mut response, Some("index")).unwrap();
        assert!(bytes.len() - 1 <= contracts::MAX_RESPONSE_BYTES);
        assert_eq!(response.status, Status::Limit);
        assert_eq!(response.request_id.as_deref(), Some("overflow"));
        assert_eq!(response.error.unwrap().code, "response_limit");
        let summary = response.result.unwrap();
        assert_eq!(summary["operation_status"], "completed");
        assert_eq!(summary["index_published"], true);
        assert_eq!(summary["entries_observed"], 1);
        assert_eq!(summary["result_complete"], false);
        assert!(summary.get("index").is_none());
        assert!(summary.get("recoverable").is_none());
    }

    #[test]
    fn uncertain_failure_survives_overflow_and_cleanup_error_is_safe() {
        let mut error = Error::new("io_error", "filesystem failure").with_effects(json!({
            "metadata_published":true,"metadata_durable":false,"temporary_removed":false,
            "cleanup_error":{"code":"cleanup_failed","message":"X".repeat(4096)},
            "unbounded_payload":"X".repeat(4096)}));
        error.uncertain = true;
        let mut response = Outcome::error(error);
        response.trace_id = Some(mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let bytes = encode_bounded(&mut response, Some("refresh"), 2048).unwrap();
        assert!(bytes.len() - 1 <= 2048);
        assert_eq!(response.status, Status::Failed);
        assert!(matches!(response.settlement, Some(Settlement::Uncertain)));
        let summary = response.result.unwrap();
        assert_eq!(summary["operation_error"]["code"], "io_error");
        assert_eq!(summary["metadata_published"], true);
        assert_eq!(summary["metadata_durable"], false);
        assert_eq!(summary["cleanup_error"]["message"], contracts::error_message("cleanup_failed"));
    }

    #[test]
    fn omitted_read_bytes_are_not_claimed_delivered() {
        let mut response = Outcome::completed(json!({"encoding":"base64","data":"X".repeat(4096),
            "bytes_read":3072,"offset":7,"eof":true,"truncated":false,"read_error":null}));
        response.trace_id = Some(mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        encode_bounded(&mut response, Some("retrieve"), 2048).unwrap();
        let summary = response.result.unwrap();
        assert_eq!(summary["bytes_read"], 3072);
        assert_eq!(summary["result_complete"], false);
        assert_eq!(summary["read_failed"], false);
        assert!(summary.get("data").is_none());
    }

    #[test]
    fn impossible_bound_fails_without_a_partial_frame() {
        let mut response = Outcome::completed(json!({"data":"oversized"}));
        response.trace_id = Some(mrc_discovery_protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        assert!(encode_bounded(&mut response, Some("retrieve"), 1).is_err());
    }
}
