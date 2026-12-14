//! Provider-owned causal evidence. Retain the decisive units, not a lifetime
//! transcript. This state lives outside the cancellable exchange future.
use super::*;
use sha2::{Digest, Sha256};

pub(super) fn digest(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }

pub(super) fn lifecycle(event: &Value) -> bool {
    matches!(event["type"].as_str(), Some("response.created" | "response.in_progress"))
        && event.pointer("/response/output").and_then(Value::as_array).is_some_and(Vec::is_empty)
        && event.pointer("/response/status").is_none_or(|v| matches!(v.as_str(), Some("queued" | "in_progress")))
}

/// Only the known moderation-metadata envelope is non-consequential. A familiar
/// type with output-bearing extensions or an unfamiliar metadata schema is not
/// sufficient evidence to permit replay.
fn moderation_metadata(event: &Value) -> bool {
    let Some(envelope) = event.as_object() else { return false; };
    if event["type"] != "response.metadata"
        || envelope.keys().any(|key| !matches!(key.as_str(), "type" | "sequence_number" | "response_id" | "metadata"))
        || !event["sequence_number"].is_u64()
        || !event["response_id"].as_str().is_some_and(|id| !id.is_empty())
    { return false; }
    let Some(metadata) = event["metadata"].as_object() else { return false; };
    if metadata.len() != 1 { return false; }
    let Some(moderation) = metadata.get("openai_chatgpt_moderation_metadata").and_then(Value::as_object) else { return false; };
    !moderation.is_empty() && moderation.iter().all(|(key, value)|
        matches!(key.as_str(), "generation" | "prompt" | "tool_call" | "tool_response") && value.is_object())
}

/// Exact heartbeat envelope retained from the provider. Extensions are not
/// assumed harmless: output-bearing or unfamiliar shapes still block replay.
fn keepalive(event: &Value) -> bool {
    event.as_object().is_some_and(|envelope| envelope.len() == 2)
        && event["type"] == "keepalive"
        && event["sequence_number"].is_u64()
}

pub(super) enum EventClass {
    Rejection,
    EmptyLifecycle,
    Metadata,
    Keepalive,
    ReplayBarrier(&'static str),
}

pub(super) fn classify(event: &Value) -> EventClass {
    if event["type"] == "error" { EventClass::Rejection }
    else if lifecycle(event) { EventClass::EmptyLifecycle }
    else if moderation_metadata(event) { EventClass::Metadata }
    else if keepalive(event) { EventClass::Keepalive }
    else { EventClass::ReplayBarrier(blocker(event)) }
}

fn blocker(event: &Value) -> &'static str {
    match event["type"].as_str() {
        Some("response.created" | "response.in_progress") => "lifecycle_evidence_insufficient",
        Some("response.output_item.added" | "response.output_item.done"
            | "response.content_part.added" | "response.content_part.done"
            | "response.output_text.delta" | "response.output_text.done"
            | "response.refusal.delta" | "response.refusal.done"
            | "response.function_call_arguments.delta" | "response.function_call_arguments.done"
            | "response.reasoning_summary_text.delta" | "response.reasoning_summary_text.done"
            | "response.reasoning_summary_part.added" | "response.reasoning_summary_part.done"
            | "response.reasoning_text.delta" | "response.reasoning_text.done") => "output_event_observed",
        Some("response.completed" | "response.failed" | "response.incomplete") => "terminal_response_observed",
        _ => "unrecognized_event",
    }
}

fn blocking_event_fact(event: &Value) -> Value {
    if blocker(event) == "unrecognized_event" {return event.clone();}
    // Replay safety depends on output identity and extent, not another copy
    // of public text, arguments or encrypted reasoning.
    let mut fact=serde_json::Map::new();
    for key in ["type","sequence_number","output_index","content_index","summary_index","item_id","response_id"] {
        if let Some(value)=event.get(key){fact.insert(key.into(),value.clone());}
    }
    for key in ["delta","text","arguments","item","response","part"] {
        if let Some(value)=event.get(key){
            let bytes=serde_json::to_vec(value).expect("JSON serializes");
            let mut shape=json!({"json_type":match value{Value::Null=>"null",Value::Bool(_)=>"boolean",Value::Number(_)=>"number",Value::String(_)=>"string",Value::Array(_)=>"array",Value::Object(_)=>"object"},
                "serialized_bytes":bytes.len(),"sha256":digest(&bytes),
                "type":value.get("type"),"id":value.get("id"),"status":value.get("status")});
            if key=="response" {
                shape["output_present"]=json!(value.get("output").is_some());
                shape["output_is_array"]=json!(value.get("output").is_some_and(Value::is_array));
                shape["output_items"]=json!(value.get("output").and_then(Value::as_array).map(Vec::len));
            }
            fact.insert(format!("{key}_shape"),shape);
        }
    }
    Value::Object(fact)
}
fn duration_fact(delay: Duration)->Value {json!({"seconds":delay.as_secs(),"nanoseconds":delay.subsec_nanos()})}

