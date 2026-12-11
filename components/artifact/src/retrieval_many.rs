//! Bounded ordered reads using the same no-follow storage reader as single retrieval.
use super::{Operation, Outcome, Request};
use crate::{error::{Error, check_cancel}, storage::Store};
use mrc_wire_artifact::artifact::{RangeEncoding, RangeReadError, RangeResult, RetrievalManyResult};
use std::sync::atomic::AtomicBool;

fn read_error(error: Error) -> RangeReadError {
    RangeReadError {
        code: serde_json::from_value(serde_json::json!(error.code)).expect("owned Artifact error code"),
        message: error.message, facts: error.facts,
    }
}
fn interrupted(mut result: RetrievalManyResult) -> Outcome {
    result.complete = false;
    Outcome::error(Error::new("cancelled", "batch retrieval cancelled")
        .with_effects(serde_json::to_value(result).expect("owned batch result")))
}
pub fn execute_many(requests: Vec<Request>, cancel: &AtomicBool) -> Outcome {
    let mut result = RetrievalManyResult {complete:true, requested_items:requests.len(), items:Vec::new()};
    for (position, request) in requests.into_iter().enumerate() {
        if check_cancel(cancel).is_err() { return interrupted(result); }
        let Operation::Retrieve {artifact_id, relative_path, offset, max_bytes} = request.operation
            else { unreachable!("Input admits only retrieval ranges") };
        let read = Store::open(&request.store_root, false)
            .and_then(|store| store.artifact(&artifact_id)?.read(&relative_path, offset, max_bytes, cancel));
        let mut item = RangeResult {position, artifact_id:serde_json::to_value(&artifact_id).expect("owned Artifact ID").as_str().unwrap().to_owned(), offset,
            bytes_read:0, eof:None, truncated:false, encoding:None, data:None, read_error:None};
        let cancelled = match read {
            Ok(read) => {
                item.bytes_read = read.bytes.len(); item.eof = read.eof; item.truncated = read.truncated;
                let (encoding, data) = match std::str::from_utf8(&read.bytes) {
                    Ok(text) => (RangeEncoding::Utf8, text.to_owned()),
                    Err(_) => (RangeEncoding::Base64, read.base64()),
                };
                item.encoding = Some(encoding); item.data = Some(data);
                if let Some(message) = read.error {
                    item.read_error = Some(read_error(Error::new(if read.cancelled {"cancelled"} else {"read_failed"}, message)));
                }
                read.cancelled
            },
            Err(error) => {
                let cancelled = error.code == "cancelled";
                item.read_error = Some(read_error(error)); cancelled
            },
        };
        result.complete &= item.read_error.is_none(); result.items.push(item);
        if cancelled { return interrupted(result); }
    }
    let value = serde_json::to_value(result).expect("owned batch result");
    if mrc_wire_artifact::artifact::validate_result("artifact_retrieve_many",value.clone()).is_err() {
        return Outcome::error(Error::new("output_encode_failed","Artifact batch violates its wire contract").with_effects(value));
    }
    Outcome::completed(value)
}
