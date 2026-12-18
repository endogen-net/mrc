//! Bounded SSE framing, provider completion and output normalization. No effects.
use crate::{Replay, contract::*};
use serde_json::{Value, json};
pub(crate) fn usage(response:&Value)->Option<Value> {response.get("usage").cloned()}
pub(crate) fn accept_observed(
    state: &mut StreamState,
    event: Value,
    observer: &mut impl crate::observation::Observer,
) -> Result<Option<Turn>, Failure> {
    observer.emit(crate::observation::Event::Stream { object: &event });
    if matches!(event["type"].as_str(), Some("response.completed" | "response.failed" | "response.incomplete"))
        && let Some(response) = event.get("response").filter(|v| v.is_object())
    {
        let context = crate::observation::context_summary(response, state.items.values());
        observer.emit(crate::observation::Event::FinalResponse { response, context });
    }
    let failing_unit=event.clone();
    state.accept(event).map_err(|mut failure|{failure.facts.insert("failing_event".into(),failing_unit);failure})
}

#[derive(Default)]
pub(crate) struct Sse {
    buffer: Vec<u8>,
    data: String,
    frame_bytes: usize,
    source_bytes: u64,
    lines: u64,
    decoded_events: u64,
    last_decoded_identity: Option<Value>,
    rejected_unit: Option<(&'static str, Vec<u8>)>,
}
impl Sse {
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Result<Vec<Value>, Failure> {
        let mut events = vec![];
        // Count one unfinished SSE event, including ignored fields/comments.
        // Process pieces before accepting more bytes; never buffer a lifetime stream.
        for part in chunk.split_inclusive(|b| *b == b'\n') {
            self.source_bytes=self.source_bytes.saturating_add(part.len() as u64);
            self.frame_bytes = self.frame_bytes.saturating_add(part.len());
            if self.frame_bytes > 16_777_216 {
                let mut failure = Failure::uncertain("provider_stream_limit");
                failure.facts = json!({"boundary":"sse_event","observed_bytes":self.frame_bytes,
                    "limit_bytes":16_777_216}).as_object().unwrap().clone();
                return Err(failure);
            }
            self.buffer.extend_from_slice(part);
            if part.last() != Some(&b'\n') { continue; }
            let bytes = std::mem::take(&mut self.buffer);
            self.lines=self.lines.saturating_add(1);
            let p = bytes.len()-1;
            let line = std::str::from_utf8(&bytes[..p])
                .map_err(|error|{self.rejected_unit=Some(("sse_line",bytes.clone()));let mut f=Failure::uncertain("provider_stream_invalid");f.facts=json!({"native":{"message":error.to_string(),"valid_up_to":error.valid_up_to(),"error_len":error.error_len()},"unit_bytes":bytes.len(),"boundary":"sse_line_utf8"}).as_object().unwrap().clone();f})?
                .trim_end_matches('\r');
            if line.is_empty() {
                self.frame_bytes = 0;
                if !self.data.is_empty() {
                    let event=serde_json::from_str::<Value>(&self.data)
                        .map_err(|error|{self.rejected_unit=Some(("sse_data_json",self.data.as_bytes().to_vec()));let mut f=Failure::uncertain("provider_stream_invalid");f.facts=json!({"native":{"message":error.to_string(),"line":error.line(),"column":error.column(),"category":format!("{:?}",error.classify())},"unit_bytes":self.data.len(),"boundary":"sse_data_json"}).as_object().unwrap().clone();f})?;
                    self.decoded_events=self.decoded_events.saturating_add(1);
                    self.last_decoded_identity=Some(json!({"type":event["type"],"sequence_number":event["sequence_number"]}));
                    events.push(event);
                    self.data.clear();
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
        }
        Ok(events)
    }
    pub(crate) fn progress(&self)->Value {
        json!({"source_bytes_consumed":self.source_bytes,"lines_consumed":self.lines,
            "events_decoded":self.decoded_events,"last_decoded_identity":self.last_decoded_identity,
            "pending_line_bytes":self.buffer.len(),"pending_data_bytes":self.data.len(),"current_frame_bytes":self.frame_bytes,
            "decoded_events_note":"decoded batch may not be delivered if a later unit in that batch fails"})
    }
    pub(crate) fn diagnostic_units(&self)->Vec<(&'static str,&[u8])> {
        if let Some((kind,bytes))=&self.rejected_unit{return vec![(*kind,bytes)];}
        let mut units=Vec::new();
        if !self.buffer.is_empty(){units.push(("unfinished_sse_line",self.buffer.as_slice()));}
        if !self.data.is_empty(){units.push(("unfinished_sse_data",self.data.as_bytes()));}
        units
    }
}
// Completed item events are authoritative structured output. Observed live: the
// terminal response.completed snapshot can have output:[] despite completed items.
// Deltas never authorize calls; all items wait for the explicit terminal event.
#[derive(Default)]
pub(crate) struct StreamState {
    items: std::collections::BTreeMap<usize, Value>,
}
impl StreamState {
    pub(crate) fn accept(&mut self, mut event: Value) -> Result<Option<Turn>, Failure> {
        // Keep the provider snapshot verbatim, even when completed-item events
        // are needed to build normalized output/continuation separately.
        let provider_response = matches!(event["type"].as_str(),
            Some("response.completed" | "response.failed" | "response.incomplete"))
            .then(|| event.get("response").filter(|v| v.is_object()).cloned())
            .flatten();
        if event["type"] == "response.output_item.done" {
            let index = event["output_index"]
                .as_u64()
                .filter(|n| *n < 10000)
                .ok_or(Failure::uncertain("provider_item_invalid"))?
                as usize;
            let item = event
                .get("item")
                .filter(|i| i.is_object())
                .ok_or(Failure::uncertain("provider_item_invalid"))?
                .clone();
            if let Some(previous)=self.items.insert(index, item.clone()) {
                let mut failure=Failure::uncertain("provider_duplicate_item");
                failure.facts=json!({"boundary":"completed_item","output_index":index,
                    "previous":previous,"incoming":item}).as_object().unwrap().clone();
                return Err(failure);
            }
            return Ok(None);
        }
        let result = (|| {
            if event["type"] == "response.completed" && !self.items.is_empty() {
                let snapshot = event["response"]["output"]
                    .as_array()
                    .ok_or(Failure::uncertain("provider_response_invalid"))?;
                if snapshot.is_empty() {
                    if self.items.keys().copied().ne(0..self.items.len()) {
                        let mut failure=Failure::uncertain("provider_missing_item");
                        failure.facts=json!({"boundary":"completed_items","observed_indexes":self.items.keys().collect::<Vec<_>>(),
                            "expected_indexes":(0..self.items.len()).collect::<Vec<_>>()}).as_object().unwrap().clone();
                        return Err(failure);
                    }
                    event["response"]["output"] = json!(self.items.values().collect::<Vec<_>>());
                } else {
                    // A final snapshot may supply compaction metadata without its
                    // own done events. No tool call or message may be inferred.
                    let mismatch = snapshot.iter().enumerate().position(|(index, item)| {
                        match self.items.get(&index) {
                            Some(done) => done != item,
                            None => !matches!(item["type"].as_str(), Some("compaction" | "configuration_update")),
                        }
                    }).or_else(|| self.items.range(snapshot.len()..).next().map(|(index, _)| *index));
                    if let Some(index) = mismatch {
                        let mut failure=Failure::uncertain("provider_conflicting_output");
                        failure.facts=json!({"boundary":"completed_output","completed_items":self.items.values().collect::<Vec<_>>(),
                            "snapshot":snapshot,"first_mismatch_index":index}).as_object().unwrap().clone();
                        return Err(failure);
                    }
                }
            }
            event_turn(&event)
        })();
        match result {
            Ok(Some(mut turn)) => {
                turn.provider_response = provider_response.expect("completed response object");
                Ok(Some(turn))
            }
            Err(mut failure) => {
                failure.provider_response = provider_response;
                Err(failure)
            }
            Ok(None) => Ok(None),
        }
    }
}
fn event_turn(event: &Value) -> Result<Option<Turn>, Failure> {
    match event
        .get("type")
        .and_then(Value::as_str)
        .ok_or(Failure::uncertain("provider_event_invalid"))?
    {
        "response.completed" => normalize(
            event
                .get("response")
                .ok_or(Failure::uncertain("provider_response_invalid"))?,
        )
        .map(Some),
        "response.failed" => Err(Failure::new("provider_response_failed")),
        "response.incomplete" => Err(Failure::new("provider_response_incomplete")),
        "error" => {
            let mut failure = Failure::new("provider_stream_error");
            failure.provider_error = Some(event.clone());
            Err(failure)
        },
        _ => Ok(None),
    }
}
fn valid_update(item: &Value) -> bool {
    let effort = item.pointer("/reasoning/effort");
    let format = item.pointer("/text/format");
    (effort.is_some() || format.is_some())
        && effort.is_none_or(|v| serde_json::from_value::<Effort>(v.clone()).is_ok())
        && format.is_none_or(Value::is_object)
}

/// Run can append a configuration change between requests. A provider can
/// emit a replacement for earlier updates immediately after compaction.
pub(crate) fn valid_replay_output(output: &Value) -> bool {
    if let Some([item]) = output.as_array().map(Vec::as_slice)
        && item["type"] == "configuration_update" {
        return valid_update(item);
    }
    normalize(&json!({"status":"completed","output":output})).is_ok()
}

pub(crate) fn normalize(response: &Value) -> Result<Turn, Failure> {
    let bad = || Failure::uncertain("provider_response_invalid");
    if response.get("status").and_then(Value::as_str) != Some("completed") {
        return Err(bad());
    }
    let output = response
        .get("output")
        .and_then(Value::as_array)
        .ok_or_else(bad)?;
    let mut text = String::new();
    let mut calls = vec![];
    let mut ids = std::collections::HashSet::new();
    for (index, item) in output.iter().enumerate() {
        match item.get("type").and_then(Value::as_str).ok_or_else(bad)? {
            "message" => {
                if item.get("role").and_then(Value::as_str) != Some("assistant")
                    || item.get("status").and_then(Value::as_str) != Some("completed")
                {
                    return Err(bad());
                }
                for c in item
                    .get("content")
                    .and_then(Value::as_array)
                    .ok_or_else(bad)?
                {
                    let t = match c.get("type").and_then(Value::as_str) {
                        Some("output_text") => c.get("text"),
                        Some("refusal") => c.get("refusal"),
                        _ => return Err(bad()),
                    };
                    let part = t.and_then(Value::as_str).ok_or_else(bad)?;
                    // Commentary is public progress, not the structured answer.
                    // Validate it above and retain it unchanged in provider replay.
                    if item.get("phase").and_then(Value::as_str) != Some("commentary") {
                        text.push_str(part);
                    }
                }
            }
            "function_call" => {
                if item.get("status").and_then(Value::as_str) != Some("completed")
                    || item
                        .get("async")
                        .is_some_and(|v| !matches!(v, Value::Bool(false) | Value::Null))
                    || item.get("namespace").is_some_and(|n| n != "mrc")
                {
                    return Err(bad());
                }
                let id = item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .ok_or_else(bad)?
                    .to_owned();
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(bad)?
                    .to_owned();
                if !ids.insert(id.clone()) {
                    return Err(bad());
                }
                let raw_arguments = item.get("arguments").and_then(Value::as_str).ok_or_else(bad)?;
                let arguments = protocol::codec::decode_value(raw_arguments.as_bytes(), raw_arguments.len())
                    .map_err(|_| bad())?;
                // Responses function arguments are objects. The common call
                // representation retains arbitrary JSON for Execute rejection.
                if !arguments.is_object() { return Err(bad()); }
                let call = Call { id, name, arguments };
                protocol::validation::Validate::validate(&call).map_err(|_| bad())?;
                calls.push(call);
            }
            "reasoning" => {}
            "compaction" => {
                // No output from a tool in this response can have been sent
                // back yet. Pruning its call would orphan the eventual result.
                if !calls.is_empty() || item["encrypted_content"].as_str().is_none_or(|s| s.is_empty()) {
                    return Err(bad());
                }
            }
            "configuration_update" => {
                if index == 0 || output[index-1]["type"] != "compaction" || !valid_update(item) {
                    return Err(bad());
                }
            }
            _ => return Err(Failure::new("provider_output_unsupported")),
        }
    }
    Ok(Turn {
        text,
        calls,
        replay: Replay::new(output.clone()),
        usage: usage(response),
        provider_response: response.clone(),
            provider_events:vec![],
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aggregate_comments_are_not_an_event_limit() {
        let mut stream=Sse::default();
        let comment=format!(":{}\n\n", "x".repeat(8192));
        for _ in 0..2049 {assert!(stream.feed(comment.as_bytes()).unwrap().is_empty());}
        let events=stream.feed(b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n").unwrap();
        assert!(event_turn(&events[0]).unwrap().is_some());
    }
    #[test]
    fn unfinished_event_limit_reports_local_extent() {
        let mut stream=Sse::default();
        stream.feed(&vec![b' ';16_777_216]).unwrap();
        let failure=stream.feed(b"x").unwrap_err();
        assert!(failure.uncertain);
        assert_eq!(failure.facts["boundary"],"sse_event");
        assert_eq!(failure.facts["observed_bytes"],16_777_217);
        assert_eq!(failure.facts["limit_bytes"],16_777_216);
    }
    #[test]
    fn compaction_and_carried_settings_are_replayed_without_authorizing_calls_twice() {
        let output = vec![
            json!({"type":"compaction","id":"cp_1","encrypted_content":"sealed","extra":true}),
            json!({"type":"configuration_update","reasoning":{"effort":"high"},"text":{"format":{"type":"text"}}}),
            json!({"type":"function_call","status":"completed","call_id":"c1","name":"read","arguments":"{}"}),
        ];
        for (start, use_snapshot) in [(0, true), (0, false), (2, true), (3, true)] {
            let mut state = StreamState::default();
            for (index, item) in output.iter().enumerate().skip(start) {
                let event = json!({"type":"response.output_item.done","output_index":index,"item":item});
                assert!(state.accept(event).unwrap().is_none());
            }
            let snapshot = if use_snapshot { json!(output) } else { json!([]) };
            let event = json!({"type":"response.completed","response":{"status":"completed","output":snapshot}});
            let turn = state.accept(event).unwrap().unwrap();
            assert_eq!(turn.provider_response["output"], snapshot);
            assert_eq!(turn.replay.output(), output.as_slice());
            assert!(turn.text.is_empty());
            assert_eq!(turn.calls.len(), 1);
            let outcome = Outcome::from_result(Ok(turn));
            assert!(!outcome.provider_response.unwrap().to_string().contains("sealed"));
        }
    }

    #[test]
    fn malformed_checkpoints_or_orphaned_calls_fail_before_execution() {
        let call = json!({"type":"function_call","status":"completed","call_id":"c1","name":"read","arguments":"{}"});
        let checkpoint = json!({"type":"compaction","encrypted_content":"opaque"});
        for output in [
            json!([{"type":"compaction"}]), json!([{"type":"compaction","encrypted_content":""}]),
            json!([{"type":"compaction","encrypted_content":false}]),
            json!([checkpoint,{"type":"configuration_update"}]),
            json!([checkpoint,{"type":"configuration_update","reasoning":{"effort":"invalid"}}]),
            json!([{"type":"configuration_update","reasoning":{"effort":"high"}}]),
            json!([call,checkpoint]),
        ] {
            let failure = normalize(&json!({"status":"completed","output":output})).unwrap_err();
            assert_eq!(failure.code, "provider_response_invalid");
        }
    }

    #[test]
    fn duplicate_tool_arguments_are_not_authorized_calls() {
        for arguments in [r#"{"path":"first","path":"second"}"#, r#"{"nested":[{"x":1,"x":2}]}"#] {
            let response = json!({"status":"completed","output":[{
                "type":"function_call","status":"completed","call_id":"call", "name":"read",
                "arguments":arguments
            }]});
            let failure = normalize(&response).err().expect("ambiguous arguments rejected");
            assert_eq!(failure.code, "provider_response_invalid");
        }
        let response = json!({"status":"completed","output":[{
            "type":"function_call","status":"completed","call_id":"call", "name":"read",
            "arguments":r#"{"nested":[{"x":1},{"x":2}]}"#
        }]});
        assert_eq!(normalize(&response).unwrap().calls[0].arguments["nested"][1]["x"], 2);
    }
    #[test]
    fn split_stream_and_explicit_terminal() {
        let mut s = Sse::default();
        let bytes=b"event: response.completed\r\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"hello\"}]}]}}\r\n\r\n";
        let mut events = vec![];
        for chunk in bytes.chunks(3) {
            events.extend(s.feed(chunk).unwrap());
        }
        assert_eq!(event_turn(&events[0]).unwrap().unwrap().text, "hello");
        assert!(event_turn(&json!({"type":"response.incomplete"})).is_err());
        assert!(event_turn(&json!({"type":"response.failed"})).is_err());
        assert!(s.feed(b"data: not json\n\n").is_err());
    }
    #[test]
    fn completed_items_with_empty_terminal_snapshot_live_regression() {
        let mut state = StreamState::default();
        assert!(state.accept(json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"live"}]}})).unwrap().is_none());
        let terminal =
            json!({"type":"response.completed","response":{"status":"completed","output":[]}});
        let turn = state.accept(terminal.clone()).unwrap().unwrap();
        assert_eq!(turn.text, "live");
        assert_eq!(turn.provider_response, terminal["response"]);
        assert_eq!(turn.provider_response["output"], json!([]));
        assert_eq!(turn.replay.output().len(), 1);
        let mut failed = StreamState::default();
        assert!(
            failed
                .accept(json!({"type":"response.output_text.delta","delta":"not final"}))
                .unwrap()
                .is_none()
        );
        let completed=failed.accept(json!({"type":"response.completed","response":{"status":"completed","output":[]}})).unwrap().unwrap();
        assert_eq!(completed.text, ""); // Deltas never establish terminal content.
    }
    #[test]
    fn failed_or_unsupported_terminal_objects_remain_lossless() {
        for (event_type, response, code) in [
            ("response.failed", json!({"status":"failed","error":{"code":"provider_code","details":[1,2]},"future":true}), "provider_response_failed"),
            ("response.completed", json!({"status":"completed","output":[{"type":"future_output","extra":{"opaque":42}}],"future":null}), "provider_output_unsupported"),
        ] {
            let mut state = StreamState::default();
            let failure = state.accept(json!({"type":event_type,"response":response})).unwrap_err();
            assert_eq!(failure.code, code);
            assert_eq!(failure.provider_response.as_ref(), Some(&response));
            let outcome = Outcome::from_result(Err(failure));
            assert_eq!(outcome.status, Status::Failed);
            assert_eq!(outcome.provider_response, Some(response));
        }
    }
    #[test]
    fn commentary_stays_in_replay_not_answer_text() {
        let response = json!({"status":"completed","output":[
            {"type":"message","role":"assistant","status":"completed","phase":"commentary",
             "content":[{"type":"output_text","text":"I’ll inspect the pager."}]},
            {"type":"message","role":"assistant","status":"completed","phase":"final_answer",
             "content":[{"type":"output_text","text":"{\"summary\":\"Done\"}"}]}
        ]});
        let turn = normalize(&response).unwrap();
        assert_eq!(turn.text, r#"{"summary":"Done"}"#);
        assert_eq!(turn.replay.output(), response["output"].as_array().unwrap());
        assert_eq!(turn.provider_response, response);
        let mut malformed = response;
        malformed["output"][0]["content"][0]["text"] = json!(42);
        assert!(normalize(&malformed).is_err());
    }
    #[test]
    fn text_and_calls_coexist() {
        let t=normalize(&json!({"status":"completed","output":[
            {"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"checking"}]},
            {"type":"function_call","status":"completed","namespace":"mrc","call_id":"one","name":"exec","arguments":"{}"},
            {"type":"function_call","status":"completed","namespace":"mrc","call_id":"two","name":"exec","arguments":"{}"}
        ]})).unwrap();
        assert_eq!(t.text, "checking");
        assert_eq!(
            t.calls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["one", "two"]
        );
    }
}
#[cfg(test)]
mod validation_tests {
    use super::*;
    fn message() -> Value {
        json!({"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"hi"}]})
    }
    #[test]
    fn malformed_item_indices_and_conflicting_snapshots_cannot_discard_replay() {
        let mut state = StreamState::default();
        state
            .accept(json!({"type":"response.output_item.done","output_index":1,"item":message()}))
            .unwrap();
        assert_eq!(state.accept(json!({"type":"response.completed","response":{"status":"completed","output":[]}})).unwrap_err().code,"provider_missing_item");
        let mut state = StreamState::default();
        let item = json!({"type":"response.output_item.done","output_index":0,"item":message()});
        state.accept(item.clone()).unwrap();
        assert_eq!(
            state.accept(item).unwrap_err().code,
            "provider_duplicate_item"
        );
        let mut state = StreamState::default();
        state
            .accept(json!({"type":"response.output_item.done","output_index":0,"item":message()}))
            .unwrap();
        assert_eq!(state.accept(json!({"type":"response.completed","response":{"status":"completed","output":[{"type":"reasoning","encrypted_content":"missing-from-items"}]}})).unwrap_err().code,"provider_conflicting_output");
    }
}
#[cfg(test)]
mod call_validation_tests {
    use super::*;
    #[test]
    fn malformed_or_duplicate_calls_do_not_become_completed_requests() {
        let call = json!({"type":"function_call","status":"completed","namespace":"mrc","call_id":"call_1","name":"probe","arguments":"{}"});
        for value in [json!(true), json!("false"), json!(42)] {
            let mut c = call.clone();
            c["async"] = value;
            assert!(normalize(&json!({"status":"completed","output":[c]})).is_err());
        }
        let mut c = call.clone();
        c["arguments"] = json!("[]");
        assert!(normalize(&json!({"status":"completed","output":[c]})).is_err());
        assert!(normalize(&json!({"status":"completed","output":[call.clone(),call]})).is_err());
    }
}
