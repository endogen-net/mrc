//! Run coordinates local Artifact retention of execution products. No store filesystem access.
use crate::{core_contract::Failure, protocol::Endpoint, transport};
use mrc_wire_artifact::artifact as a;
use mrc_wire_execute::execute as x;
use protocol::validation::Validate;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tokio_util::sync::CancellationToken;
/// Mechanical index hints: supplied metadata/previews, at most 32 entries / 8 KiB.
/// Include exchange files as well as supporting files; never open or regenerate previews.
pub(crate) fn hints(index: &Value) -> Value {
    let mut entries = vec![];
    let mut bytes = 0;
    let source = index["result"]["index"]["entries"].as_array();
    if let Some(source) = source {
        // Tool evidence/supporting outputs should not be crowded out by
        // discovery exchanges when the explicitly bounded hint budget fills.
        let mut ordered: Vec<_> = source.iter().collect();
        ordered.sort_by_key(|e| {
            e["path"]
                .as_str()
                .is_some_and(|p| p.starts_with("discovery/"))
        });
        for e in ordered {
            let size = serde_json::to_vec(e).expect("JSON entry").len();
            if entries.len() >= 32 {
                break;
            }
            if bytes + size > 8192 {
                continue;
            }
            entries.push(e.clone());
            bytes += size;
        }
    }
    json!({"status":index["status"],"entries":entries,"bounded":true,"full_index_required_for_evidence":true})
}

#[cfg(test)]
mod hint_tests {
    use super::*;
    fn binary(root:&std::path::Path,relative:&str)->PathBuf{
        std::env::var_os("CARGO_TARGET_DIR").map(|path|PathBuf::from(path).join("debug").join(std::path::Path::new(relative).file_name().unwrap())).unwrap_or_else(||root.join(relative))
    }

    #[test]
    fn hints_preserve_exchange_references_and_supplied_previews() {
        let entries = json!([
            {"path":"tool-calls/001/request.json","kind":"file","preview":{"kind":"text_prefix","text":"actual request","truncated":true}},
            {"path":"tool-calls/001/protocol.stdout","kind":"file","preview":{"kind":"excluded"}},
            {"path":"discovery/001/request.json","kind":"file"},
            {"path":{"base64":"/w=="},"kind":"file"},
            {"path":"files/output.txt","kind":"file","preview":{"kind":"text_prefix","text":"supplied","truncated":false}}
        ]);
        let hints = hints(&json!({"status":"ok","result":{"index":{"entries":entries}}}));
        assert_eq!(
            hints["entries"],
            json!([entries[0], entries[1], entries[3], entries[4], entries[2]])
        );
        assert_eq!(hints["bounded"], true);
        assert_eq!(hints["full_index_required_for_evidence"], true);
    }

    #[test]
    fn hints_bound_entries_and_bytes_without_hiding_later_small_references() {
        let entries: Vec<_> = (0..40)
            .map(|n| json!({"path":format!("tool-calls/{n}/request.json")}))
            .collect();
        let count = hints(&json!({"result":{"index":{"entries":entries}}}));
        assert_eq!(count["entries"].as_array().unwrap().len(), 32);
        let large = json!({"path":"large","preview":{"text":"x".repeat(8192)}});
        let entry = json!({"path":"tool-calls/001/protocol.stdout","extra":"x".repeat(4000)});
        let bounded = hints(
            &json!({"result":{"index":{"entries":[large,entry,entry,entry,{"path":"files/small"}]}}}),
        );
        let selected = bounded["entries"].as_array().unwrap();
        assert!(
            selected
                .iter()
                .map(|e| serde_json::to_vec(e).unwrap().len())
                .sum::<usize>()
                <= 8192
        );
        assert_eq!(selected.last().unwrap()["path"], "files/small");
        assert!(selected.len() < 5);
    }
}