#[derive(Default)]
pub(super) struct AttemptEvidence {
    pub dispatch: Value,
    pub replay_strings: Vec<String>,
    pub stream: Sse,
    // Only the rejecting event. The first blocker is recorded independently.
    pub retry_events: Vec<Value>,
    events: u64,
    empty_lifecycle_events: u64,
    metadata_events: u64,
    keepalive_events: u64,
    last_lifecycle: Option<Value>,
    first_blocker: Option<Value>,
    pub response_bytes: u64,
    pub phase: &'static str,
    started: Option<std::time::Instant>,
}
impl AttemptEvidence {
    pub fn begin(&mut self, dispatch: Value) {
        *self = Self { dispatch, phase: "awaiting_response", started:Some(std::time::Instant::now()), ..Self::default() };
    }
    pub fn observe(&mut self, event: &Value) {
        self.events = self.events.saturating_add(1);
        match classify(event) {
            EventClass::Rejection => self.retry_events.push(event.clone()),
            EventClass::EmptyLifecycle => {
                self.empty_lifecycle_events = self.empty_lifecycle_events.saturating_add(1);
                self.last_lifecycle = Some(json!({"ordinal":self.events,"type":event["type"],
                    "sequence_number":event["sequence_number"],"response_id":event["response"]["id"],
                    "status":event["response"]["status"],"output":event["response"]["output"]}));
            }
            EventClass::Metadata => self.metadata_events = self.metadata_events.saturating_add(1),
            EventClass::Keepalive => self.keepalive_events = self.keepalive_events.saturating_add(1),
            EventClass::ReplayBarrier(reason) if self.first_blocker.is_none() => {
                self.first_blocker = Some(json!({"ordinal":self.events,"reason":reason,"event":blocking_event_fact(event)}));
            }
            EventClass::ReplayBarrier(_) => (),
        }
    }
    pub fn facts(&self) -> Value {
        json!({"version":1,"policy":"responses_retry_v2","dispatch":self.dispatch,
            "phase":if self.phase.is_empty(){"before_dispatch"}else{self.phase},"response_body_bytes_observed":self.response_bytes,
            "elapsed_ms":self.started.map(|start|start.elapsed().as_millis().to_string()),
            "events_observed":self.events,"empty_lifecycle_events":self.empty_lifecycle_events,
            "non_consequential_metadata_events":self.metadata_events,
            "keepalive_events":self.keepalive_events,
            "last_empty_lifecycle":self.last_lifecycle,"first_retry_blocking_event":self.first_blocker,
            "decoder":self.stream.progress(),
            "coverage":{"stream":"counts, last empty lifecycle and first blocking event; recognized metadata counted, unknown events separately reported; not a full transcript",
                "blocking_event":"known output content represented by shape/extent/fingerprint; unknown events preserved",
                "request":"serialized-body fingerprint and safe settings; prompt and credentials excluded",
                "dispatch":"local dispatch entry, not proof of remote request receipt",
                "bytes":"HTTP body after transport decoding; not a network or TLS capture",
                "provider_internal_cause":"not observable unless supplied by provider"}})
    }
    pub fn attach(&self, failure: &mut Failure, bearer: &str) -> Result<(), Failure> {
        failure.facts.insert("attempt_evidence".into(), self.facts());
        use base64::Engine;
        let mut units=Vec::new();
        for (kind,bytes) in self.stream.diagnostic_units() {
            if bytes.windows(b"encrypted_content".len()).any(|part| part==b"encrypted_content") {
                units.push(json!({"kind":kind,"source_bytes":bytes.len(),"sha256":digest(bytes),
                    "representation":"provider replay excluded"}));
                continue;
            }
            let mut redacted=redact_unit(bytes,bearer)?;
            for opaque in &self.replay_strings {redacted=redact_unit(&redacted,opaque)?;}
            units.push(json!({"kind":kind,"source_bytes":bytes.len(),
                "representation":"known credential bytes and JSON escapes redacted, then base64",
                "framing":if kind=="sse_data_json"||kind=="unfinished_sse_data"{"assembled SSE data fields joined with newline; data prefixes and CRLF removed"}else{"original SSE line bytes, possibly unfinished"},
                "data_base64":base64::engine::general_purpose::STANDARD.encode(redacted)}));
        }
        if !units.is_empty(){failure.facts.insert("decoder_units".into(),json!(units));}
        Ok(())
    }
}

