//! Authenticated Responses transport and request formatting. No loop or tool effects.
#[cfg(test)]
use crate::contract::CompleteResult;
use crate::{
    contract::*,
    credentials::Credentials,
    stream::{Sse, StreamState, accept_observed},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
#[path = "provider_evidence.rs"]
mod evidence;
use evidence::{AttemptEvidence, RetryDecision};
use crate::credentials::NormalizeCredentials;
#[cfg(test)]
#[path = "provider_diagnostics_tests.rs"]
mod diagnostics_tests;
pub struct OpenAi {
    client: reqwest::Client,
    credentials: Credentials,
    timeout: Duration,
    response_url: Option<String>,
    compact_threshold: usize,
    reporting:mrc_reporting::Context,
    credential_source: Option<(mrc_wire_provider::auth::CredentialSource, protocol::TraceId, Vec<protocol::output::Target>)>,
}
/// Partition the JSON bytes sent by Turn into top-level values and object syntax.
fn request_body_parts(request: &Value, request_bytes: usize) -> mrc_wire_provider::turn::RequestBodyParts {
    let fields: std::collections::BTreeMap<_,_> = request.as_object().expect("prepared request").iter()
        .map(|(key,value)|(key.clone(),serde_json::to_vec(value).expect("prepared value").len())).collect();
    let object_syntax_bytes=request_bytes-fields.values().sum::<usize>();
    mrc_wire_provider::turn::RequestBodyParts::Fields{fields,object_syntax_bytes}
}

// The top-level effort belongs to the original prefix. Later changes are
// applied in order and the latest one is the effort shown at dispatch.
fn effective_effort(request: &Value) -> Option<&str> {
    request["input"].as_array().into_iter().flatten().rev()
        .filter(|item| item["type"] == "configuration_update")
        .find_map(|item| item["reasoning"]["effort"].as_str())
        .or_else(|| request["reasoning"]["effort"].as_str())
}

impl OpenAi {
    pub fn new(credentials: Credentials, timeout: Duration) -> Result<Self, Failure> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Failure::new("http_client_failed"))?;
        Ok(Self {
            client,
            credentials,
            timeout,
            response_url: None,
            compact_threshold: mrc_wire_provider::turn::default_compact_threshold(),
            credential_source: None,
            reporting:mrc_reporting::Reporter::new("mrc-turn",env!("CARGO_PKG_VERSION")).context(None,None,Some("turn".into())),
        })
    }
    /// Select the first-hand reporting destination for an embedding application.
    /// The embedding owner retains and presents the same structured reports.
    pub fn select_reporting(&mut self, reporting: mrc_reporting::Context) {
        self.reporting = reporting;
    }
    pub fn correlate(&mut self,trace:Option<protocol::TraceId>,id:Option<String>){self.reporting=mrc_reporting::Reporter::new("mrc-turn",env!("CARGO_PKG_VERSION")).context(trace,id,Some("turn".into()));}
    pub fn select_response_url(&mut self, url: String) { self.response_url=Some(url); }
    pub fn select_compact_threshold(&mut self, threshold: usize) {
        self.compact_threshold = threshold;
    }
    /// Private, explicit acquisition route; no account selection or ambient fallback.
    pub fn select_credential_source(&mut self, source: mrc_wire_provider::auth::CredentialSource,
        trace: protocol::TraceId, targets: Vec<protocol::output::Target>) {
        self.credential_source = Some((source, trace, targets));
    }
    pub(crate) fn request(
        &self,
        context: &[Entry],
        settings: &Settings,
        tools: &[ToolDefinition],
    ) -> Value {
        let mut input = vec![];
        for e in context {
            match e {
                Entry::Message { message: m } => input.push(serde_json::to_value(m).unwrap()),
                Entry::Continuation { continuation: r } => input.extend(r.output().to_vec()),
                Entry::ToolResult { id, output } => input.push(
                    mrc_wire_provider::turn::provider_result(id, output),
                ),
            }
        }
        let mut v = json!({"model":settings.model,"input":input,"instructions":settings.instructions,
            "reasoning":{"effort":settings.reasoning_effort,"context":settings.reasoning_context},
            "store":false,"stream":true,"parallel_tool_calls":settings.parallel_tool_calls,
            "context_management":[{"type":"compaction","compact_threshold":self.compact_threshold}],
            "include":["reasoning.encrypted_content"]});
        // Responses represents disabled summaries as null, not the string "none".
        v["reasoning"]["summary"] = match settings.reasoning_summary {
            ReasoningSummary::None => Value::Null,
            _ => json!(settings.reasoning_summary),
        };
        if let Some(mode) = &settings.reasoning_mode {
            v["reasoning"]["mode"] = json!(mode);
        }
        if let Some(verbosity) = &settings.text_verbosity {
            v["text"]["verbosity"] = json!(verbosity);
        }
        if let Some(format) = &settings.output_format {
            v["text"]["format"] = json!(format);
        }
        if let Some(choice) = &settings.tool_choice {
            v["tool_choice"] = match choice {
                ToolChoice::Mode(mode) => json!(mode),
                ToolChoice::Function { function } => json!({"type":"function","name":function}),
                ToolChoice::Allowed { allowed } => json!({
                    "type":"allowed_tools", "mode":allowed.mode,
                    "tools":allowed.tools.iter().map(|name| json!({"type":"function","name":name})).collect::<Vec<_>>()
                }),
            };
        }
        if let Some(tokens) = settings.max_output_tokens {
            v["max_output_tokens"] = json!(tokens);
        }
        if !tools.is_empty() {
            v["tools"] = mrc_wire_provider::turn::provider_tools(tools);
        }
        v
    }
}
// Observed live: this route can omit Content-Type while returning valid SSE.
// Absence is not completion evidence: strict framing + terminal-event validation still applies.
fn stream_content_type(header: Option<&reqwest::header::HeaderValue>) -> bool {
    header.is_none_or(|h| {
        h.to_str().ok().is_some_and(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("text/event-stream")
        })
    })
}
fn check_http(status: reqwest::StatusCode) -> Result<(), Failure> {
    if status.is_success() {
        Ok(())
    } else {
        Err(Failure::new(match status.as_u16() {
            401 | 403 => "provider_access_denied",
            429 => "provider_rate_or_usage_limit",
            400 => "provider_request_rejected",
            _ => "provider_http_failure",
        }))
    }
}
fn retry_delay(attempt: usize, retry_after: Option<Duration>) -> Duration {
    let backoff = Duration::from_secs((1_u64 << (attempt - 1).min(5)).min(30));
    backoff.max(retry_after.unwrap_or_default()) + Duration::from_millis((uuid::Uuid::new_v4().as_u128() % 251) as u64)
}
fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() { return Some(Duration::from_secs(seconds)); }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(date.duration_since(std::time::SystemTime::now()).unwrap_or_default())
}
fn retryable_http(failure: &Failure) -> bool {
    let Some(error) = &failure.provider_error else { return false; };
    let status = error.get("http_status").and_then(Value::as_u64);
    if status == Some(429) {
        let code = error.pointer("/body/error/code").and_then(Value::as_str);
        let kind = error.pointer("/body/error/type").and_then(Value::as_str);
        return ![code, kind].into_iter().flatten().any(|code|
            matches!(code, "insufficient_quota" | "usage_limit_reached" | "billing_hard_limit_reached"));
    }
    matches!(status, Some(408 | 500 | 502 | 503 | 504))
}
// Accept these two provider representations once, here at the transport boundary.
// Unknown progress and conflicting representations cannot grant retry permission.
struct Rejection<'a> { code: &'a str, veto: bool, retry_after: Option<Duration> }
fn parse_rejection(event: &Value) -> Result<Rejection<'_>, &'static str> {
    if event.get("type").and_then(Value::as_str) != Some("error") { return Err("not_an_error_event"); }
    let body = match event.get("error") {
        Some(body) if body.is_object() => {
            for field in ["code", "message", "headers"] {
                if let Some(flat) = event.get(field)
                    && body.get(field) != Some(flat) { return Err("conflicting_rejection_fields"); }
            }
            body
        },
        Some(_) => return Err("rejection_not_an_object"),
        None => event,
    };
    let code = body.get("code").and_then(Value::as_str).ok_or("rejection_code_invalid")?;
    if body.get("message").is_some_and(|v| !v.is_string()) { return Err("rejection_message_invalid"); }
    if body != event && body.get("type").is_some_and(|v| !v.is_string()) { return Err("rejection_type_invalid"); }
    let mut veto = false;
    let mut retry_after = None;
    if let Some(headers) = body.get("headers") {
        let mut names = std::collections::HashSet::new();
        for (name, value) in headers.as_object().ok_or("stream_headers_invalid")? {
            let name = name.to_ascii_lowercase();
            if !names.insert(name.clone()) { return Err("duplicate_stream_header"); }
            let value = value.as_str().ok_or("stream_header_value_invalid")?;
            match name.as_str() {
                "x-retry-metadata" => {
                    // This is a local conservative policy, not a quota diagnosis.
                    if value != "NO_MORE_RETRY" { return Err("stream_retry_metadata_invalid"); }
                    veto = true;
                },
                "retry-after" => retry_after = Some(parse_retry_after(value).ok_or("stream_retry_after_invalid")?),
                _ => (),
            }
        }
    }
    Ok(Rejection { code, veto, retry_after })
}
#[cfg(test)]
fn stream_rejection<'a>(failure: &Failure, events: &'a [Value]) -> Option<Rejection<'a>> {
    if failure.code != "provider_stream_error" { return None; }
    let (last, prefix) = events.split_last()?;
    for event in prefix {
        if !matches!(evidence::classify(event), evidence::EventClass::EmptyLifecycle | evidence::EventClass::Metadata | evidence::EventClass::Keepalive) {
            return None;
        }
    }
    parse_rejection(last).ok()
}
#[cfg(test)]
fn retryable_stream_rejection(failure: &Failure, events: &[Value]) -> bool {
    stream_rejection(failure, events).is_some_and(|r|
        !r.veto && matches!(r.code, "server_is_overloaded" | "rate_limit_exceeded"))
}

