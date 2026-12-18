//! Prepared turn adapter; no provider transport or replay reconstruction.
use ::mrc_wire_provider::turn as t;
use crate::{
    core_contract as c,
    protocol::Endpoint,
    transport::{self, encode},
};
use serde_json::Value as Replay;
use serde_json::json;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
pub struct TurnEndpoint<'a> {
    pub(crate) cancelled_turn_stopped:bool,
    text: Option<&'a mut dyn crate::text::TextSink>,
    trace_id: protocol::correlation::TraceId,
    endpoint: Endpoint,
    response_url: Option<String>,
    credentials: mrc_wire_session::run::CredentialSelection,
    seconds: u64,
    tools: Vec<t::ToolDefinition>,
    output_targets: Vec<protocol::output::Target>,
    publisher: Option<crate::publication::Publisher>,
    initial_entries: usize,
    pub(crate) artifact: Option<mrc_wire_artifact::artifact::ArtifactOptions>,
    pub(crate) compact_threshold: usize,
    live: crate::working_context::Live,
    scratch: crate::scratch::Projection,
    user_input: Vec<t::Message>,
    steering_input: Vec<t::Message>,
    runtime_changes: Vec<(protocol::TraceId,mrc_wire_session::run::RuntimeChange)>,
    pending: Option<c::Failure>,
    responses: Vec<serde_json::Value>,
}
pub(crate) fn to_turn_context(history: &[c::Entry<Replay>]) -> Vec<t::Entry> {
    history
        .iter()
        .map(|e| match e {
            c::Entry::Message(message) => t::Entry::Message {
                message: message.clone(),
            },
            c::Entry::Turn(continuation) => t::Entry::Continuation {
                continuation: t::readable_provider_data(continuation),
            },
            c::Entry::ToolResult { id, output } => t::Entry::ToolResult {
                id: id.clone(),
                output: output.clone(),
            },
        })
        .collect()
}
impl<'a> TurnEndpoint<'a> {
    pub fn select_streaming(&mut self, text: Option<&'a mut dyn crate::text::TextSink>) { self.text=text; }
    pub fn select_outputs(&mut self, output_targets: Vec<protocol::output::Target>, publisher: crate::publication::Publisher) {
        self.publisher=Some(publisher);
        self.output_targets=output_targets;
    }
    pub fn user_input(&mut self, messages: Vec<t::Message>) {self.user_input=messages;}
    pub fn initial_entries(&mut self, count: usize) {self.initial_entries=count;}
    pub fn into_responses(self) -> Vec<serde_json::Value> {
        self.responses
    }
    pub fn new(trace_id: protocol::correlation::TraceId, endpoint: Endpoint, response_url: Option<String>, credentials: mrc_wire_session::run::CredentialSelection, seconds: u64) -> Self {
        Self {
            cancelled_turn_stopped:false,
            text: None,
            trace_id,
            endpoint,
            response_url,
            credentials,
            seconds,
            tools: vec![],
            output_targets: vec![],
            publisher: None,
            initial_entries: 0,
            artifact: None,
            compact_threshold: t::default_compact_threshold(),
            live: Default::default(),
            scratch:Default::default(),
            user_input: vec![],
            steering_input: vec![],
            runtime_changes: vec![],
            pending: None,
            responses: vec![],
        }
    }
}
impl c::Provider for TurnEndpoint<'_> {
    type Replay = Replay;
    async fn retain_local(&mut self, value: Replay, cancel: &CancellationToken) -> Result<Replay, c::Failure> {
        crate::retention::local_delivery(value,self.artifact.as_ref(),self.trace_id,&self.output_targets,cancel).await
    }
    fn steering_input(&mut self, messages: Vec<t::Message>) {
        self.steering_input.extend(messages);
    }
    fn runtime_change(&mut self,id:protocol::TraceId,change:mrc_wire_session::run::RuntimeChange) {
        self.runtime_changes.push((id,change));
    }
    fn received(&self) -> &[serde_json::Value] { &self.responses }
    fn after_turn(&mut self) -> Result<(), c::Failure> {
        match self.pending.take() {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }
    fn scratch(&mut self,view:crate::scratch::Projection){self.scratch=view;}
    fn set_tools(&mut self, tools: Vec<t::ToolDefinition>) {
        self.tools = tools;
    }
    async fn turn(
        &mut self,
        history: &mut [c::Entry<Replay>],
        settings: &t::Settings,
        cancel: &CancellationToken,
    ) -> Result<c::Turn<Replay>, c::Failure> {
        self.cancelled_turn_stopped=false;
        if let Some(publisher)=&self.publisher {
            publisher.emit_surface(protocol::output::Kind::Lifecycle,"model.preparing",&json!({"invocation":self.responses.len()+1}));
        }
        let credentials = match &self.credentials {
            mrc_wire_session::run::CredentialSelection::Auth { source } => crate::credentials::obtain(source, self.trace_id, &self.output_targets, cancel).await?,
            mrc_wire_session::run::CredentialSelection::Snapshot { access_token, expires_at } =>
                t::Credentials { access_token: access_token.clone(), expires_at: *expires_at },
        };
        let request_id = mrc_reporting::fresh_id();
        let mut settings = settings.clone();
        settings.reasoning_effort = self.live.prepare(
            history, self.initial_entries, &self.scratch, &settings.reasoning_effort,
        );
        let mut input = t::Request(protocol::component::Request {
            mailbox: None, trace_id: self.trace_id,
            protocol: protocol::component::ComponentProtocol::Component, version: 1,
            operation: "turn".into(), request_id: Some(request_id.clone()),
            output_targets: self.output_targets.clone(), result_delivery: Default::default(),
            input: t::Input {
                origin: Some(t::InputOrigin {
                    initial_entries: self.live.initial, invocation: self.responses.len() + 1,
                }),
                context: std::mem::take(&mut self.live.entries),
                tools: self.tools.clone(),
            },
            config: t::Config {
                output_mode: if self.text.is_some() { t::OutputMode::Stream } else { t::OutputMode::Single },
                credentials, settings, compact_threshold: self.compact_threshold,
                credential_source: match &self.credentials {
                    mrc_wire_session::run::CredentialSelection::Auth { source } => Some(source.clone()),
                    mrc_wire_session::run::CredentialSelection::Snapshot { .. } => None,
                },
                request_timeout_seconds: self.seconds, response_url: self.response_url.clone(),
            },
        });
        protocol::validation::Validate::validate(&input).map_err(|_| c::Failure::new("turn_protocol_invalid"))?;
        let mut frame = encode(&input)?;
        if let Some(publisher) = &self.publisher {
            let body = crate::stats::body(&input.0.input, &self.scratch, &self.live.sections, self.live.restored);
            let stats = json!({"request_id":request_id, "turn":self.responses.len()+1,
                "unit":"serialized_utf8_bytes", "body":body, "compact_threshold":self.compact_threshold});
            publisher.emit_state(protocol::output::Kind::Data, "run.stats", &stats);
        }
        self.live.entries = std::mem::take(&mut input.0.input.context);
        frame.push(b'\n');
        if let Some(publisher)=&self.publisher && !self.user_input.is_empty() {
            publisher.emit_surface(protocol::output::Kind::Data,"conversation.input",&mrc_wire_session::run::ConversationInput{messages:std::mem::take(&mut self.user_input)});
        }
        if let Some(publisher)=&self.publisher && !self.steering_input.is_empty() {
            publisher.emit_surface(protocol::output::Kind::Data,"conversation.steering",&mrc_wire_session::run::ConversationInput{messages:std::mem::take(&mut self.steering_input)});
        }
        for (submission_id,change) in self.runtime_changes.drain(..) {
            if let Some(publisher)=&self.publisher {
                publisher.emit_surface(protocol::output::Kind::Data,"run.control.applied",&mrc_wire_session::run::ControlApplied{submission_id,invocation:self.responses.len()+1,change});
            }
        }
        let cap = if let Some(sink)=self.text.as_deref_mut() {
            let mut decoder=crate::text::TurnStream::new(self.trace_id,request_id.clone(),self.responses.len()+1,sink);
            let mut cap=transport::invoke_stdout(&self.endpoint,frame,Duration::from_secs(if self.seconds == 0 { 0 } else { self.seconds + 30 }),cancel,
                &mut |chunk,retained| decoder.push(chunk,retained)).await?;
            if decoder.incomplete() && cap.interruption.is_none() {cap.interruption=Some(c::Failure::uncertain("turn_protocol_invalid"));}
            cap
        } else {transport::invoke(&self.endpoint,frame,Duration::from_secs(if self.seconds == 0 { 0 } else { self.seconds + 30 }),cancel).await?};
    // The Turn owner reported its own cancellation and its process exited.
    // The provider may still bill the request; no tool call from it is dispatched.
    self.cancelled_turn_stopped = cancel.is_cancelled() && cap.streams_finished && cap.exit==Some(1)
        && cap.interruption.as_ref().is_some_and(|f|f.code=="cancelled")
        && cap.observed_reports.terminal_for("mrc-turn",self.trace_id,Some(&request_id),cap.exit)
            .is_ok_and(|report|report.is_some_and(|r|r.code=="cancelled" && r.trace_id==Some(self.trace_id)
                && r.request_id.as_deref()==Some(request_id.as_str())));
    let links=crate::dependency_records::Links::observed(&cap.observed_reports);
    let result:Result<_,c::Failure>=async {
        let invalid = || cap.interruption.clone().unwrap_or_else(|| c::Failure::uncertain("turn_protocol_invalid"));
        let facts = crate::dependency_records::read(&cap.observed_reports,"mrc-turn",&request_id,self.trace_id);
        self.responses.push(crate::dependency_records::evidence(&cap,&request_id,facts.as_ref().ok()));
        if cap.bytes.is_empty() {
            let facts=facts.map_err(|_|invalid())?;
            if facts.unstructured || !facts.matches_exit(cap.exit) {return Err(invalid());}
            return Err(cap.interruption.clone().unwrap_or_else(|| {
                if matches!(cap.exit,Some(1..=3))&&facts.outcome.is_some() {
                    c::Failure {code:"turn_failed",uncertain:facts.uncertain||cap.exit==Some(3),links:Default::default()}
                } else {invalid()}
            }));
        }
        const RESPONSE_BYTES:usize=16*1024*1024;
        if cap.bytes.len()>RESPONSE_BYTES+1||cap.bytes.last()!=Some(&b'\n')||cap.bytes[..cap.bytes.len()-1].contains(&b'\n'){return Err(invalid());}
        
        let product: mrc_wire_provider::turn::Product = protocol::codec::decode_detailed(&cap.bytes, RESPONSE_BYTES+1).map_err(|error|invalid().caused(mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(Some(self.trace_id),None,None).rejected_product_with_secrets(cap.observed_reports.observation_ref.clone(),&error,None,&if input.0.config.credentials.access_token.is_empty(){vec![]}else{vec![input.0.config.credentials.access_token.as_bytes().to_vec()]}).ok()))?;
        if product.0.trace_id != self.trace_id || product.0.request_id.as_deref() != Some(request_id.as_str()) { return Err(invalid()); }
        let mut value=serde_json::to_value(&product).expect("validated product");
        t::readable_product(&mut value);
        let evidence = &product.0.result;
        let result = match &evidence.turn {
            Some(t::ResponseResult::Complete(result)) => Some(result.clone()),
            _ => None,
        };
        self.responses.last_mut().unwrap()["product_valid"]=json!(true);
        self.responses.last_mut().unwrap()["product"]=value;
        let facts=facts.map_err(|_|invalid())?;
        let failure = || c::Failure {
            code: "turn_failed",
            uncertain:facts.uncertain||cap.exit==Some(3),
        links:Default::default()};
        if facts.unstructured||!facts.matches_exit(cap.exit) {return Err(invalid());}
        if let Some(f)=cap.interruption.clone(){return Err(f);}
        if cap.exit!=Some(0) {
            if !matches!(cap.exit,Some(1..=3))||facts.outcome.is_none()||evidence.result_complete{return Err(invalid());}
            return Err(failure());
        }
        if facts.outcome.is_some(){return Err(invalid());}
        if !evidence.result_complete{return Err(c::Failure::new("provider_failed"));}
        let result=result.ok_or_else(invalid)?;
        let replay = result.continuation;
        self.pending = cap.interruption;
        Ok(c::Turn {
            text: result.text,
            calls: result.calls,
            replay,
        })
    }.await;
    result.map_err(|mut failure|{failure.links.merge(links);failure})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use c::Provider;

    #[tokio::test]
    async fn ordinary_oversized_frame_remains_a_request_limit() {
        let endpoint=serde_json::from_value(json!({"command":"/must-not-be-spawned","args":[]})).unwrap();
        let mut provider=TurnEndpoint::new(protocol::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap(),
            endpoint,None,mrc_wire_session::run::CredentialSelection::Snapshot{access_token:"synthetic".into(),expires_at:4102444800},0);
        let settings=serde_json::from_value(json!({"model":"fixture","instructions":"x".repeat(16*1024*1024),
            "reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"})).unwrap();
        let mut history=[c::Entry::Message(t::Message{role:t::Role::User,content:"fixture".into()})];
        let failure=provider.turn(&mut history,&settings,&CancellationToken::new()).await.err().unwrap();
        assert_eq!(failure.code,"request_limit");
        assert!(!failure.uncertain);
        assert!(provider.received().is_empty());
    }
}