fn durable_exchange(evidence: &Value, directory: &std::path::Path) -> Value {
    let mut result = evidence.clone();
    for key in ["directory", "request", "stdout", "stderr", "metadata"] {
        if let Some(path) = evidence[key].as_str() {
            result[key] = json!(directory.join(path));
        }
    }
    result
}
async fn request(
    options: &a::ArtifactOptions,
    op: &str,
    input: Value,
    trace_id: protocol::TraceId,
    targets: &[protocol::output::Target],
    cancel: &CancellationToken,
) -> Result<Value, Failure> {
    let endpoint = Endpoint {
        client: None,
        ssh:options.ssh.clone(), command: options.binary.clone(),
        args: vec!["invoke".into()],
        discovery: None,
    };
    let id = mrc_reporting::fresh_id();
    let mut config = json!({"store_root":options.store_root});
    if op == "index" {
        config["preview"] = json!(options.preview);
    }
    let request = json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,"request_id":id,"operation":op,"input":input,"config":config,"output_targets":targets});
    a::parse(request.clone()).map_err(|_| Failure::new("artifact_options_invalid"))?;
    let mut bytes = protocol::codec::encode(&request, 65536)
        .map_err(|_| Failure::new("request_encode_failed"))?;
    bytes.push(b'\n');
    let reply = transport::invoke(&endpoint, bytes, Duration::from_secs(120), cancel).await?;
    let links=crate::dependency_records::Links::observed(&reply.observed_reports);
    let result:Result<_,Failure>=async {
    if let Some(f) = reply.interruption {
        return Err(f);
    }
    let invalid = || Failure::uncertain("artifact_response_invalid");
    let facts = crate::dependency_records::read(&reply.observed_reports, "mrc-artifact", &id, trace_id)
        .map_err(|_| invalid())?;
    let product: protocol::component::Product<Value> =
        protocol::codec::decode_detailed(&reply.bytes, 16 * 1024 * 1024 + 1).map_err(|error|invalid().caused(mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(Some(trace_id),None,None).rejected_product(reply.observed_reports.observation_ref.clone(),&error,Some((&reply.bytes,if reply.interruption.is_none() {protocol::report::EndedBy::Eof}else{protocol::report::EndedBy::Unavailable}))).ok()))?;
    product.validate().map_err(|_| invalid())?;
    if product.trace_id != trace_id
        || product.request_id.as_deref() != Some(&id)
        || facts.unstructured
        || !facts.matches_exit(reply.exit)
    {
        return Err(invalid());
    }
    if reply.exit != Some(0)
        || facts.outcome.is_some()
        || product.result.get("result_complete").is_some()
    {
        return Err(Failure {
            code: "artifact_failed",
            uncertain: facts.uncertain,
        links:Default::default()});
    }
    a::validate_result(op, product.result.clone()).map_err(|_| invalid())?;
    Ok(product.result)
    }.await;
    result.map_err(|mut failure|{failure.links.merge(links);failure})
}
/// Retain a Run-owned tool result using the same Artifact protocol as Execute output.
pub(crate) async fn local_delivery(mut value:Value, options:Option<&a::ArtifactOptions>,
    trace:protocol::TraceId, targets:&[protocol::output::Target], cancel:&CancellationToken)
    -> Result<Value,Failure> {
    use base64::{Engine,engine::general_purpose::STANDARD};
    let Some(options)=options else {return Ok(value)};
    let allocation: a::Allocation=serde_json::from_value(request(options,"allocate",json!({}),trace,targets,cancel).await?)
        .map_err(|_|Failure::uncertain("artifact_response_invalid"))?;
    let data=serde_json::to_vec(&value).expect("Run tool result serializes");
    let path="run-tool/response.json";
    let mut offset=0;
    let mut locator=None;
    for chunk in data.chunks(32 * 1024) {
        let next=offset+chunk.len();
        let reply=request(options,"append",json!({"artifact_id":allocation.artifact_id,"relative_path":path,
            "offset":offset,"data":STANDARD.encode(chunk),"eof":next==data.len()}),trace,targets,cancel).await?;
        if reply["artifact_id"]!=allocation.artifact_id || reply["next_offset"].as_u64()!=Some(next as u64)
            || reply["eof"]!=(next==data.len()) || reply["relative_path"]!=path {
            return Err(Failure::uncertain("artifact_response_invalid"));
        }
        if next==data.len() { locator=reply.get("retrieve_response").cloned(); }
        offset=next;
    }
    value["reference"]=json!({"retrieve_response":locator.ok_or_else(||Failure::uncertain("artifact_response_invalid"))?});
    Ok(value)
}