impl OpenAi {
    /// One authenticated request. Ok means explicit provider completion, not run completion.
    pub async fn turn(
        &mut self,
        request: &Request,
        cancel: &CancellationToken,
        observer: &mut impl crate::observation::Observer,
    ) -> Result<Turn, Failure> {
        self.turn_with_text(request, cancel, observer, None).await
    }
    /// Same terminal semantics as turn; public text updates are provisional.
    pub async fn turn_streaming(
        &mut self,
        request: &Request,
        cancel: &CancellationToken,
        observer: &mut impl crate::observation::Observer,
        sink: &mut impl crate::text::TextSink,
    ) -> Result<Turn, Failure> {
        self.turn_with_text(request, cancel, observer, Some(sink)).await
    }
    async fn turn_with_text(
        &mut self,
        request: &Request,
        cancel: &CancellationToken,
        observer: &mut impl crate::observation::Observer,
        mut sink: Option<&mut dyn crate::text::TextSink>,
    ) -> Result<Turn, Failure> {
        if cancel.is_cancelled() {
            return Err(Failure::new("cancelled"));
        }
        if self.compact_threshold < mrc_wire_provider::turn::MIN_COMPACT_THRESHOLD {
            return Err(Failure::new("input_invalid"));
        }
        let summaries = !matches!(request.settings.reasoning_summary, ReasoningSummary::None);
        let prepared = request;
        let request = self.request(&prepared.context, &prepared.settings, &prepared.tools);
        let invocation = prepared.origin.map(|origin| origin.invocation);
        let body = serde_json::to_vec(&request).expect("prepared provider request serializes");
        let body_parts=Some(request_body_parts(&request,body.len()));
        let size = |key: &str| request.get(key).map(|v| serde_json::to_vec(v).expect("JSON serializes").len());
        let stats = json!({"unit":"serialized_utf8_bytes","request_bytes":body.len(),
            "input_bytes":size("input"),"tools_bytes":size("tools"),"instructions_bytes":size("instructions"),
            "compact_threshold":self.compact_threshold,
            "invocation":invocation,"body_parts":body_parts,"usage":null});
        observer.emit(crate::observation::Event::RequestStats { stats: &stats });
        let url = "https://api.openai.com/v1/responses";
        let url = self.response_url.as_deref().unwrap_or(url);
        let mut evidence=AttemptEvidence::default();
        let request_fingerprint=evidence::digest(&body);
        let endpoint=reqwest::Url::parse(url).ok().map(|url|json!({"scheme":url.scheme(),"host":url.host_str(),"port":url.port_or_known_default()}));
        let dispatch_context=json!({"adapter":"openai_responses","implementation_version":env!("CARGO_PKG_VERSION"),
            "provider_sources_sha256":env!("MRC_TURN_PROVIDER_SOURCES_SHA256"),
            "provider_source_paths":env!("MRC_TURN_PROVIDER_SOURCE_PATHS"),
            "endpoint":endpoint,"endpoint_sha256":evidence::digest(url.as_bytes()),
            "request_sha256":request_fingerprint,"stats":stats,"model":request["model"],
            "reasoning":request["reasoning"],"max_output_tokens":request["max_output_tokens"],
            "parallel_tool_calls":request["parallel_tool_calls"],"tool_choice":request["tool_choice"],
            "text_verbosity":request.pointer("/text/verbosity"),"store":request["store"],
            "invocation":invocation,"body_parts":body_parts,
            "input_items":request["input"].as_array().map(Vec::len),
            "tools_sha256":request.get("tools").map(|v|evidence::digest(&serde_json::to_vec(v).expect("JSON serializes"))),
            "format_sha256":request.pointer("/text/format").map(|v|evidence::digest(&serde_json::to_vec(v).expect("JSON serializes"))),
            "format_type":request.pointer("/text/format/type"),"stream":request["stream"]});
        // Keep observed attempt context outside the future that timeout or
        // cancellation drops. Live HTTP events alone are not archived evidence.
        let mut attempt: usize = 0;
        let mut response_facts = serde_json::Map::new();
        let mut attempt_report = None;
        // Interruption of an exchange is different from interruption of a wait
        // after a known rejection. Keep earlier uncertainty across retry waits;
        // sleeping by itself is not evidence that an attempt settled.
        let mut in_flight = false;
        let mut earlier_uncertainty = false;
        // Auth cleanup is awaited on interruption; the provider attempt remains unsent.
        let credential_cancel = cancel.child_token();
        let renewing = std::sync::atomic::AtomicBool::new(false);
        let deadline = (self.timeout != Duration::ZERO).then(|| tokio::time::Instant::now() + self.timeout);
        let mut evidence_bearer = zeroize::Zeroizing::new(self.credentials.bearer().to_owned());
        let operation = async {
            let mut retries = 0usize;
            loop {
                if credential_cancel.is_cancelled() { return Err(Failure::new("cancelled")); }
                if deadline.is_some_and(|end|tokio::time::Instant::now()>=end) { return Err(Failure::new("provider_timeout")); }
                let old_expiry = self.credentials.expires_at();
                renewing.store(matches!(self.credentials.recheck_expiry(),Err(failure) if failure.code=="credentials_expired") && self.credential_source.is_some(), std::sync::atomic::Ordering::SeqCst);
                let renewal = renew_expired(&mut self.credentials, self.credential_source.as_ref(), &credential_cancel, &self.reporting).await;
                renewing.store(false, std::sync::atomic::Ordering::SeqCst);
                if let Err(mut failure)=renewal {
                    evidence.attach(&mut failure,&evidence_bearer)?;
                    failure.facts.insert("prepared_request".into(),dispatch_context.clone());
                    failure.facts.insert("retry_decision".into(),json!({"version":1,"action":"stop","reason":if self.credential_source.is_some(){"credential_acquisition_failed_before_dispatch"}else{"credentials_expired_before_dispatch"},
                        "next_attempt":attempt.saturating_add(1),"dispatch_started":false}));
                    failure.uncertain |= earlier_uncertainty;
                    failure.report_id=attempt_report.clone();
                    report_failure(&self.reporting,&mut failure,&evidence_bearer,Some(attempt))?;
                    return Err(failure);
                }
                if credential_cancel.is_cancelled() { return Err(Failure::new("cancelled")); }
                if deadline.is_some_and(|end|tokio::time::Instant::now()>=end) { return Err(Failure::new("provider_timeout")); }
                if matches!(renewal, Ok(true)) {
                    let mut header=self.reporting.header(protocol::report::Level::Warning,protocol::report::Disposition::Observation,
                        "credentials_renewed","Expired credential reacquired before provider dispatch",
                        json!({"next_attempt":retries.saturating_add(1),"dispatch_started":false,
                            "previous_expires_at":old_expiry,"expires_at":self.credentials.expires_at(),
                            "request_sha256":request_fingerprint}).as_object().unwrap().clone())
                        .map_err(|_|Failure::uncertain("output_delivery_failed"))?;
                    header.related=attempt_report.as_ref().map(|id|vec![id.clone()]);
                    attempt_report=Some(self.reporting.emit(header).map_err(|_|Failure::uncertain("output_delivery_failed"))?.id().into());
                }
                attempt = retries.saturating_add(1);
                response_facts.clear();
                let preceding_report=attempt_report.take();
                evidence_bearer = zeroize::Zeroizing::new(self.credentials.bearer().to_owned());
                evidence.begin(json!({"request":dispatch_context,"attempt":attempt,"attempt_id":uuid::Uuid::new_v4().to_string(),
                    "started_unix_ms":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d|d.as_millis().to_string())}));
                evidence.replay_strings = request["input"].as_array().into_iter().flatten()
                    .filter_map(|item|item["encrypted_content"].as_str()).filter(|s|!s.is_empty())
                    .map(str::to_owned).collect();
                let dispatch=mrc_wire_provider::turn::Dispatch{
                    invocation, body_parts: body_parts.clone(),
                    attempt,model:request["model"].as_str().unwrap_or_default().into(),
                    reasoning_effort:effective_effort(&request).map(str::to_owned),
                    output_format:request["text"]["format"]["type"].as_str().map(str::to_owned),
                    request_bytes:body.len(),
                };
                in_flight = true;
                if attempt>1 {
                    attempt_report=Some(report_recovery(&self.reporting,"retry_dispatched",&evidence,preceding_report.as_deref(),self.credentials.bearer())?);
                }
                observer.emit(crate::observation::Event::Dispatch{dispatch:&dispatch});
                let sent = self.client.post(url)
                    .bearer_auth(self.credentials.bearer())
                    .header(reqwest::header::CONTENT_TYPE,"application/json").body(body.clone()).send().await;
                let (failure, decision) = match sent {
                    Ok(mut response) => {
                        response_facts = json!({
                            "http_status":response.status().as_u16(),
                            "headers":response_headers(response.headers(),self.credentials.bearer()),
                            "excluded_headers":["authorization","proxy-authorization","cookie","set-cookie"],
                            "representation":"known credential bytes redacted"
                        }).as_object().unwrap().clone();
                        observer.emit(crate::observation::Event::Http{status:response.status().as_u16(),headers:response_headers(response.headers(),self.credentials.bearer())});
                        let http_success = response.status().is_success();
                        let mut retry_after: Option<Duration> = None;
                        let mut invalid_retry_after = false;
                        for header in response.headers().get_all(reqwest::header::RETRY_AFTER) {
                            match header.to_str().ok().and_then(parse_retry_after) {
                                Some(delay) => retry_after = Some(retry_after.unwrap_or_default().max(delay)),
                                None => invalid_retry_after = true,
                            }
                        }
                        let outer_veto = response.headers().get("x-retry-metadata")
                            .is_some_and(|h| h == "NO_MORE_RETRY");
                        evidence.phase="reading_response";
                        let result = match &mut sink {
                            Some(sink) => consume_response(&mut response, observer, &mut evidence,
                                self.credentials.bearer(), Some(&mut **sink), summaries, &self.reporting, &mut attempt_report).await,
                            None => consume_response(&mut response, observer, &mut evidence,
                                self.credentials.bearer(), None, summaries, &self.reporting, &mut attempt_report).await,
                        };
                        let mut failure = match result { Ok(turn) => {
                            evidence.phase="response_completed";
                            if attempt>1 {report_recovery(&self.reporting,"retry_completed",&evidence,attempt_report.as_deref(),self.credentials.bearer())?;}
                            return Ok(turn)
                        }, Err(failure) => failure };
                        evidence.phase="response_failed";
                        failure.facts.extend(response_facts.clone());
                        evidence.attach(&mut failure,self.credentials.bearer())?;
                        let decision=RetryDecision::response(&failure,&evidence,http_success,retry_after,invalid_retry_after,outer_veto,attempt);
                        failure.facts.insert("retry_decision".into(),decision.facts.clone());
                        if decision.withheld {failure.code="provider_retry_withheld";}
                        if failure.report_id.is_none(){failure.report_id=attempt_report.clone();}
                        report_failure(&self.reporting,&mut failure,self.credentials.bearer(),Some(attempt))?;
                        attempt_report = failure.report_id.clone();
                        if let Some(report_id)=&failure.report_id{observer.emit(crate::observation::Event::Error{report_id,code:failure.code});}
                        if decision.delay.is_none(){return Err(failure);}
                        (failure, decision)
                    }
                    Err(error) => {
                        // Only connection establishment failures are safe to repeat.
                        // An error after submission may have an unknown remote outcome.
                        let mut failure = Failure::uncertain("provider_transport_failed");
                        let connect=error.is_connect();failure.facts.extend(mrc_reporting::native_facts(&error.without_url()));
                        evidence.phase="transport_failed";
                        evidence.attach(&mut failure,self.credentials.bearer())?;
                        let decision=RetryDecision::transport(connect,attempt);
                        failure.facts.insert("retry_decision".into(),decision.facts.clone());
                        failure.report_id=attempt_report.clone();
                        report_failure(&self.reporting,&mut failure,self.credentials.bearer(),Some(attempt))?;
                        attempt_report = failure.report_id.clone();
                        if !connect { return Err(failure); }
                        (failure, decision)
                    }
                };
                earlier_uncertainty |= failure.uncertain || failure.provider_error.as_ref()
                    .is_some_and(|error| error["body_read_failed"] == true);
                in_flight = false;
                evidence.phase="retry_wait";
                // The counter is diagnostic, not a work-lifetime budget.
                retries = retries.saturating_add(1);
                let delay = decision.delay.expect("only scheduled retries reach wait");
                observer.emit(crate::observation::Event::Retry {
                    attempt: retries, delay_seconds: delay.as_secs(), reason:failure.code,
                    provider_delay_seconds: decision.provider_delay.map(|d| d.as_secs()), report_id: failure.report_id.as_deref(),
                });
                // Timer implementations cannot represent every valid Retry-After.
                // Split long waits, without capping or shortening the total delay.
                // The enclosing select keeps the entire wait cancellable.
                let mut remaining = delay;
                while !remaining.is_zero() {
                    let chunk = remaining.min(Duration::from_secs(24 * 60 * 60));
                    tokio::time::sleep(chunk).await;
                    remaining -= chunk;
                }
            }
        };
        let (mut outcome, interrupted) = {
            tokio::pin!(operation);
            tokio::select! { biased;
                r=&mut operation=>{
                    let interrupted=r.as_ref().is_err_and(|failure|matches!(failure.code,"cancelled"|"provider_timeout"));
                    (r, interrupted)
                },
                _=cancel.cancelled()=>{
                    credential_cancel.cancel();
                    if renewing.load(std::sync::atomic::Ordering::SeqCst) { let _=operation.await; }
                    (Err(Failure::new("cancelled")), true)
                },
                _=async { if let Some(end)=deadline { tokio::time::sleep_until(end).await } else { std::future::pending::<()>().await } }=>{
                    credential_cancel.cancel();
                    if renewing.load(std::sync::atomic::Ordering::SeqCst) { let _=operation.await; }
                    (Err(Failure::new("provider_timeout")), true)
                }
            }
        };
        if interrupted {
            let failure = outcome.as_mut().unwrap_err();
            failure.uncertain |= in_flight || earlier_uncertainty;
            failure.facts.extend(response_facts);
            evidence.attach(failure,&evidence_bearer)?;
            failure.facts.insert("retry_decision".into(),json!({"version":1,"action":"interrupted",
                "reason":failure.code,"exchange_in_flight":in_flight,"earlier_uncertainty":earlier_uncertainty,
                "next_attempt":attempt.saturating_add(1),"dispatch_started":in_flight}));
            failure.facts.insert("provider_phase".into(), json!(if in_flight { "in_flight" }
                else if attempt == 0 { "before_dispatch" } else { "retry_wait" }));
            failure.report_id = failure.report_id.take().or(attempt_report);
            // A received HTTP rejection and an interrupted read are related
            // observations, not proof that either caused the other. Only an
            // in-flight read is dropped; a retry wait leaves completed evidence
            // complete. Do not invent EOF for an interrupted attachment.
            report_failure(&self.reporting,failure,&evidence_bearer,
                if attempt == 0 { None } else { Some(attempt) })?;
        }
        // Raw events are live observations, not a second copy of canonical replay.
        // Failing units are retained in the owner report before this boundary.
        outcome
    }
    /// Serializable terminal envelope, including explicit failed/cancelled status.
    pub async fn run(
        &mut self,
        request: &Request,
        cancel: &CancellationToken,
        observer: &mut impl crate::observation::Observer,
    ) -> Outcome {
        Outcome::from_result(self.turn(request, cancel, observer).await)
    }
}
async fn renew_expired(credentials:&mut Credentials,
    source:Option<&(mrc_wire_provider::auth::CredentialSource,protocol::TraceId,Vec<protocol::output::Target>)>,
    cancel:&CancellationToken, reporting:&mrc_reporting::Context)->Result<bool,Failure> {
    match credentials.recheck_expiry() {
        Ok(()) => return Ok(false),
        Err(failure) if failure.code != "credentials_expired" => return Err(failure),
        Err(expired) if source.is_none() => return Err(expired),
        Err(_) => (),
    }
    let (source,trace,targets)=source.expect("source checked above");
    let acquired=mrc_auth_client::obtain(source,*trace,targets,cancel,reporting).await.map_err(|native| {
        let mut failure=Failure::new(native.code);
        failure.uncertain=native.uncertain;
        // Native causes remain links, not copied credential products or stderr.
        if !native.links.causes.is_empty(){failure.facts.insert("credential_causes".into(),json!(native.links.causes));}
        if !native.links.dependencies.is_empty(){failure.facts.insert("credential_dependencies".into(),json!(native.links.dependencies));}
        failure
    })?;
    *credentials=acquired.normalize();
    credentials.recheck_expiry()?;
    Ok(true)
}
// Provider-controlled content is sanitized before observation, interpretation or
// retention. This is deliberately limited to the known request bearer; it does
// not guess other secrets in user/model content.
fn response_headers(headers:&reqwest::header::HeaderMap,bearer:&str)->Value {
    Value::Object(headers.keys().filter(|name|!matches!(name.as_str(),"authorization"|"proxy-authorization"|"cookie"|"set-cookie")).map(|name| {
        let values=headers.get_all(name).iter().map(|value| {
            let mut bytes=value.as_bytes().to_vec();scrub_bytes(&mut bytes,bearer);
            match std::str::from_utf8(&bytes) {Ok(text)=>json!(text),Err(_)=>json!({"bytes":bytes})}
        }).collect::<Vec<_>>();
        (if bearer.is_empty(){name.to_string()}else{name.as_str().replace(bearer,OMITTED_CREDENTIAL)},json!(values))
    }).collect())
}
const OMITTED_CREDENTIAL: &str = "[credential omitted]";
fn scrub(value: &mut Value, bearer: &str) {
    if bearer.is_empty() { return; }
    match value {
        Value::String(s) => *s = s.replace(bearer, OMITTED_CREDENTIAL),
        Value::Array(a) => for v in a { scrub(v, bearer); },
        Value::Object(o) => {
            // Responses embeds tool arguments as JSON text. Scrub that decoded
            // content too, without repairing malformed/duplicate-key arguments.
            if o.get("type").and_then(Value::as_str) == Some("function_call")
                && let Some(Value::String(raw)) = o.get_mut("arguments")
                && let Ok(mut arguments) = protocol::codec::decode_value(raw.as_bytes(), raw.len()) {
                let original = arguments.clone();
                scrub(&mut arguments, bearer);
                if arguments != original {
                    *raw = serde_json::to_string(&arguments).expect("owned JSON arguments");
                }
            }
            let old = std::mem::take(o);
            for (k, mut v) in old {
                scrub(&mut v, bearer);
                o.insert(k.replace(bearer, OMITTED_CREDENTIAL), v);
            }
        },
        _ => (),
    }
}
fn scrub_bytes(bytes:&mut Vec<u8>,bearer:&str) {
    if bearer.is_empty(){return;}
    let mut redactor=mrc_reporting::Redactor::new(vec![bearer.as_bytes().to_vec()]).expect("nonempty known secret");
    let mut safe=Vec::new();redactor.push(bytes,&mut safe).expect("Vec write");redactor.finish(&mut safe).expect("Vec write");*bytes=safe;
}
fn report_recovery(context:&mrc_reporting::Context,stage:&str,evidence:&AttemptEvidence,related:Option<&str>,bearer:&str)->Result<String,Failure>{
    let mut facts=json!({"stage":stage,"attempt_evidence":evidence.facts()});scrub(&mut facts,bearer);
    mrc_wire_provider::turn::omit_replay_payloads(&mut facts);
    let mut header=context.header(protocol::report::Level::Warning,protocol::report::Disposition::Observation,
        "provider_recovery","Provider recovery progress",facts.as_object().unwrap().clone()).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    header.related=related.map(|id|vec![id.to_owned()]);
    let report=context.emit(header).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    Ok(report.id().to_owned())
}
fn report_failure(context:&mrc_reporting::Context,failure:&mut Failure,bearer:&str,attempt:Option<usize>)->Result<(),Failure>{
    let mut facts=Value::Object(failure.facts.clone());
    if let Some(attempt)=attempt {facts["attempt"]=json!(attempt);}
    if let Some(error)=&failure.provider_error {facts["provider_error"]=error.clone();}
    if let Some(response)=&failure.provider_response {facts["failed_response"]=response.clone();}
    scrub(&mut facts,bearer);
    mrc_wire_provider::turn::omit_replay_payloads(&mut facts);
    if failure.uncertain {facts["effects_uncertain"]=json!(true);}
    let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,failure.code,"Provider attempt failed",facts.as_object().unwrap().clone()).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    header.related=failure.report_id.as_ref().map(|id|vec![id.clone()]);
    if let Some(causes)=failure.facts.get("credential_causes") {header.causes=serde_json::from_value(causes.clone()).ok();}
    if let Some(dependencies)=failure.facts.get("credential_dependencies") {header.dependencies=serde_json::from_value(dependencies.clone()).ok();}
    let report=context.emit(header).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    failure.report_id=Some(report.id().into());Ok(())
}
/// Retain protocol surprises even if a terminal response later succeeds. These
/// are nonterminal reports, not a second stream archive or a retry instruction.
fn report_stream_event(context:&mrc_reporting::Context,evidence:&AttemptEvidence,event:&Value,related:Option<&str>,bearer:&str)->Result<Option<String>,Failure>{
    // AttemptEvidence already counts recognized metadata, including on failure.
    if !matches!(evidence::classify(event), evidence::EventClass::ReplayBarrier("unrecognized_event")) {
        return Ok(None);
    }
    let mut facts=json!({"event":event,"attempt_evidence":evidence.facts(),
        "handling":{"action":"continue_stream","classification":"unknown_or_invalid_event","retry_eligibility":"blocked"},
        "representation":"known credential bytes redacted"});
    scrub(&mut facts,bearer);
    mrc_wire_provider::turn::omit_replay_payloads(&mut facts);
    let mut header=context.header(protocol::report::Level::Warning,protocol::report::Disposition::Observation,
        "provider_event_unrecognized","Provider stream event classified",facts.as_object().unwrap().clone()).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    header.related=related.map(|id|vec![id.to_owned()]);
    let report=context.emit(header).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
    Ok(Some(report.id().to_owned()))
}

