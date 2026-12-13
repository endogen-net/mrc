//! Versioned JSON edge. Core storage/index modules do not know stdin or stdout.
use crate::{
    error::{Error, Result},
    index::{self, PreviewOptions},
    path::RelativePath,
    storage::{ArtifactId, Store},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Debug)]
pub struct Request {
    pub store_root: PathBuf,
    pub operation: Operation,
}
// Conversion of normalized Input values; the definitions own wire validation.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Allocate {},
    Append {artifact_id:ArtifactId,relative_path:RelativePath,offset:u64,data:String,eof:bool},
    Index {
        artifact_id: ArtifactId,
        preview: Option<PreviewOptions>,
    },
    Refresh {
        artifact_id: ArtifactId,
        preview: Option<PreviewOptions>,
    },
    Retrieve {
        artifact_id: ArtifactId,
        relative_path: RelativePath,
        offset: u64,
        max_bytes: usize,
    },
}
/// The one wire decoder used by Entry and Input; rejects duplicate object keys.
pub fn decode(line: &[u8]) -> Result<Value> { Ok(mrc_discovery_protocol::codec::decode_value(line, crate::contracts::MAX_REQUEST_BYTES).map_err(|_| Error::new("invalid_json", "invalid or ambiguous JSON"))?) }

/// Input-owned invocation; transport and observation selection are not storage concerns.
pub struct Invocation {
    pub trace_id: mrc_discovery_protocol::correlation::TraceId,
    pub operation: InvocationOperation,
    pub request_id: Option<String>,
    pub output_targets:Vec<mrc_discovery_protocol::output::Target>,
    pub result_delivery:mrc_discovery_protocol::output::ResultDelivery,
}
pub enum InvocationOperation {
    Storage(Request),
    RetrievalTool(Request),
    RetrievalMany(Vec<Request>),
    DescribeTools,
}
impl Invocation {
    pub fn parse(line: &[u8]) -> Result<Self> {
        Self::from_wire(decode(line)?)
    }
    pub fn from_wire(value: Value) -> Result<Self> {
        let value = mrc_wire_artifact::artifact::parse(value)?.into_inner();
        #[derive(Deserialize)]
        struct Envelope {
            trace_id: mrc_discovery_protocol::correlation::TraceId,
            operation: String,
            input: Value,
            config: Value,
            request_id: Option<String>,
            output_targets:Vec<mrc_discovery_protocol::output::Target>,
            result_delivery:mrc_discovery_protocol::output::ResultDelivery,
        }
        let envelope: Envelope = serde_json::from_value(value)?;
        let operation = match envelope.operation.as_str() {
            "describe_tools" => InvocationOperation::DescribeTools,
            "artifact_retrieve" => InvocationOperation::RetrievalTool(
                Request::from_retrieval_arguments(envelope.input)?),
            "artifact_retrieve_many" => InvocationOperation::RetrievalMany(
                envelope.input["items"].as_array().expect("normalized items").iter().cloned()
                    .map(Request::from_retrieval_arguments).collect::<Result<Vec<_>>>()?),
            _ => {
                // Input has established disjoint work/config fields. Convert to the
                // private storage shape without reparsing or validating it again.
                let mut fields = envelope.input.as_object().expect("normalized input").clone();
                fields.extend(envelope.config.as_object().expect("normalized config").clone());
                let root = fields.remove("store_root").expect("normalized store root");
                InvocationOperation::Storage(Request {
                    store_root: serde_json::from_value(root)?,
                    operation: serde_json::from_value(json!({ (envelope.operation): fields }))?,
                })
            }
        };
        Ok(Self { trace_id: envelope.trace_id, operation, request_id: envelope.request_id,
            output_targets:envelope.output_targets,result_delivery:envelope.result_delivery })
    }
}
impl Request {
    /// Conversion after the authoritative retrieval rule has normalized all fields.
    pub fn from_retrieval_arguments(value: Value) -> Result<Self> {
        #[derive(Deserialize)]
        struct Arguments {
            store_root: PathBuf,
            artifact_id: ArtifactId,
            relative_path: RelativePath,
            offset: u64,
            max_bytes: usize,
        }
        let args: Arguments = serde_json::from_value(value)?;
        Ok(Self {
            store_root: args.store_root,
            operation: Operation::Retrieve {
                artifact_id: args.artifact_id,
                relative_path: args.relative_path,
                offset: args.offset,
                max_bytes: args.max_bytes,
            },
        })
    }
}
// Internal operation outcome, not a stdout envelope or shared tool contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status { Completed, Failed, Cancelled, Limit }
pub use mrc_discovery_protocol::message::Settlement;
#[derive(Debug)]
pub struct Outcome {
    pub trace_id: Option<mrc_discovery_protocol::correlation::TraceId>,
    pub status: Status,
    pub request_id: Option<String>,
    pub result: Option<Value>,
    pub error: Option<Error>,
    pub settlement: Option<Settlement>,
}
impl Outcome {
    pub fn completed(result: Value) -> Self {
        Self { status: Status::Completed,
            request_id: None, trace_id: None, result: Some(result), error: None, settlement: None }
    }
    pub fn error(mut error: Error) -> Self {
        let status = if error.uncertain { Status::Failed } else {
            match error.code {
                "cancelled" => Status::Cancelled,
                "depth_limit" | "metadata_limit" | "response_limit" => Status::Limit,
                _ => Status::Failed,
            }
        };
        let settlement = error.uncertain.then_some(Settlement::Uncertain);
        let result = error.effects.take();
        // External errors stay in owned issues/effects where relevant. The machine
        // error itself is bounded and does not reflect arbitrary content or paths.

        Self { status, trace_id: None, request_id: None,
            result, error: Some(error), settlement }
    }
}
pub fn execute(request: Request, cancel: &std::sync::atomic::AtomicBool) -> Result<Outcome> {
    crate::error::check_cancel(cancel)?;
    let operation_name=match &request.operation {Operation::Append {..}=>"append",Operation::Allocate {}=>"allocate",Operation::Index {..}=>"index",Operation::Refresh {..}=>"refresh",Operation::Retrieve {..}=>"retrieve"};
    let create = matches!(request.operation, Operation::Allocate {});
    let root_existed = request.store_root.exists();
    let store = Store::open(&request.store_root, create).map_err(|e| {
        if create { e.with_effects(json!({"root_creation_attempted":true})) } else { e }
    })?;
    let root_created = create && !root_existed;
    let result = match request.operation {
        Operation::Append {artifact_id,relative_path,offset,data,eof} => {
            use base64::Engine;
            let bytes=base64::engine::general_purpose::STANDARD.decode(data).expect("normalized chunk");
            store.artifact(&artifact_id)?.append(&relative_path,offset,&bytes,eof,cancel)?;
            let mut receipt=json!({"artifact_id":artifact_id,"relative_path":relative_path,"offset":offset,
                "bytes_written":bytes.len(),"next_offset":offset+bytes.len() as u64,"eof":eof});
            if eof {
                receipt["retrieve_response"]=json!({"artifact_id":artifact_id,"store_root":request.store_root,
                    "relative_path":relative_path,"offset":0,"max_bytes":4096});
            }
            receipt
        },
        Operation::Allocate {} => store.allocate(cancel).map(|allocation| {
            let mut result = serde_json::to_value(allocation).expect("allocation serialization");
            result["root_created"] = json!(root_created);
            result
        }).map_err(|mut e| {
            let effects = e.effects.get_or_insert_with(|| json!({}));
            effects["root_created"] = json!(root_created); e
        })?,
        Operation::Index { artifact_id, preview } | Operation::Refresh { artifact_id, preview } => {
            let artifact = store.artifact(&artifact_id)?;
            let result = index::generate(&artifact, preview, cancel).map_err(|mut e| {
                let effects = e.effects.get_or_insert_with(|| json!({}));
                effects["artifact_id"] = json!(artifact_id); e
            })?;
            let incomplete = !result.index.complete;
            let depth_limited = result.index.issues.iter().any(|i| i.code == "depth_limit");
            let cancelled = result.index.issues.iter().any(|i| i.code == "cancelled");
            let mut value = serde_json::to_value(result).expect("index serialization");
            value["index_published"] = json!(true);
            value["artifact_id"] = json!(artifact_id);
            if incomplete {
                let code = if cancelled { "cancelled" } else if depth_limited { "depth_limit" } else { "index_incomplete" };
                return Ok(Outcome::error(Error::new(code, "index incomplete").with_effects(value)));
            }
            value
        }
        Operation::Retrieve { artifact_id, relative_path, offset, max_bytes } => {
            let read = store.artifact(&artifact_id)?.read(&relative_path, offset, max_bytes, cancel)?;
            let value = json!({"artifact_id":artifact_id, "encoding":"base64", "data":read.base64(), "bytes_read":read.bytes.len(),
                "offset":read.offset, "eof":read.eof, "truncated":read.truncated, "read_error":read.error});
            if read.error.is_some() {
                let code = if read.cancelled { "cancelled" } else { "read_failed" };
                return Ok(Outcome::error(Error::new(code, "read incomplete").with_effects(value)));
            }
            value
        }
    };
    // A late signal does not change an operation whose required work settled.
    if mrc_wire_artifact::artifact::validate_result(operation_name,result.clone()).is_err() {
        return Ok(Outcome::error(Error::new("output_encode_failed","Artifact product violates its wire contract").with_effects(result)));
    }
    Ok(Outcome::completed(result))
}
#[path="retrieval_many.rs"] mod retrieval_many;
pub use retrieval_many::execute_many;
pub fn handle(line: &[u8]) -> Outcome {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    match Invocation::parse(line).and_then(|invocation| {
        let mut response = match invocation.operation {
            InvocationOperation::Storage(request) | InvocationOperation::RetrievalTool(request) =>
                execute(request, &cancel).unwrap_or_else(Outcome::error),
            InvocationOperation::RetrievalMany(requests) => execute_many(requests, &cancel),
            InvocationOperation::DescribeTools => return Err(Error::invalid("tool discovery belongs to Entry")),
        };
        response.trace_id = Some(invocation.trace_id); response.request_id = invocation.request_id; Ok(response)
    }) { Ok(response) => response, Err(error) => Outcome::error(error) }
}

#[cfg(test)]
mod outcome_tests {
    use super::*;
    #[test]
    fn outcomes_distinguish_limits_cancelled_and_uncertain_settlement() {
        for (code, status) in [("invalid_request", Status::Failed), ("read_failed", Status::Failed),
            ("cancelled", Status::Cancelled), ("depth_limit", Status::Limit), ("metadata_limit", Status::Limit)] {
            let response = Outcome::error(Error::new(code, "unsafe arbitrary error"));
            assert_eq!(response.status, status);
            assert!(response.settlement.is_none());
            assert_eq!(response.error.unwrap().message,"unsafe arbitrary error"); // Native owner text is retained, not replaced with a generic code label.
        }
        let mut error = Error::new("cancelled", "cancelled").with_effects(json!({"metadata_published":true}));
        error.uncertain = true;
        let response = Outcome::error(error);
        assert_eq!(response.status, Status::Failed);
        assert!(response.settlement.is_some());
        assert_eq!(response.result.unwrap()["metadata_published"], true);
    }
}