/// One request, one local allocation. Individual files publish only at acknowledged EOF.
/// Required transport backpressure bounds pending data to one frame and one Artifact request.
pub struct Receiver {
    trace_id: protocol::TraceId,
    request_id: String,
    options: Option<a::ArtifactOptions>,
    targets: Vec<protocol::output::Target>,
    cancel: CancellationToken,
    location: Option<a::Location>,
    pending: Vec<u8>,
    pub product: Vec<u8>,
    files: BTreeMap<String, (u64, Option<Value>)>,
    terminal: bool,
}
impl Receiver {
    pub async fn new(
        trace_id: protocol::TraceId,
        request_id: String,
        options: Option<&a::ArtifactOptions>,
        targets: &[protocol::output::Target],
        cancel: &CancellationToken,
    ) -> Result<Self, Failure> {
        let location = if let Some(o) = options {
            if !o.binary.is_absolute() || !o.store_root.is_absolute() {
                return Err(Failure::new("artifact_options_invalid"));
            }
            let result = request(o, "allocate", json!({}), trace_id, targets, cancel).await?;
            let allocation: a::Allocation = serde_json::from_value(result)
                .map_err(|_| Failure::uncertain("artifact_response_invalid"))?;
            Some(a::Location {
                workspace: a::Workspace {
                    ssh:o.ssh.clone(), binary: o.binary.clone(),
                    store_root: o.store_root.clone(),
                    artifact_id: allocation.artifact_id,
                },
                directory: PathBuf::from(&allocation.directory),
                files: PathBuf::from(allocation.directory).join("files"),
            })
        } else {
            None
        };
        Ok(Self {
            trace_id,
            request_id,
            options: options.cloned(),
            targets: targets.to_vec(),
            cancel: CancellationToken::new(),
            location,
            pending: Vec::new(),
            product: Vec::new(),
            files: BTreeMap::new(),
            terminal: false,
        })
    }
    async fn line(&mut self, line: &[u8]) -> Result<(), Failure> {
        let invalid = || Failure::uncertain("execute_protocol_invalid");
        if self.terminal {
            return Err(invalid());
        }
        let value = protocol::codec::decode_value(line, 16 * 1024 * 1024).map_err(|_| invalid())?;
        if value["protocol"] != "mrc-execute-capture" {
            self.product.extend_from_slice(line);
            self.product.push(b'\n');
            self.terminal = true;
            return Ok(());
        }
        let frame: x::CaptureFrame = serde_json::from_value(value).map_err(|_| invalid())?;
        frame.validate().map_err(|_| invalid())?;
        if frame.trace_id != self.trace_id
            || frame.request_id.as_deref() != Some(&self.request_id)
            || line.len() > x::CAPTURE_FRAME_BYTES
        {
            return Err(invalid());
        }
        let options = self.options.as_ref().ok_or_else(invalid)?;
        let location = self.location.as_ref().expect("allocated retention");
        // File count is bounded separately from bytes. Reject duplicate, reordered and post-EOF frames.
        if !self.files.contains_key(&frame.path) && self.files.len() >= 65536 {
            return Err(invalid());
        }
        let previous = self.files.get(&frame.path).map(|(offset,receipt)|(*offset,receipt.is_some())).unwrap_or((0,false));
        if previous.0 != frame.offset || previous.1 {
            return Err(invalid());
        }
        let reply=request(options,"append",json!({"artifact_id":location.workspace.artifact_id,"relative_path":frame.path,"offset":frame.offset,"data":frame.data,"eof":frame.eof}),self.trace_id,&self.targets,&self.cancel).await?;
        let next = reply["next_offset"].as_u64().ok_or_else(invalid)?;
        if reply["artifact_id"] != location.workspace.artifact_id
            || reply["relative_path"] != frame.path
            || reply["offset"] != frame.offset
            || reply["eof"] != frame.eof
        {
            return Err(invalid());
        }
        self.files.insert(frame.path, (next, reply.get("retrieve_response").cloned()));
        Ok(())
    }
    pub fn finish(&self) -> Result<(), Failure> {
        if !self.terminal || !self.pending.is_empty() || self.files.values().any(|(_, receipt)| receipt.is_none()) {
            return Err(Failure::uncertain("execute_protocol_invalid"));
        }
        Ok(())
    }
    pub async fn decorate(
        &self,
        value: &mut Value,
        options: Option<&a::ArtifactOptions>,
        targets: &[protocol::output::Target],
        cancel: &CancellationToken,
    ) {
        let Some(location) = &self.location else {
            return;
        };
        let index = if let Some(o) = options {
            match request(
                o,
                "index",
                json!({"artifact_id":location.workspace.artifact_id}),
                self.trace_id,
                targets,
                cancel,
            )
            .await
            {
                Ok(result) => json!({"status":"ok","result":result}),
                Err(f) => {
                    let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(Some(self.trace_id),None,Some("artifact_index".into()));
                    let report=(||->std::io::Result<String>{
                        let mut header=context.header(protocol::report::Level::Warning,protocol::report::Disposition::Observation,f.code,"Artifact index was not available",json!({"artifact_id":location.workspace.artifact_id,"effects_uncertain":f.uncertain}).as_object().unwrap().clone())?;
                        header.causes=(!f.links.causes.is_empty()).then_some(f.links.causes.clone());header.dependencies=(!f.links.dependencies.is_empty()).then_some(f.links.dependencies.clone());Ok(context.emit(header)?.id().into())
                    })();
                    json!({"status":"error","error":f.code,"report_id":report.ok(),"dependencies":f.links.dependencies})
                },
            }
        } else {
            json!({"status":"omitted"})
        };
        value["location"] = json!(location);
        value["index"] = index.clone();
        if let Some(discovery) = value.get_mut("discovery") {
            discovery["location"] = json!(location);
        }
        if let Some(batch) = value.get_mut("batch") {
            batch["location"] = json!(location);
            batch["index"] = index.clone();
            if let Some(results) = batch["results"].as_array_mut() {
                for call in results {
                    if call["status"] != "completed" {
                        continue;
                    }
                    let evidence = &call["exchange"]["evidence"];
                    let Some(relative) = evidence["stdout"].as_str() else {
                        continue;
                    };
                    let Some((_,Some(locator)))=self.files.get(relative) else { continue; };
                    if call["exchange"]["process"]["stdout_eof"] != true
                        || !evidence["errors"].as_array().is_some_and(|errors|errors.is_empty()) { continue; }
                    let mut reference = json!({"artifact_id":location.workspace.artifact_id,"retrieve_response":locator,
                        "exchange":durable_exchange(evidence,&location.directory),"index_hints":hints(&index)});
                    if call["name"] == "git_apply"
                        && let Some(slot)=relative.strip_suffix("/protocol.stdout")
                        && let Some((_,Some(receipt)))=self.files.get(&format!("{slot}/output/submitted.patch"))
                    {
                        reference["retrieve_patch"]=json!(receipt);
                    }
                    if call["name"] == "exec" {
                        // Only receipts delivered by Artifact are usable. The executor's
                        // capture directory is transient and may be on a different host.
                        reference["streams"] = stream_receipts(relative, &call["delivery"]["output"], &self.files);
                    }
                    if let Some(delivery) = call.get_mut("delivery") {
                        delivery["reference"] = reference;
                    }
                }
            }
        }
    }
}
impl transport::AsyncStdoutConsumer for Receiver {
    async fn consume(
        &mut self,
        mut bytes: &[u8],
        _retained: &mut zeroize::Zeroizing<Vec<u8>>,
    ) -> Result<(), Failure> {
        while !bytes.is_empty() {
            let count = bytes
                .iter()
                .position(|b| *b == b'\n')
                .map(|n| n + 1)
                .unwrap_or(bytes.len());
            if self.pending.len() + count > 16 * 1024 * 1024 + 1 {
                return Err(Failure::uncertain("execute_protocol_invalid"));
            }
            self.pending.extend_from_slice(&bytes[..count]);
            bytes = &bytes[count..];
            if self.pending.last() == Some(&b'\n') {
                let mut line = std::mem::take(&mut self.pending);
                line.pop();
                self.line(&line).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn binary(root:&std::path::Path,relative:&str)->PathBuf{
        std::env::var_os("CARGO_TARGET_DIR").map(|path|PathBuf::from(path).join("debug").join(std::path::Path::new(relative).file_name().unwrap())).unwrap_or_else(||root.join(relative))
    }
    #[tokio::test]
    async fn captures_are_ingested_locally_before_the_terminal_product() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_owned();
        let store = tempfile::tempdir().unwrap();
        let trace = "12345678-1234-4234-8234-123456789abc".parse().unwrap();
        let options = a::ArtifactOptions {
            ssh:None, binary: binary(&root,"artifact/target/debug/mrc-artifact"),
            store_root: store.path().to_owned(),
            preview: None,
        };
        let cancel = CancellationToken::new();
        let mut receiver = Receiver::new(trace, "execute-1".into(), Some(&options), &[], &cancel)
            .await
            .unwrap();
        let input = json!({"protocol":"mrc-component","version":1,"trace_id":trace,"request_id":"execute-1","operation":"describe","input":{},"config":{"capture":true,"paths":[binary(&root,"tools/exec/target/debug/mrc-tool-exec")]}});
        let endpoint = Endpoint {
            client: None,
            ssh:None, command: binary(&root,"execute/target/debug/mrc-execute"),
            args: vec!["invoke".into()],
            discovery: None,
        };
        let mut bytes = serde_json::to_vec(&input).unwrap();
        bytes.push(b'\n');
        let captured = transport::invoke_consumer(
            &endpoint,
            bytes,
            Duration::from_secs(15),
            &cancel,
            &mut receiver,
        )
        .await
        .unwrap();
        assert!(
            captured.interruption.is_none(),
            "interruption {:?}, files {:?}, product {}, stderr {}",
            captured.interruption,
            receiver.files,
            String::from_utf8_lossy(&receiver.product),
            format!("{:?}",captured.observed_reports)
        );
        receiver.finish().unwrap();
        let product: x::Product = serde_json::from_slice(&receiver.product).unwrap();
        product.validate().unwrap();
        assert_eq!(captured.exit, Some(0));
        assert_eq!(receiver.files.len(), 3);
        assert!(receiver.files.keys().all(|path|!path.ends_with("diagnostic.stderr")));
    }
    fn frame(offset: u64, eof: bool) -> Value {
        json!({"protocol":"mrc-execute-capture","version":1,
        "trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"execute-1",
        "path":"tool-calls/001/protocol.stdout","offset":offset,"data":"eA==","eof":eof})
    }
    async fn fixture() -> (tempfile::TempDir, Receiver) {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_owned();
        let store = tempfile::tempdir().unwrap();
        let options = a::ArtifactOptions {
            ssh:None, binary: binary(&root,"artifact/target/debug/mrc-artifact"),
            store_root: store.path().to_owned(),
            preview: None,
        };
        let receiver = Receiver::new(
            "12345678-1234-4234-8234-123456789abc".parse().unwrap(),
            "execute-1".into(),
            Some(&options),
            &[],
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        (store, receiver)
    }
    #[tokio::test]
    async fn interrupted_or_reordered_transfer_never_establishes_complete_retention() {
        let (_store, mut receiver) = fixture().await;
        receiver
            .line(&serde_json::to_vec(&frame(0, false)).unwrap())
            .await
            .unwrap();
        assert!(receiver.finish().is_err());
        assert!(
            receiver
                .line(&serde_json::to_vec(&frame(0, true)).unwrap())
                .await
                .is_err()
        );
        receiver
            .line(&serde_json::to_vec(&frame(1, true)).unwrap())
            .await
            .unwrap();
        assert!(
            receiver
                .line(&serde_json::to_vec(&frame(2, true)).unwrap())
                .await
                .is_err()
        );
        assert!(receiver.finish().is_err()); // No terminal product.
    }
    #[tokio::test]
    async fn rejected_append_does_not_advance_acknowledged_offset() {
        let (_store, mut receiver) = fixture().await;
        receiver.options.as_mut().unwrap().binary = "/bin/false".into();
        assert!(
            receiver
                .line(&serde_json::to_vec(&frame(0, true)).unwrap())
                .await
                .is_err()
        );
        assert!(receiver.files.is_empty());
        assert!(receiver.finish().is_err());
    }
    #[tokio::test]
    async fn wrong_correlation_and_traversal_are_rejected_before_ingestion() {
        let (_store, mut receiver) = fixture().await;
        let mut wrong = frame(0, true);
        wrong["request_id"] = json!("other");
        assert!(
            receiver
                .line(&serde_json::to_vec(&wrong).unwrap())
                .await
                .is_err()
        );
        wrong = frame(0, true);
        wrong["path"] = json!("../escape");
        assert!(
            receiver
                .line(&serde_json::to_vec(&wrong).unwrap())
                .await
                .is_err()
        );
        assert!(receiver.files.is_empty());
    }
}

// A shell protocol response contains excerpts. Link additional bytes to the
// exact output files in the same capture slot, never to a sibling call.
fn stream_receipts(protocol: &str, output: &Value,
    files: &BTreeMap<String, (u64, Option<Value>)>) -> Value {
    let mut streams = json!({});
    let Some((slot, _)) = protocol.rsplit_once('/') else { return streams; };
    for name in ["stdout", "stderr"] {
        let stream = &output[name];
        if stream["excerpt"]["truncated"] != true { continue; }
        let key = format!("{slot}/output/{name}.bin");
        if let Some((_, Some(locator))) = files.get(&key) {
            streams[name] = locator.clone();
        }
    }
    streams
}

#[cfg(test)]
#[test]
fn raw_stream_receipts_are_scoped_to_the_truncated_call() {
    let files = BTreeMap::from([
        ("tool-calls/001/output/stdout.bin".into(), (15,Some(json!("wrong")))),
        ("tool-calls/002/output/stdout.bin".into(), (9,Some(json!("right")))),
        ("tool-calls/002/output/stderr.bin".into(), (2,Some(json!("unneeded")))),
    ]);
    let output=json!({"stdout":{"excerpt":{"truncated":true}},"stderr":{"excerpt":{"truncated":false}}});
    assert_eq!(stream_receipts("tool-calls/002/protocol.stdout", &output, &files),json!({"stdout":"right"}));
}