async fn consume_response(
    response: &mut reqwest::Response,
    observer: &mut impl crate::observation::Observer,
    evidence:&mut AttemptEvidence,
    bearer: &str,
    sink: Option<&mut dyn crate::text::TextSink>,
    summaries: bool,
    reporting:&mrc_reporting::Context,
    attempt_report:&mut Option<String>,
) -> Result<Turn, Failure> {
    if let Err(mut failure) = check_http(response.status()) {
        // HTTP classification is unchanged. Retain only the bounded safe
        // projection, never unexamined response chunks.
        use std::io::Write;
        let mut http_facts=json!({"attempt_evidence":evidence.facts(),"http_status":response.status().as_u16(),"headers":response_headers(response.headers(),bearer),"excluded_headers":["authorization","proxy-authorization","cookie","set-cookie"],"representation":"bounded readable JSON projection; otherwise observed extent and SHA-256 only"});scrub(&mut http_facts,bearer);
        let mut header=reporting.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,failure.code,"Provider HTTP request failed",http_facts.as_object().unwrap().clone()).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
        header.related=attempt_report.as_ref().map(|id|vec![id.clone()]);
        let mut transformations=vec!["bounded_json_projection_or_extent_digest".into(),"opaque_provider_replay_omitted".into(),"known_credential_bytes_and_json_escape_redaction".into()];
        if !evidence.replay_strings.is_empty(){transformations.push("known_provider_replay_redaction".into());}
        header.attachments=Some(vec![protocol::report::Attachment{name:"response_body".into(),source:"http.response.body".into(),media_type:"application/json".into(),representation:protocol::report::Representation::SerializedFacts,transformations:Some(transformations)}]);
        let mut report=reporting.emit(header).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
        failure.report_id=Some(report.id().into());
        *attempt_report=failure.report_id.clone();
        let mut attachment=report.attachment("response_body").map_err(|_|Failure::uncertain("output_delivery_failed"))?;
        // Do not publish chunks: a newly received ciphertext is not among the
        // outgoing request's redaction secrets, and can straddle transport chunks.
        use sha2::{Digest, Sha256};
        let mut digest=Sha256::new();
        let mut source_bytes=0u64;
        const MAX_ERROR_BODY_BYTES: usize = 65_536;
        let mut body = Vec::new();
        let mut truncated = false;
        let mut read_failed = false;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    source_bytes+=chunk.len() as u64;
                    evidence.response_bytes=source_bytes;
                    digest.update(&chunk);
                    let remaining = MAX_ERROR_BODY_BYTES - body.len();
                    body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                    if chunk.len() > remaining {
                        truncated = true;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    read_failed = true;
                    let mut read_failure=Failure::uncertain("provider_stream_interrupted");
                    read_failure.facts.extend(mrc_reporting::native_facts(&error.without_url()));
                    read_failure.report_id=failure.report_id.clone();
                    report_failure(reporting,&mut read_failure,bearer,None)?;
                    // The returned failure keeps its HTTP classification, while
                    // its report links both the body-read failure and HTTP evidence.
                    failure.report_id=read_failure.report_id;
                    *attempt_report=failure.report_id.clone();
                    break;
                }
            }
        }
        let parsed=if !truncated && !read_failed {serde_json::from_slice::<Value>(&body).ok()}else{None};
        let body_omitted=parsed.is_none();
        let representation=if parsed.is_some(){"readable_json_projection"}else{"extent_and_sha256_only"};
        let source_sha256=format!("{:x}",digest.finalize());
        let mut body=parsed.unwrap_or_else(||json!({"source_bytes":source_bytes,"source_sha256":source_sha256,
            "omitted":"HTTP body was non-JSON, oversized or incompletely read; no raw prefix retained"}));
        let original = body.clone();
        // Remove structural replay fields before string/key redaction can
        // change their names. Only this safe projection may reach Reporting.
        mrc_wire_provider::turn::omit_replay_payloads(&mut body);
        scrub(&mut body, bearer);
        for opaque in &evidence.replay_strings {scrub(&mut body,opaque);}
        let retained=json!({"representation":representation,"body":body,"source_bytes":source_bytes,
            "source_sha256":source_sha256,"body_truncated":truncated,"body_read_failed":read_failed});
        serde_json::to_writer(&mut attachment,&retained).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
        attachment.flush().map_err(|_|Failure::uncertain("output_delivery_failed"))?;
        attachment.finish(!read_failed,if read_failed {protocol::report::EndedBy::ReadFailure}else{protocol::report::EndedBy::Eof},Some(source_bytes)).map_err(|_|Failure::uncertain("output_delivery_failed"))?;
        let mut request_id = response.headers().get("x-request-id").and_then(|h| h.to_str().ok()).map(str::to_owned);
        let id_redacted = request_id.as_ref().is_some_and(|id| !bearer.is_empty() && id.contains(bearer));
        if !bearer.is_empty() && let Some(id) = &mut request_id { *id=id.replace(bearer, OMITTED_CREDENTIAL); }
        failure.provider_error = Some(json!({"http_status":response.status().as_u16(),
            "body":body,"body_truncated":truncated,"body_read_failed":read_failed,
            "representation":representation,"source_bytes":source_bytes,"source_sha256":source_sha256,
            "source_redacted":body_omitted || original!=body || id_redacted,"request_id":request_id}));
        return Err(failure);
    }
    if !stream_content_type(response.headers().get(reqwest::header::CONTENT_TYPE)) {
        return Err(Failure::uncertain("provider_content_type_invalid"));
    }
    let mut text_decoder = crate::text::Decoder::default();
    let mut text = sink.map(|sink| crate::text::SafeText::new(sink, bearer));
    let mut state = StreamState::default();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error|{let mut f=Failure::uncertain("provider_stream_interrupted");f.facts.extend(mrc_reporting::native_facts(&error.without_url()));f})?
    {
        evidence.response_bytes=evidence.response_bytes.saturating_add(chunk.len() as u64);
        for mut event in evidence.stream.feed(&chunk)? {
            // Reconcile original public text before per-event scrubbing changes
            // snapshot/delta prefixes. SafeText redacts every resulting update.
            let updates = if text.is_some() { text_decoder.updates(&event, summaries) } else { Ok(Vec::new()) };
            scrub(&mut event, bearer);
            evidence.observe(&event);
            if let Some(id)=report_stream_event(reporting,evidence,&event,attempt_report.as_deref(),bearer)? {
                *attempt_report=Some(id);
            }
            let updates = match updates {
                Ok(updates) => updates,
                Err(failure) if failure.code == "response_limit" && text.as_ref().is_some_and(|text| !text.required_delivery()) => {
                    // Match optional socket text's existing loss policy. Release
                    // reconciliation/redaction buffers, but keep required work.
                    text = None;
                    text_decoder = crate::text::Decoder::default();
                    Vec::new()
                }
                Err(mut failure) => {
                    if event["type"] == "response.completed" {
                        failure.provider_response = event.get("response").filter(|v| v.is_object()).cloned();
                    }
                    return Err(failure);
                }
            };
            if let Some(text) = &mut text {
                for delta in updates { text.emit(delta)?; }
            }
            if let Some(mut turn) = accept_observed(&mut state, event, observer)? {
                if let Some(text) = &mut text { text.finish()?; }
                // Text can be assembled across several completed content items.
                turn.text = turn.text.replace(bearer, OMITTED_CREDENTIAL);
                return Ok(turn);
            }
        }
    }
    Err(Failure::uncertain("provider_stream_incomplete"))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Replay,
        observation::{Event, Ignore, Observer},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    #[derive(Default)]
    struct Capture(Vec<Value>);
    impl Observer for Capture {
        fn emit(&mut self, e: Event<'_>) {
            self.0.push(match e {
                Event::Dispatch { .. } | Event::RequestStats { .. } => return,
                Event::Stream { object } => json!({"event":"provider_stream","object":object}),
                Event::FinalResponse { response, .. } => json!({"event":"provider_response","response":response}),
                Event::Error {report_id,code} => json!({"event":"provider_error","report_id":report_id,"code":code}),
                Event::Http {status,headers} => json!({"event":"provider_http","status":status,"headers":headers}),
                Event::Retry { attempt, delay_seconds, reason, provider_delay_seconds, report_id } => json!({"event":"provider_retry","attempt":attempt,"delay_seconds":delay_seconds,"reason":reason,"provider_delay_seconds":provider_delay_seconds,"report_id":report_id}),
            });
        }
    }
    pub(super) fn request() -> Request {
        Request {
            origin: None,
            context: vec![Entry::Message {
                message: Message {
                    role: Role::User,
                    content: "hi".into(),
                },
            }],
            settings: Settings {
                model: "fixture".into(),
                instructions: "".into(),
                reasoning_effort: Effort::Low,
                reasoning_summary: ReasoningSummary::None,
                reasoning_context: ReasoningContext::CurrentTurn,
                reasoning_mode: None,
                text_verbosity: None,
                output_format: None,
                tool_choice: None, parallel_tool_calls: true,
                max_output_tokens: None,
            },
            tools: vec![],
        }
    }
    #[test]
    fn body_accounting_is_exact_for_escaped_unicode_and_expanded_continuations() {
        let provider = OpenAi::new(credentials(), Duration::from_secs(1)).unwrap();
        let mut r = request();
        r.settings.instructions = "policy \"quoted\" é\n".into();
        r.settings.output_format = Some(serde_json::from_value(json!({"type":"json_schema","name":"answer","strict":true,"schema":{"type":"object"}})).unwrap());
        // A continuation expands into multiple provider items. Origin is an entry boundary.
        r.context.push(Entry::Continuation { continuation: serde_json::from_value(json!({
            "provider":"openai_responses","version":1,"output":[
                {"type":"reasoning","id":"r1","summary":[],"encrypted_content":"opaque"},
                {"type":"function_call","status":"completed","id":"fc1","call_id":"c1","name":"read","arguments":"{}"}
            ]
        })).unwrap() });
        r.context.push(Entry::ToolResult { id:"c1".into(), output:json!({"text":"é\n\"quoted\""}) });
        let body = provider.request(&r.context, &r.settings, &r.tools);
        let size = serde_json::to_vec(&body).unwrap().len();
        let mrc_wire_provider::turn::RequestBodyParts::Fields{fields,object_syntax_bytes}=request_body_parts(&body,size) else {panic!("native fields")};
        assert_eq!(fields.values().sum::<usize>()+object_syntax_bytes,size);
        assert_eq!(fields["input"],serde_json::to_vec(&body["input"]).unwrap().len());
    }
    #[test]
    fn automatic_compaction_and_effort_updates_keep_the_original_request_prefix() {
        let mut provider = OpenAi::new(credentials(), Duration::from_secs(1)).unwrap();
        let mut r = request();
        let initial = provider.request(&r.context, &r.settings, &r.tools);
        assert_eq!(initial["context_management"], json!([{"type":"compaction","compact_threshold":100_000}]));
        assert_eq!(effective_effort(&initial), Some("low"));
        provider.select_compact_threshold(16_384);
        let checkpoint = json!({"version":1,"provider":"openai_responses","output":[
            {"type":"compaction","id":"cp_1","encrypted_content":"opaque"},
            {"type":"configuration_update","reasoning":{"effort":"medium"}}
        ]});
        let change = mrc_wire_provider::turn::effort_update(&Effort::High);
        for item in [&checkpoint, &change] {
            r.context.push(Entry::Continuation {
                continuation: serde_json::from_value(item.clone()).unwrap()
            });
        }
        let wire = provider.request(&r.context, &r.settings, &r.tools);
        assert_eq!(wire["context_management"], json!([{"type":"compaction","compact_threshold":16_384}]));
        assert_eq!(wire["reasoning"], initial["reasoning"]);
        assert_eq!(wire["input"], json!([initial["input"][0], checkpoint["output"][0],
            checkpoint["output"][1], change["output"][0]]));
        assert_eq!(effective_effort(&wire), Some("high"));
    }

    #[test]
    fn multiple_tool_calls_default_on_and_can_be_disabled() {
        let provider = OpenAi::new(credentials(), Duration::from_secs(1)).unwrap();
        let original = request();
        let mut value = serde_json::to_value(&original.settings).unwrap();
        value.as_object_mut().unwrap().remove("parallel_tool_calls");
        let defaults: Settings = serde_json::from_value(value.clone()).unwrap();
        assert!(defaults.parallel_tool_calls);
        assert_eq!(provider.request(&[], &defaults, &[])["parallel_tool_calls"], true);
        for enabled in [false, true] {
            value["parallel_tool_calls"] = json!(enabled);
            let settings: Settings = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(provider.request(&[], &settings, &[])["parallel_tool_calls"], enabled);
        }
        for invalid in [Value::Null, json!("true"), json!(1)] {
            value["parallel_tool_calls"] = invalid;
            assert!(serde_json::from_value::<Settings>(value.clone()).is_err());
        }
    }
    #[test]
    fn settings_mapping_and_fixed_policy_are_explicit() {
        let provider = OpenAi::new(credentials(), Duration::from_secs(1)).unwrap();
        let mut r = request();
        let wire = provider.request(&r.context, &r.settings, &r.tools);
        assert_eq!(wire["instructions"], "");
        assert_eq!(wire["reasoning"], json!({"effort":"low","summary":null,"context":"current_turn"}));
        for (field, value) in [("store", json!(false)), ("stream", json!(true)),
            ("parallel_tool_calls", json!(true))] {
            assert_eq!(wire[field], value, "{field}");
        }
        // The live Responses endpoint rejects background and truncation, including disabled values.
        for field in ["background", "truncation", "text", "tool_choice", "max_output_tokens"] {
            assert!(wire.get(field).is_none(), "{field}");
        }
        r.settings.instructions = "Be precise.".into();
        r.settings.text_verbosity = Some(TextVerbosity::High);
        r.settings.tool_choice = Some(ToolChoice::Mode(ToolChoiceMode::None));
        r.settings.max_output_tokens = Some(1234);
        for summary in [ReasoningSummary::Concise, ReasoningSummary::Detailed] {
            r.settings.reasoning_summary = summary;
            let wire = provider.request(&r.context, &r.settings, &r.tools);
            assert_eq!(wire["instructions"], "Be precise.");
            assert_eq!(wire["reasoning"]["summary"], json!(r.settings.reasoning_summary));
            assert_eq!(wire["text"], json!({"verbosity":"high"}));
            assert_eq!(wire["tool_choice"], "none");
            assert_eq!(wire["max_output_tokens"], 1234);
        }
    }
    #[test]
    fn output_format_is_native_and_composes_with_verbosity_without_touching_context() {
        use mrc_wire_provider::turn::OutputFormat;
        let provider = OpenAi::new(credentials(), Duration::from_secs(1)).unwrap();
        let mut r = request();
        let baseline = provider.request(&r.context, &r.settings, &r.tools);
        let schema = json!({"type":"unsupported-on-purpose","extension":{"nested":[1,2]}});
        r.settings.output_format = Some(OutputFormat::JsonSchema {
            name: "answer".into(), schema: schema.clone(), strict: true,
        });
        for verbosity in [None, Some(TextVerbosity::High)] {
            r.settings.text_verbosity = verbosity;
            let wire = provider.request(&r.context, &r.settings, &r.tools);
            assert_eq!(wire["text"]["format"], json!({"type":"json_schema","name":"answer","schema":schema,"strict":true}));
            assert_eq!(wire["input"], baseline["input"]);
            assert_eq!(wire["instructions"], baseline["instructions"]);
            assert_eq!(wire["text"].get("verbosity").is_some(), r.settings.text_verbosity.is_some());
        }
        r.settings.output_format = Some(OutputFormat::Text);
        let wire = provider.request(&r.context, &r.settings, &r.tools);
        assert_eq!(wire["text"]["format"], json!({"type":"text"}));
    }
    #[test]
    fn reasoning_context_and_optional_mode_map_without_fallback() {
        let provider = OpenAi::new(credentials(), Duration::from_secs(1)).unwrap();
        let mut r = request();
        assert!(provider.request(&r.context, &r.settings, &r.tools)["reasoning"].get("mode").is_none());
        for context in [ReasoningContext::CurrentTurn, ReasoningContext::AllTurns] {
            r.settings.reasoning_context = context;
            for mode in [ReasoningMode::Standard, ReasoningMode::Pro] {
                r.settings.reasoning_mode = Some(mode);
                let wire = provider.request(&r.context, &r.settings, &r.tools);
                assert_eq!(wire["reasoning"]["context"], json!(r.settings.reasoning_context));
                assert_eq!(wire["reasoning"]["mode"], json!(r.settings.reasoning_mode));
            }
        }
    }
    #[test]
    fn named_tool_choices_use_provider_wire_shapes_without_filtering_definitions() {
        let provider = OpenAi::new(credentials(), Duration::from_secs(1)).unwrap();
        let mut r = request();
        r.tools = ["read_file", "grep"].iter().map(|name| ToolDefinition {
            name: (*name).into(), description: "Fixture".into(), parameters: json!({"type":"object"}),
        }).collect();
        r.settings.tool_choice = Some(ToolChoice::Function { function: "read_file".into() });
        let wire = provider.request(&r.context, &r.settings, &r.tools);
        assert_eq!(wire["tool_choice"], json!({"type":"function","name":"read_file"}));
        for mode in [AllowedToolMode::Auto, AllowedToolMode::Required] {
            r.settings.tool_choice = Some(ToolChoice::Allowed {
                allowed: AllowedTools { mode, tools: vec!["grep".into()] },
            });
            let wire = provider.request(&r.context, &r.settings, &r.tools);
            let Some(ToolChoice::Allowed { allowed }) = &r.settings.tool_choice else { unreachable!() };
            assert_eq!(wire["tool_choice"], json!({"type":"allowed_tools","mode":allowed.mode,
                "tools":[{"type":"function","name":"grep"}]}));
            assert_eq!(wire["tools"][0]["name"], "mrc");
            assert_eq!(wire["tools"][0]["tools"].as_array().unwrap().len(), 2);
        }
    }
    pub(super) fn message(text: &str) -> Value {
        json!({"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":text,"annotations":[]}]})
    }
    pub(super) fn sse(v: Value) -> String {
        format!("data: {v}\n\n")
    }
    pub(super) fn complete(output: Vec<Value>) -> String {
        sse(
            json!({"type":"response.completed","response":{"status":"completed","output":output,"usage":{"input_tokens":8,"output_tokens":3,"total_tokens":11,"details":{"ignored":42}}}}),
        )
    }
    pub(super) fn credentials() -> Credentials {
        serde_json::from_value(json!({"access_token":"fixture-secret","expires_at":9999999999u64}))
            .unwrap()
    }
    pub(super) async fn fixture(
        responses: Vec<(String, &'static str, bool)>,
    ) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
        fixture_status(responses, "200 OK").await
    }
    async fn fixture_status(
        responses: Vec<(String, &'static str, bool)>,
        status: &'static str,
    ) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
        fixture_http(responses.into_iter().map(|(body, headers, stall)| (body, headers, stall, status)).collect()).await
    }
    pub(super) async fn fixture_http(
        responses: Vec<(String, &'static str, bool, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut requests = vec![];
            for (body, headers, stall, status) in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = vec![];
                let end = loop {
                    let mut b = [0; 1024];
                    let n = stream.read(&mut b).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&b[..n]);
                    if let Some(p) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p + 4;
                    }
                };
                let h = String::from_utf8_lossy(&bytes[..end]);
                assert!(
                    h.to_ascii_lowercase()
                        .contains("authorization: bearer fixture-secret")
                );
                let len: usize = h
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap();
                while bytes.len() < end + len {
                    let mut b = [0; 1024];
                    let n = stream.read(&mut b).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&b[..n]);
                }
                requests.push(serde_json::from_slice(&bytes[end..end + len]).unwrap());
                stream.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{body}",body.len()+if stall {100} else {0}).as_bytes()).await.unwrap();
                if stall {
                    // Incomplete response: the caller must drop its local exchange.
                    // Observe socket closure, not a claim of remote cancellation.
                    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut [0; 1]))
                        .await
                        .expect("local HTTP exchange did not close")
                        .unwrap();
                    assert_eq!(n, 0);
                }
            }
            requests
        });
        (url, task)
    }
    pub(super) fn provider(credentials: Credentials, url: String) -> OpenAi {
        let mut p = OpenAi::new(credentials, Duration::from_secs(2)).unwrap();
        p.response_url = Some(url);
        p
    }
    #[test]
    fn retry_defaults_backoff_and_classification() {
        assert_eq!((1..=7).map(|n| retry_delay(n, None).as_secs()).collect::<Vec<_>>(), [1, 2, 4, 8, 16, 30, 30]);
        assert_eq!(retry_delay(usize::MAX, None).as_secs(), 30);
        assert_eq!(retry_delay(1, Some(Duration::from_secs(45))).as_secs(), 45);
        assert_eq!(parse_retry_after("12"), Some(Duration::from_secs(12)));
        assert_eq!(parse_retry_after("Sun, 06 Nov 1994 08:49:37 GMT"), Some(Duration::ZERO));
        assert_eq!(parse_retry_after("invalid"), None);
        let rejection = json!({"type":"error","code":"server_is_overloaded"});
        let failure = Failure::new("provider_stream_error");
        assert!(retryable_stream_rejection(&failure, &[rejection.clone()]));
        assert!(!retryable_stream_rejection(&failure, &[json!({"type":"response.created"}), rejection]));
        for (status, code, retry) in [(400, "bad_request", false), (401, "unauthorized", false),
            (403, "forbidden", false), (429, "rate_limit_exceeded", true),
            (429, "insufficient_quota", false), (503, "server_is_overloaded", true), (502, "", true)] {
            let mut failure = Failure::new("provider_http_failure");
            failure.provider_error = Some(json!({"http_status":status,"body":{"error":{"code":code}}}));
            assert_eq!(retryable_http(&failure), retry, "{status} {code}");
        }
    }
    #[test]
    fn retry_progress_and_envelopes_are_explicit() {
        let failure = Failure::new("provider_stream_error");
        let lifecycle = json!({"type":"response.created","response":{"status":"in_progress","output":[]}});
        let nested = json!({"type":"error","error":{"code":"server_is_overloaded","type":"service_unavailable_error","message":"busy"}});
        assert!(retryable_stream_rejection(&failure, &[lifecycle.clone(), nested.clone()]));
        for progress in [json!({"type":"response.output_text.delta","delta":""}),
            json!({"type":"response.output_item.added","item":{"type":"reasoning"}}),
            json!({"type":"future.event"}), json!({"type":"response.in_progress","response":{"output":[{"type":"function_call"}]}}),
            json!({"type":"response.created"})] {
            assert!(!retryable_stream_rejection(&failure, &[progress, nested.clone()]));
        }
        for error in [json!({"type":"error","code":"rate_limit_exceeded","error":{"code":"server_is_overloaded"}}),
            json!({"type":"error","error":{"code":"server_is_overloaded","headers":{"x-retry-metadata":"NO_MORE_RETRY"}}}),
            json!({"type":"error","code":"server_is_overloaded","headers":{"x-retry-metadata":"unknown"}}),
            json!({"type":"error","error":{"code":42}})] {
            assert!(!retryable_stream_rejection(&failure, &[lifecycle.clone(), error]));
        }
        assert!(!retryable_stream_rejection(&Failure::uncertain("provider_stream_incomplete"), &[nested]));
    }
    #[tokio::test]
    async fn lifecycle_nested_rejection_retries_and_veto_is_explicit() {
        let prefix = sse(json!({"type":"response.created","response":{"output":[],"status":"in_progress"}}))
            + &sse(json!({"type":"response.in_progress","response":{"output":[],"status":"in_progress"}}));
        let rejection = json!({"type":"error","error":{"code":"server_is_overloaded","headers":{"Retry-After":"0"}}});
        let (url, task) = fixture(vec![(prefix.clone()+&sse(rejection.clone()), "", false), (complete(vec![message("ok")]), "", false)]).await;
        let mut p = provider(credentials(), url); p.timeout = Duration::from_secs(10);
        assert_eq!(p.run(&request(), &CancellationToken::new(), &mut Ignore).await.status, Status::Completed);
        let requests = task.await.unwrap(); assert_eq!(requests.len(), 2); assert_eq!(requests[0], requests[1]);
        let mut veto = rejection; veto["error"]["headers"]["x-retry-metadata"] = json!("NO_MORE_RETRY");
        let (url, task) = fixture(vec![(prefix+&sse(veto.clone()), "", false)]).await;
        let mut p = provider(credentials(), url);
        let outcome = p.run(&request(), &CancellationToken::new(), &mut Ignore).await;
        assert_eq!(outcome.error.unwrap().code, "provider_retry_withheld");
        assert_eq!(outcome.provider_error, Some(veto)); assert_eq!(task.await.unwrap().len(), 1);
    }
    #[tokio::test]
    async fn temporary_http_failure_retries_identical_request_then_completes() {
        let completed = sse(json!({"type":"response.completed","response":{"status":"completed","output":[message("ok")]}}));
        let (url, task) = fixture_http(vec![
            ("unavailable".into(), "Retry-After: 0\r\n", false, "503 Service Unavailable"),
            (sse(json!({"type":"error","code":"server_is_overloaded","message":"busy"})), "", false, "200 OK"),
            (completed, "", false, "200 OK"),
        ]).await;
        let mut p = provider(credentials(), url);
        p.timeout = Duration::from_secs(10);
        let mut capture = Capture::default();
        let out = p.run(&request(), &CancellationToken::new(), &mut capture).await;
        assert_eq!(out.status, Status::Completed);
        assert!(capture.0.iter().any(|e| e["event"] == "provider_retry" && e["attempt"] == 1 && e.get("limit").is_none()));
        let requests = task.await.unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|r| r == &requests[0]));
        assert!(out.provider_error.is_none());
    }
    #[tokio::test(start_paused = true)]
    async fn eligible_retries_continue_beyond_seven_then_complete() {
        let mut responses = (0..10).map(|n| if n % 2 == 0 {
            ("overloaded".into(), "", false, "503 Service Unavailable")
        } else {
            (sse(json!({"type":"error","error":{"code":"server_is_overloaded"}})), "", false, "200 OK")
        }).collect::<Vec<_>>();
        responses.push((complete(vec![message("ok")]), "", false, "200 OK"));
        let (url, task) = fixture_http(responses).await;
        let mut p = provider(credentials(), url);
        p.timeout = Duration::ZERO;
        let mut capture = Capture::default();
        let out = p.run(&request(), &CancellationToken::new(), &mut capture).await;
        assert_eq!(out.status, Status::Completed);
        assert!(out.error.is_none());
        assert!(out.provider_error.is_none());
        assert_eq!(capture.0.iter().filter(|e| e["event"] == "provider_retry")
            .map(|e|e["attempt"].as_u64().unwrap()).collect::<Vec<_>>(), (1..=10).collect::<Vec<_>>());
        let errors=capture.0.iter().filter(|e|e["event"]=="provider_error").collect::<Vec<_>>();
        assert_eq!(errors.len(),10);assert!(errors.iter().all(|e|e["report_id"].as_str().is_some_and(|id|protocol::correlation::TraceId::parse(id).is_ok())&&e.get("error").is_none()));
        let requests = task.await.unwrap();
        assert_eq!(requests.len(), 11);
        assert!(requests.iter().all(|r|r == &requests[0]));
    }
    #[tokio::test(start_paused = true)]
    async fn eligible_retries_beyond_seven_remain_cancellable() {
        struct CancelOnTenthRetry { cancel: CancellationToken, retries: usize }
        impl Observer for CancelOnTenthRetry {
            fn emit(&mut self, event: Event<'_>) {
                if let Event::Retry { attempt, .. } = event {
                    self.retries = attempt;
                    if attempt == 10 { self.cancel.cancel(); }
                }
            }
        }
        let (url, task) = fixture_status(vec![("overloaded".into(), "", false); 10],
            "503 Service Unavailable").await;
        let mut p = provider(credentials(), url);
        p.timeout = Duration::ZERO;
        let cancel = CancellationToken::new();
        let mut observer = CancelOnTenthRetry { cancel: cancel.clone(), retries: 0 };
        let out = p.run(&request(), &cancel, &mut observer).await;
        assert_eq!(observer.retries, 10);
        assert_eq!(out.status, Status::Cancelled);
        assert_eq!(out.settlement, None);
        assert_eq!(out.error.unwrap().code, "cancelled");
        assert_eq!(task.await.unwrap().len(), 10);
    }
    #[tokio::test]
    async fn provider_retry_wait_has_no_ceiling_and_remains_cancellable() {
        struct CancelOnRetry {
            cancel: CancellationToken,
            delay: Option<u64>,
            provider_delay: Option<u64>,
            report_id: Option<String>,
        }
        impl Observer for CancelOnRetry {
            fn emit(&mut self, event: Event<'_>) {
                if let Event::Retry { delay_seconds, provider_delay_seconds, report_id, .. } = event {
                    self.delay = Some(delay_seconds);
                    self.provider_delay = provider_delay_seconds;
                    self.report_id = report_id.map(str::to_owned);
                    self.cancel.cancel();
                }
            }
        }
        // Exercise HTTP headers and nested HTTP-200 stream guidance without
        // sleeping for minutes. Even a delay beyond Instant's range is accepted.
        for seconds in [306, 900, 901, 86401, u64::MAX] {
            for streamed in [false, true] {
                let (body, headers, status) = if streamed {
                    (sse(json!({"type":"error","error":{"code":"server_is_overloaded",
                        "message":"overloaded","headers":{"retry-after":seconds.to_string()}}})),
                        "", "200 OK")
                } else {
                    let header = match seconds {
                        306 => "Retry-After: 306\r\n",
                        900 => "Retry-After: 900\r\n",
                        901 => "Retry-After: 901\r\n",
                        86401 => "Retry-After: 86401\r\n",
                        _ => "Retry-After: 18446744073709551615\r\n",
                    };
                    ("overloaded".into(), header, "503 Service Unavailable")
                };
                let (url, task) = fixture_status(vec![(body, headers, false)], status).await;
                let mut p = provider(credentials(), url);
                let cancel = CancellationToken::new();
                let mut observer = CancelOnRetry { cancel: cancel.clone(), delay: None,
                    provider_delay: None, report_id: None };
                let out = p.run(&request(), &cancel, &mut observer).await;
                assert_eq!(observer.delay, Some(seconds));
                assert_eq!(observer.provider_delay, Some(seconds));
                assert!(observer.report_id.as_deref().is_some_and(|id| protocol::report::uuid(id).is_ok()));
                assert_eq!(out.status, Status::Cancelled);
                assert_eq!(out.settlement, None);
                assert_eq!(out.error.unwrap().code, "cancelled");
                assert_eq!(task.await.unwrap().len(), 1);
            }
        }
    }

    #[tokio::test]
    async fn provider_retry_wait_respects_explicit_deadline_and_invalid_guidance() {
        for streamed in [false, true] {
            let (body, headers, status) = if streamed {
                (sse(json!({"type":"error","error":{"code":"server_is_overloaded",
                    "message":"overloaded","headers":{"retry-after":"86401"}}})),
                    "", "200 OK")
            } else {
                ("overloaded".into(), "Retry-After: 86401\r\n", "503 Service Unavailable")
            };
            let (url, task) = fixture_status(vec![(body, headers, false)], status).await;
            let mut p = provider(credentials(), url);
            p.timeout = Duration::from_millis(100);
            let mut capture = Capture::default();
            let out = p.run(&request(), &CancellationToken::new(), &mut capture).await;
            assert!(capture.0.iter().any(|e| e["event"] == "provider_retry"
                && e["provider_delay_seconds"] == 86401));
            assert_eq!(out.status, Status::Limit);
            assert_eq!(out.settlement, None);
            assert_eq!(out.error.unwrap().code, "provider_timeout");
            assert_eq!(task.await.unwrap().len(), 1);
        }

        // Invalid guidance must never become a shorter wait.
        for header in ["Retry-After: invalid\r\n", "Retry-After: 18446744073709551616\r\n"] {
            let (url, task) = fixture_status(vec![("overloaded".into(), header, false)],
                "503 Service Unavailable").await;
            let mut p = provider(credentials(), url);
            let mut capture = Capture::default();
            let out = p.run(&request(), &CancellationToken::new(), &mut capture).await;
            assert_eq!(out.error.unwrap().code, "provider_retry_withheld");
            assert!(!capture.0.iter().any(|e| e["event"] == "provider_retry"));
            assert_eq!(task.await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn cancellation_interrupts_retry_backoff() {
        struct CancelOnRetry(CancellationToken);
        impl Observer for CancelOnRetry {
            fn emit(&mut self, event: Event<'_>) {
                if matches!(event, Event::Retry { .. }) { self.0.cancel(); }
            }
        }
        let (url, task) = fixture_status(vec![("overloaded".into(), "Retry-After: 120\r\n", false)], "503 Service Unavailable").await;
        let mut p = provider(credentials(), url);
        let cancel = CancellationToken::new();
        let started = std::time::Instant::now();
        let out = p.run(&request(), &cancel, &mut CancelOnRetry(cancel.clone())).await;
        assert_eq!(out.status, Status::Cancelled);
        assert_eq!(out.settlement, None);
        assert_eq!(out.error.unwrap().code, "cancelled");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(task.await.unwrap().len(), 1);

        // Connection failures are conservatively declared uncertain today.
        // Entering backoff must not silently clear that earlier declaration.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        drop(listener);
        let mut p = provider(credentials(), url);
        let cancel = CancellationToken::new();
        let failure = p.turn(&request(), &cancel, &mut CancelOnRetry(cancel.clone())).await.unwrap_err();
        assert_eq!(failure.code, "cancelled");
        assert_eq!(failure.facts["provider_phase"], "retry_wait");
        assert!(failure.uncertain);
        let out = Outcome::from_result(Err(failure));
        assert_eq!(out.status, Status::Failed);
        assert_eq!(out.settlement, Some(Settlement::Uncertain));
    }

    #[tokio::test]
    async fn cancellation_after_retry_dispatch_is_uncertain() {
        struct CancelOnSecondHttp { cancel: CancellationToken, responses: usize }
        impl Observer for CancelOnSecondHttp {
            fn emit(&mut self, event: Event<'_>) {
                if matches!(event, Event::Http { .. }) {
                    self.responses += 1;
                    if self.responses == 2 { self.cancel.cancel(); }
                }
            }
        }
        let (url, task) = fixture_http(vec![
            ("overloaded".into(), "", false, "503 Service Unavailable"),
            (String::new(), "Content-Type: text/event-stream\r\n", true, "200 OK"),
        ]).await;
        let mut p = provider(credentials(), url);
        p.timeout = Duration::from_secs(5);
        let cancel = CancellationToken::new();
        let mut observer = CancelOnSecondHttp { cancel: cancel.clone(), responses: 0 };
        let failure = p.turn(&request(), &cancel, &mut observer).await.unwrap_err();
        assert_eq!(observer.responses, 2);
        assert_eq!(failure.code, "cancelled");
        assert_eq!(failure.facts["provider_phase"], "in_flight");
        assert_eq!(failure.facts["http_status"], 200);
        assert!(failure.uncertain);
        assert_eq!(task.await.unwrap().len(), 2);
    }
    #[tokio::test]
    async fn started_stream_is_never_automatically_retried() {
        let (url, task) = fixture(vec![(sse(json!({"type":"response.created","response":{"status":"in_progress"}})), "", false)]).await;
        let mut p = provider(credentials(), url);
        let mut capture = Capture::default();
        let out = p.run(&request(), &CancellationToken::new(), &mut capture).await;
        assert_eq!(out.error.unwrap().code, "provider_stream_incomplete");
        assert_eq!(out.settlement, Some(Settlement::Uncertain));
        assert!(!capture.0.iter().any(|e| e["event"] == "provider_retry"));
        assert_eq!(task.await.unwrap().len(), 1);
    }
    #[tokio::test]
    async fn http_errors_preserve_classification_and_provider_body() {
        for (status, code) in [
            ("400 Bad Request", "provider_request_rejected"),
            ("401 Unauthorized", "provider_access_denied"),
            ("403 Forbidden", "provider_access_denied"),
            ("429 Too Many Requests", "provider_rate_or_usage_limit"),
            ("500 Internal Server Error", "provider_http_failure"),
        ] {
            let body = json!({"error":{"code":"provider_code","message":"explanation","future":[1,2]}});
            let (url, task) = fixture_status(vec![(body.to_string(), "x-request-id: provider-42\r\n", false)], status).await;
            // Inspect a single response's classification independently of retry
            // policy; eligible 429/500 responses no longer exhaust a local cap.
            let p = provider(credentials(), url.clone());
            let mut response = p.client.post(url).bearer_auth(p.credentials.bearer())
                .json(&json!({})).send().await.unwrap();
            let failure = consume_response(&mut response, &mut Ignore, &mut AttemptEvidence::default(),
                p.credentials.bearer(), None, false, &p.reporting, &mut None).await.unwrap_err();
            let out = Outcome::from_result(Err(failure));
            assert_eq!(out.error.as_ref().unwrap().code, code);
            let detail = out.provider_error.as_ref().unwrap();
            assert_eq!(detail["body"], body);
            assert_eq!(detail["http_status"], status[..3].parse::<u16>().unwrap());
            assert_eq!(detail["body_truncated"], false);
            assert_eq!(detail["body_read_failed"], false);
            assert_eq!(detail["request_id"],"provider-42");
            assert_eq!(detail["source_redacted"],false);
            assert!(out.settlement.is_none());
            let mut out = out;
            out.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
            let wire = crate::output::product(&out);
            protocol::codec::decode::<mrc_wire_provider::turn::Product>(&serde_json::to_vec(&wire).unwrap(), crate::definitions::MAX_OUTPUT_BYTES as usize).unwrap();
            task.await.unwrap();
        }
    }
    #[tokio::test]
    async fn non_json_and_oversized_http_error_bodies_are_explicit() {
        for (body, truncated) in [("plain provider error".into(), false), ("x".repeat(65_537), true)] {
            let (url, task) = fixture_status(vec![(body.clone(), "", false)], "400 Bad Request").await;
            let out = provider(credentials(), url).run(&request(), &CancellationToken::new(), &mut Ignore).await;
            let detail = out.provider_error.unwrap();
            assert_eq!(detail["representation"],"extent_and_sha256_only");
            assert_eq!(detail["source_redacted"],true);
            assert_eq!(detail["source_bytes"],body.len());
            assert_eq!(detail["source_sha256"],evidence::digest(body.as_bytes()));
            assert!(detail["body"]["omitted"].is_string());
            assert_eq!(detail["body_truncated"], truncated);
            assert_eq!(out.error.unwrap().code, "provider_request_rejected");
            task.await.unwrap();
        }
    }
    #[tokio::test]
    async fn streamed_error_retains_complete_event() {
        let event = json!({"type":"error","code":"bad_request","message":"details","param":"input","future":{"a":1}});
        let (url, task) = fixture(vec![(sse(event.clone()), "", false)]).await;
        let out = provider(credentials(), url).run(&request(), &CancellationToken::new(), &mut Ignore).await;
        assert_eq!(out.error.as_ref().unwrap().code, "provider_stream_error");
        assert_eq!(out.provider_error, Some(event));
        assert!(out.provider_response.is_none());
        let mut out = out;
        out.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let wire = crate::output::product(&out);
        protocol::codec::decode::<mrc_wire_provider::turn::Product>(&serde_json::to_vec(&wire).unwrap(), crate::definitions::MAX_OUTPUT_BYTES as usize).unwrap();
        task.await.unwrap();
    }
    #[tokio::test]
    async fn echoed_bearer_is_removed_from_completed_and_failed_evidence() {
        let secret = "fixture-secret";
        let response = json!({"type":"response.completed","response":{"status":"completed",
            "output":[message(secret), json!({"type":"function_call","id":"fc_1","status":"completed",
                "namespace":"mrc","call_id":"call_1","name":"exec","arguments":r#"{"echo":"fixture-\u0073ecret"}"#})],
            "future":{secret:secret}}});
        let failed = json!({"type":"response.failed","response":{"status":"failed","error":{"message":secret}}});
        for event in [response, failed, json!({"type":"error","message":secret,"future":{secret:[secret]}}),
            json!({"type":"response.output_text.delta","delta":secret})] {
            let (url, task) = fixture(vec![(sse(event), "", false)]).await;
            let mut capture = Capture::default();
            let out = provider(credentials(), url).run(&request(), &CancellationToken::new(), &mut capture).await;
            let retained = serde_json::to_string(&out).unwrap();
            assert!(!retained.contains(secret), "{retained}");
            assert!(retained.contains(OMITTED_CREDENTIAL)||serde_json::to_string(&capture.0).unwrap().contains(OMITTED_CREDENTIAL));
            assert!(!serde_json::to_string(&capture.0).unwrap().contains(secret));
            let mut out = out;
            out.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
            let product = crate::output::product(&out);
            assert!(!product.to_string().contains(secret));
            if out.status == Status::Completed {
                assert_eq!(out.result.as_ref().unwrap().complete().text, OMITTED_CREDENTIAL);
                assert_eq!(out.result.as_ref().unwrap().complete().calls[0].arguments["echo"], OMITTED_CREDENTIAL);
            }
            task.await.unwrap();
        }
    }
    #[tokio::test]
    async fn echoed_bearer_is_removed_from_http_error_bodies() {
        for body in [json!({"error":{"message":"fixture-secret","nested":{"fixture-secret":["fixture-secret"]}}}).to_string(),
            "plain fixture-secret error".into()] {
            let (url, task) = fixture_status(vec![(body, "x-request-id: fixture-secret\r\n", false)], "401 Unauthorized").await;
            let out = provider(credentials(), url).run(&request(), &CancellationToken::new(), &mut Ignore).await;
            assert_eq!(out.error.as_ref().unwrap().code, "provider_access_denied");
            assert_eq!(out.provider_error.as_ref().unwrap()["source_redacted"],true);
            assert_eq!(out.provider_error.as_ref().unwrap()["request_id"],OMITTED_CREDENTIAL);
            let retained = serde_json::to_string(&out).unwrap();
            assert!(!retained.contains("fixture-secret"));
            assert!(retained.contains(OMITTED_CREDENTIAL));
            task.await.unwrap();
        }
    }
    #[test]
    fn binary_http_evidence_cannot_retain_the_bearer_as_bytes() {
        let mut body = b"\xfffixture-secret\xfe".to_vec();
        scrub_bytes(&mut body, "fixture-secret");
        assert_eq!(body, [b"\xff".as_slice(), OMITTED_CREDENTIAL.as_bytes(), b"\xfe".as_slice()].concat());
    }
    #[test]
    fn extended_efforts_are_sent_without_substitution() {
        let provider = OpenAi::new(credentials(), Duration::from_secs(1)).unwrap();
        let mut r = request();
        for (effort,name) in [(Effort::Max,"max"),(Effort::Ultra,"ultra")] {
            r.settings.reasoning_effort = effort;
            assert_eq!(provider.request(&r.context, &r.settings, &r.tools)["reasoning"]["effort"], name);
        }
    }
    #[tokio::test]
    async fn request_statistics_match_sent_json_without_exposing_input() {
        #[derive(Default)]
        struct Stats(Option<Value>,Vec<mrc_wire_provider::turn::Dispatch>);
        impl Observer for Stats {
            fn emit(&mut self,event:Event<'_>) {
                match event {Event::RequestStats{stats}=>self.0=Some(stats.clone()),Event::Dispatch{dispatch}=>self.1.push(dispatch.clone()),_=>{}}
            }
        }
        let (url,task)=fixture(vec![(complete(vec![message("hello")]),"",false)]).await;
        let mut stats=Stats::default();let mut request=request();
        request.context=vec![Entry::Message{message:Message{role:Role::User,content:"private prompt\n\"é".into()}}];
        request.origin=Some(mrc_wire_provider::turn::InputOrigin { initial_entries:1, invocation:12 });
        let out=provider(credentials(),url).run(&request,&CancellationToken::new(),&mut stats).await;
        assert_eq!(out.status,Status::Completed);
        let wire=task.await.unwrap();
        assert_eq!(stats.1.len(),1);
        let dispatch=&stats.1[0];
        assert_eq!(dispatch.model,wire[0]["model"]);
        assert_eq!(dispatch.reasoning_effort.as_deref(),wire[0]["reasoning"]["effort"].as_str());
        assert_eq!(dispatch.output_format.as_deref(),wire[0]["text"]["format"]["type"].as_str());
        assert_eq!(dispatch.request_bytes,serde_json::to_vec(&wire[0]).unwrap().len());
        assert_eq!(dispatch.attempt,1);
        assert_eq!(dispatch.invocation,Some(12));
        let parts=dispatch.body_parts.as_ref().unwrap();
        let mrc_wire_provider::turn::RequestBodyParts::Fields{fields,object_syntax_bytes}=parts else {panic!("native fields")};
        assert_eq!(fields.values().sum::<usize>()+*object_syntax_bytes,dispatch.request_bytes);
        assert!(!serde_json::to_string(dispatch).unwrap().contains("private prompt"));
        assert!(!serde_json::to_string(dispatch).unwrap().contains("fixture-secret"));
        let stats=stats.0.unwrap();
        assert_eq!(stats["request_bytes"],serde_json::to_vec(&wire[0]).unwrap().len());
        assert_eq!(stats["input_bytes"],serde_json::to_vec(&wire[0]["input"]).unwrap().len());
        assert!(stats["tools_bytes"].is_null());assert!(stats["usage"].is_null());
        assert!(!stats.to_string().contains("private prompt"));
        assert!(!stats.to_string().contains("fixture-secret"));
    }
    #[tokio::test]
    async fn summary_reconciliation_budget_preserves_optional_delivery_semantics() {
        struct TextBudget { required: bool, bytes: usize }
        impl crate::text::TextSink for TextBudget {
            fn required_delivery(&self) -> bool { self.required }
            fn emit(&mut self, update: &crate::text::TextDelta) -> Result<(), Failure> {
                self.bytes += update.text.len();
                Ok(())
            }
        }
        for required in [false, true] {
            // Each event is bounded, but their combined summary exceeds the
            // text budget. The provider's required final answer remains small.
            let half = "x".repeat(crate::definitions::MAX_STREAM_BYTES / 2);
            let body = sse(json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":half}))
                + &sse(json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":format!("{half}x")}))
                + &complete(vec![message("Answer")]);
            let (url, task) = fixture(vec![(body, "", false)]).await;
            let mut request = request(); request.settings.reasoning_summary = ReasoningSummary::Detailed;
            let mut sink = TextBudget { required, bytes: 0 };
            let result = provider(credentials(), url).turn_streaming(&request, &CancellationToken::new(), &mut Ignore, &mut sink).await;
            if required {
                assert_eq!(result.unwrap_err().code, "response_limit");
            } else {
                assert_eq!(result.unwrap().text, "Answer");
            }
            assert!(sink.bytes <= crate::definitions::MAX_STREAM_BYTES);
            assert_eq!(task.await.unwrap().len(), 1); // Never replay either exchange.
        }
    }

    #[tokio::test]
    async fn ordinary_answer_and_reported_observations_through_http() {
        let a = credentials();
        // Known endpoint may omit Content-Type; parser still requires completion.
        let (url, task) = fixture(vec![(
            sse(json!({"type":"response.output_text.delta","delta":"hello"}))
                + &complete(vec![message("hello")]),
            "",
            false,
        )])
        .await;
        let mut capture = Capture::default();
        let out = provider(a, url)
            .run(&request(), &CancellationToken::new(), &mut capture)
            .await;
        assert_eq!(out.status, Status::Completed);
        assert_eq!(out.result.as_ref().unwrap().complete().text, "hello");
        assert!(out.result.as_ref().unwrap().complete().calls.is_empty());
        assert_eq!(
            out.result.as_ref().unwrap().complete().usage,
            Some(json!({"input_tokens":8,"output_tokens":3,"total_tokens":11,"details":{"ignored":42}}))
        );
        assert_eq!(capture.0.len(), 4);
        assert_eq!(capture.0.remove(0)["event"],"provider_http");
        assert_eq!(capture.0[0], json!({"event":"provider_stream","object":{"type":"response.output_text.delta","delta":"hello"}}));
        assert_eq!(capture.0[1]["object"]["type"], "response.completed");
        assert_eq!(capture.0[2]["event"], "provider_response");
        assert_eq!(out.provider_response.as_ref().unwrap(), &capture.0[2]["response"]);
        assert_eq!(out.provider_response.as_ref().unwrap()["usage"]["details"], json!({"ignored":42}));
        let mut out = out;
        out.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let checked = crate::output::product(&out);
        protocol::codec::decode::<mrc_wire_provider::turn::Product>(&serde_json::to_vec(&checked).unwrap(), crate::definitions::MAX_OUTPUT_BYTES as usize).unwrap();
        assert!(
            !serde_json::to_string(&out)
                .unwrap()
                .contains("fixture-secret")
        );
        let wire = task.await.unwrap();
        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0]["include"], json!(["reasoning.encrypted_content"]));
    }
    #[tokio::test]
    async fn tool_request_never_executes_and_serialized_replay_is_sent_next_turn() {
        let a = credentials();
        let marker_dir = tempfile::tempdir().unwrap();
        let marker = marker_dir.path().join("never-executed");
        let output = vec![
            json!({"type":"reasoning","id":"reason_1","summary":[{"type":"summary_text","text":"fixture reasoning"}],"encrypted_content":"opaque-reasoning","future_replay_field":{"nested":[1,2]}}),
            message("checking"),
            json!({"type":"function_call","id":"fc_1","status":"completed","namespace":"mrc","call_id":"call_1","name":"exec","arguments":json!({"command":format!("touch {}",marker.display())}).to_string()}),
        ];
        // Exercise completed item fallback, including every reasoning field.
        let mut body = String::new();
        for (i, item) in output.iter().enumerate() {
            body += &sse(json!({"type":"response.output_item.done","output_index":i,"item":item}));
        }
        body += &complete(vec![]);
        let (url, task) = fixture(vec![
            (body, "Content-Type: text/event-stream\r\n", false),
            (complete(vec![message("done")]), "", false),
        ])
        .await;
        let mut p = provider(a, url);
        let mut req = request();
        req.tools = vec![ToolDefinition {
            name: "exec".into(),
            description: "fixture, never run".into(),
            parameters: json!({"type":"object"}),
        }];
        let out = p.run(&req, &CancellationToken::new(), &mut Ignore).await;
        assert_eq!(out.status, Status::Completed);
        assert_eq!(out.result.as_ref().unwrap().complete().text, "checking");
        assert_eq!(out.result.as_ref().unwrap().complete().calls.len(), 1);
        assert!(!marker.exists());
        let encoded = serde_json::to_vec(&out).unwrap();
        let round: Outcome = serde_json::from_slice(&encoded).unwrap();
        req.context.push(Entry::Continuation {
            continuation: round.result.unwrap().complete().continuation.clone(),
        });
        req.context.push(Entry::ToolResult {
            id: out.result.as_ref().unwrap().complete().calls[0].id.clone(),
            output: json!({"fixture":"caller supplied; not executed"}),
        });
        assert_eq!(
            p.run(&req, &CancellationToken::new(), &mut Ignore)
                .await
                .status,
            Status::Completed
        );
        let requests = task.await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            &requests[1]["input"].as_array().unwrap()[1..4],
            output.as_slice()
        );
        assert_eq!(requests[1]["input"][4]["type"], "function_call_output");
        assert_eq!(requests[1]["input"][4]["call_id"], "call_1");
        assert_eq!(requests[0]["tools"][0]["type"], "namespace");
        assert_eq!(requests[0]["parallel_tool_calls"], true);
        let mut v: Value = serde_json::from_slice(&encoded).unwrap();
        v["result"]["continuation"]["version"] = json!(2);
        assert!(serde_json::from_value::<Outcome>(v).is_err());
        assert!(
            serde_json::from_value::<Replay>(
                json!({"version":1,"provider":"other","output":output})
            )
            .is_err()
        );
    }
    #[tokio::test]
    async fn malformed_interrupted_and_non_sse_are_failures_not_answers() {
        for (body, headers) in [
            (
                sse(json!({"type":"response.output_text.delta","delta":"partial"})),
                "",
            ),
            ("data: not-json\n\n".into(), ""),
            (
                complete(vec![message("hello")]),
                "Content-Type: application/json\r\n",
            ),
            (sse(json!({"type":"response.incomplete"})), ""),
            (sse(json!({"type":"response.failed"})), ""),
        ] {
            let a = credentials();
            let (url, task) = fixture(vec![(body, headers, false)]).await;
            let out = provider(a, url)
                .run(&request(), &CancellationToken::new(), &mut Ignore)
                .await;
            assert_eq!(out.status, Status::Failed);
            assert!(out.result.is_none());
            task.await.unwrap();
        }
    }
    #[tokio::test]
    async fn output_token_limit_does_not_turn_incomplete_output_into_success() {
        let body = sse(json!({"type":"response.output_text.delta","delta":"partial"}))
            + &sse(json!({"type":"response.incomplete","response":{
                "status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},
                "output":[message("partial")]}}));
        let (url, task) = fixture(vec![(body, "Content-Type: text/event-stream\r\n", false)]).await;
        let mut req = request();
        req.settings.max_output_tokens = Some(16);
        let out = provider(credentials(), url).run(&req, &CancellationToken::new(), &mut Ignore).await;
        assert_eq!(out.status, Status::Failed);
        assert!(out.result.is_none());
        assert_eq!(out.provider_response.as_ref().unwrap(), &json!({
            "status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},
            "output":[message("partial")]}));
        let mut out = out;
        out.trace_id = Some(protocol::correlation::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap());
        let checked = crate::output::product(&out);
        protocol::codec::decode::<mrc_wire_provider::turn::Product>(&serde_json::to_vec(&checked).unwrap(), crate::definitions::MAX_OUTPUT_BYTES as usize).unwrap();
        let requests = task.await.unwrap();
        assert_eq!(requests[0]["max_output_tokens"], 16);
    }
    #[tokio::test]
    async fn cancellation_before_request_and_during_stream() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let mut p = OpenAi::new(credentials(), Duration::from_secs(2)).unwrap();
        let out = p.run(&request(), &cancel, &mut Ignore).await;
        assert_eq!(out.status, Status::Cancelled);
        assert!(out.settlement.is_none());
        let a = credentials();
        let (url, task) = fixture(vec![(
            sse(json!({"type":"response.output_text.delta","delta":"partial"})),
            "X-Request-Id: cancellation-fixture\r\n",
            true,
        )])
        .await;
        struct CancelOnDelta(CancellationToken);
        impl Observer for CancelOnDelta {
            fn emit(&mut self, e: Event<'_>) {
                if matches!(e, Event::Stream { object } if object["type"] == "response.output_text.delta") {
                    self.0.cancel();
                }
            }
        }
        let cancel = CancellationToken::new();
        let mut capture = CancelOnDelta(cancel.clone());
        let failure = provider(a, url)
            .turn(&request(), &cancel, &mut capture)
            .await.unwrap_err();
        assert_eq!(failure.code, "cancelled");
        assert_eq!(failure.facts["http_status"], 200);
        assert_eq!(failure.facts["headers"]["x-request-id"], json!(["cancellation-fixture"]));
        assert!(failure.report_id.is_some());
        let out = Outcome::from_result(Err(failure));
        assert_eq!(out.status, Status::Failed);
        assert_eq!(out.settlement, Some(Settlement::Uncertain));
        assert!(out.result.is_none());
        task.await.unwrap();
    }
    #[tokio::test]
    async fn rejected_input_has_no_request_and_omitted_observer_does_not_stop() {
        // Rejection belongs to Input, before constructing a provider adapter.
        assert!(crate::input::decode(br#"{"version":2}"#).is_err());
        let a = credentials();
        let (url, task) = fixture(vec![(
            sse(json!({"type":"response.output_text.delta","delta":"hello"}))
                + &complete(vec![message("hello")]),
            "",
            false,
        )])
        .await;
        let out = provider(a, url)
            .run(&request(), &CancellationToken::new(), &mut Ignore)
            .await;
        assert_eq!(out.status, Status::Completed);
        assert_eq!(out.result.as_ref().unwrap().complete().text, "hello");
        task.await.unwrap();
    }
    #[tokio::test]
    async fn in_flight_timeout_is_uncertain_and_drops_local_operation() {
        // A stalled rejection body is still an interrupted read, not backoff
        // after a fully observed rejection.
        for status in ["200 OK", "503 Service Unavailable"] {
            let (url, task) = fixture_status(vec![(String::new(), "", true)], status).await;
            let mut p = provider(credentials(), url);
            p.timeout = Duration::from_millis(100);
            let failure = p.turn(&request(), &CancellationToken::new(), &mut Ignore).await.unwrap_err();
            assert_eq!(failure.facts["provider_phase"], "in_flight");
            let out = Outcome::from_result(Err(failure));
            assert_eq!(out.status, Status::Failed);
            assert_eq!(out.settlement, Some(Settlement::Uncertain));
            assert_eq!(out.error.unwrap().code, "provider_timeout");
            assert!(out.result.is_none());
            assert_eq!(task.await.unwrap().len(), 1);
        }
    }
    #[tokio::test]
    async fn completed_response_wins_cancellation_at_completion() {
        struct CancelOnResponse(CancellationToken);
        impl Observer for CancelOnResponse {
            fn emit(&mut self, e: Event<'_>) {
                if matches!(e, Event::FinalResponse { .. }) {
                    self.0.cancel();
                }
            }
        }
        let (url, task) = fixture(vec![(complete(vec![message("done")]), "", false)]).await;
        let cancel = CancellationToken::new();
        let mut capture = CancelOnResponse(cancel.clone());
        let out = provider(credentials(), url)
            .run(&request(), &cancel, &mut capture)
            .await;
        assert!(cancel.is_cancelled());
        assert_eq!(out.status, Status::Completed);
        assert!(out.error.is_none());
        assert!(out.settlement.is_none());
        let wire = serde_json::to_value(out).unwrap();
        assert_eq!(wire["result"]["text"], "done");
        assert!(wire.get("error").is_none());
        assert!(wire.get("settlement").is_none());
        task.await.unwrap();
    }
}

#[cfg(test)]
mod header_tests {
    use super::*;
    #[test]
    fn returned_headers_keep_repeated_and_binary_values_without_echoing_bearer() {
        let mut h=reqwest::header::HeaderMap::new();
        h.append("x-future",reqwest::header::HeaderValue::from_static("first"));
        h.append("x-future",reqwest::header::HeaderValue::from_static("secret-token"));
        h.insert("x-binary",reqwest::header::HeaderValue::from_bytes(b"\xffsecret-token").unwrap());
        let value=response_headers(&h,"secret-token");
        assert_eq!(value["x-future"],json!(["first",OMITTED_CREDENTIAL]));
        assert_eq!(value["x-binary"][0]["bytes"],json!([b"\xff".as_slice(),OMITTED_CREDENTIAL.as_bytes()].concat()));
    }
}