/// The decision and selected delay control execution and are also archived.
/// Do not recalculate a second decision solely for reporting.
pub(super) struct RetryDecision {
    pub delay: Option<Duration>,
    pub provider_delay: Option<Duration>,
    pub withheld: bool,
    pub facts: Value,
}
impl RetryDecision {
    pub fn response(failure: &Failure, evidence: &AttemptEvidence, http_success: bool,
        mut provider_delay: Option<Duration>, invalid_guidance: bool, outer_veto: bool, attempt: usize) -> Self
    {
        let mut blockers = Vec::new();
        let http_delay=provider_delay;
        let mut nested_delay=None;
        let mut nested_veto = None;
        let mut stream_classification="not_evaluated";
        let eligible = if http_success {
            if failure.code != "provider_stream_error" {
                blockers.push("not_a_stream_rejection"); false
            } else if let Some(first) = &evidence.first_blocker {
                blockers.push(first["reason"].as_str().expect("owned reason")); false
            } else if let Some(event) = evidence.retry_events.last().filter(|e| e["type"] == "error") {
                match parse_rejection(event) {
                    Ok(rejection) => {
                        stream_classification="parsed";
                        nested_veto = Some(rejection.veto);
                        nested_delay=rejection.retry_after;
                        if let Some(delay) = rejection.retry_after {
                            provider_delay = Some(provider_delay.unwrap_or_default().max(delay));
                        }
                        if matches!(rejection.code, "server_is_overloaded" | "rate_limit_exceeded") { true }
                        else { blockers.push("provider_error_not_retryable"); false }
                    }
                    Err(reason) => { stream_classification="invalid";blockers.push(reason); false }
                }
            } else { blockers.push("rejection_event_missing"); false }
        } else if retryable_http(failure) { true }
        else { blockers.push("http_failure_not_retryable"); false };
        if invalid_guidance { blockers.push("invalid_http_retry_after"); }
        if outer_veto { blockers.push("http_provider_veto"); }
        if nested_veto==Some(true) { blockers.push("stream_provider_veto"); }
        let withheld = invalid_guidance || outer_veto || nested_veto==Some(true);
        let delay = (eligible && !withheld).then(|| retry_delay(attempt, provider_delay));
        Self { delay, provider_delay, withheld, facts: json!({"version":1,"policy":"responses_retry_v2",
            "action":if delay.is_some(){"retry_scheduled"}else{"stop"},"blockers":blockers,
            "basis":if http_success{"successful_http_response"}else{"http_status"},
            "native_failure_code":failure.code,"http_success":http_success,
            "provider_delay":provider_delay.map(duration_fact),"selected_delay":delay.map(duration_fact),
            "http_retry_after":http_delay.map(duration_fact),"stream_retry_after":nested_delay.map(duration_fact),
            "stream_classification":stream_classification,
            "interpreted_stream_headers":["retry-after","x-retry-metadata"],
            "http_retry_after_ms":"not interpreted by this policy; retained when supplied",
            "delay_rule":"max(local exponential backoff, valid HTTP and stream provider guidance) + 0..250ms jitter",
            "http_guidance_invalid":invalid_guidance,"http_veto":outer_veto,"stream_veto":nested_veto}) }
    }
    pub fn transport(connect: bool, attempt: usize) -> Self {
        let delay=connect.then(||retry_delay(attempt,None));
        Self {delay,provider_delay:None,withheld:false,facts:json!({"version":1,"policy":"responses_retry_v2",
            "action":if connect{"retry_scheduled"}else{"stop"},"basis":"transport",
            "connection_establishment_failure":connect,"blockers":if connect{vec![]}else{vec!["transport_outcome_uncertain"]},
            "selected_delay":delay.map(duration_fact),"delay_rule":"local exponential backoff + 0..250ms jitter"})}
    }
}

/// Evidence transformations never change the provider request or retry inputs.
pub(super) fn redact_unit(bytes: &[u8], bearer: &str) -> Result<Vec<u8>, Failure> {
    let secrets=if bearer.is_empty(){vec![]}else{vec![bearer.as_bytes().to_vec()]};
    let mut redactor=mrc_reporting::Redactor::json_strings(secrets).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    let mut redacted=Vec::new();
    redactor.push(bytes,&mut redacted).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    redactor.finish(&mut redacted).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    Ok(redacted)
}
