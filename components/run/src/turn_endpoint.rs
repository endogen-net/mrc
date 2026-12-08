//! Prepared turn adapter; no provider transport or replay reconstruction.
use ::protocol::interfaces::turn as t;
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
    credentials: protocol::interfaces::run::CredentialSelection,
    seconds: u64,
    tools: Vec<t::ToolDefinition>,
    output_targets: Vec<protocol::output::Target>,
    publisher: Option<crate::publication::Publisher>,
    initial_messages: usize,
    initial_entries: usize,
    tool_result_window: usize,
    pub(crate) continuation_window: usize,
    pub(crate) continuation_bytes: usize,
    register: crate::continuations::Register,
    recall_calls: Vec<String>,
    lookup_offered: bool,
    presented_history: Option<usize>,
    scratch: crate::scratch::Projection,
    user_input: Vec<t::Message>,
    steering_input: Vec<t::Message>,
    runtime_changes: Vec<(protocol::TraceId,protocol::interfaces::run::RuntimeChange)>,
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
    pub fn tool_result_window(&mut self, count: usize) { self.tool_result_window = count; }
    pub fn select_streaming(&mut self, text: Option<&'a mut dyn crate::text::TextSink>) { self.text=text; }
    pub fn select_outputs(&mut self, output_targets: Vec<protocol::output::Target>, publisher: crate::publication::Publisher) {
        self.publisher=Some(publisher);
        self.output_targets=output_targets;
    }
    pub fn user_input(&mut self, messages: Vec<t::Message>) {self.user_input=messages;}
    pub fn initial_messages(&mut self, count: usize) {self.initial_messages=count;}
    pub fn initial_entries(&mut self, count: usize) {self.initial_entries=count;}
    pub fn into_responses(self) -> Vec<serde_json::Value> {
        self.responses
    }
    pub fn new(trace_id: protocol::correlation::TraceId, endpoint: Endpoint, response_url: Option<String>, credentials: protocol::interfaces::run::CredentialSelection, seconds: u64) -> Self {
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
            initial_messages: 0,
            initial_entries: 0,
            tool_result_window: protocol::interfaces::run::DEFAULT_TOOL_RESULT_WINDOW,
            continuation_window: protocol::interfaces::run::DEFAULT_CONTINUATION_WINDOW,
            continuation_bytes: protocol::interfaces::run::DEFAULT_CONTINUATION_BYTES,
            register: Default::default(), recall_calls:vec![], lookup_offered:false,
            presented_history: None,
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
    fn owns_call(&self,name:&str)->bool { self.lookup_offered && name==crate::continuations::TOOL }
    fn local_result(&mut self,call:&c::Call)->Replay {
        let result=self.register.query(&call.arguments,&self.responses);
        if result["selected_for_next_request"].is_array() { self.recall_calls.push(call.id.clone()); }
        result
    }
    fn steering_input(&mut self, messages: Vec<t::Message>) {
        self.steering_input.extend(messages);
    }
    fn runtime_change(&mut self,id:protocol::TraceId,change:protocol::interfaces::run::RuntimeChange) {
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
            protocol::interfaces::run::CredentialSelection::Auth { source } => crate::credentials::obtain(source, self.trace_id, &self.output_targets, cancel).await?,
            protocol::interfaces::run::CredentialSelection::Snapshot { access_token, expires_at } =>
                t::Credentials { access_token: access_token.clone(), expires_at: *expires_at },
        };
        let request_id = mrc_reporting::fresh_id();
        let before_projection=self.register.clone();
        // Check the whole prepared frame after the batch, fresh Scratch and
        // steering are assembled. Multiple recall calls share one budget.
        let (input,window,scratch_sections,mut frame)=loop {
            let (mut context,fresh)=self.register.project(history,self.initial_entries,
                self.presented_history.unwrap_or(history.len()),self.continuation_window,self.continuation_bytes);
            let mut tools=self.tools.clone();
            self.lookup_offered=self.register.omitted>0;
            if self.lookup_offered {
                if tools.iter().any(|t|t.name==crate::continuations::TOOL){return Err(c::Failure::new("duplicate_tool_name"));}
                tools.push(crate::continuations::definition());
            }
            let window = crate::working_context::apply(
                &mut context,
                self.tool_result_window,
                fresh,
                self.tools.iter().any(|tool| tool.name == "artifact_retrieve"),
            );
            // A transient view in the Run-owned suffix. Keep canonical replay, State,
            // carry-forward and the fresh-result window in their original coordinates.
            let scratch_sections=self.scratch.insert(&mut context,self.initial_entries);
            let input = protocol::interfaces::turn::Request(protocol::component::Request { mailbox:None,
                trace_id: self.trace_id,
                protocol: protocol::component::ComponentProtocol::Component, version: 1,
                operation: "turn".into(), request_id: Some(request_id.clone()),
                output_targets:self.output_targets.clone(), result_delivery:Default::default(),
                input: protocol::interfaces::turn::Input {
                    origin: Some(t::InputOrigin { initial_entries: self.initial_entries, invocation: self.responses.len()+1 }),
                    context,
                    tools,
                },
                config: protocol::interfaces::turn::Config {
                    output_mode: if self.text.is_some() {::protocol::interfaces::turn::OutputMode::Stream} else {::protocol::interfaces::turn::OutputMode::Single},
                    credentials:credentials.clone(), settings: settings.clone(),
                    credential_source: match &self.credentials {
                        protocol::interfaces::run::CredentialSelection::Auth { source } => Some(source.clone()),
                        protocol::interfaces::run::CredentialSelection::Snapshot { .. } => None,
                    },
                    request_timeout_seconds: self.seconds, response_url: self.response_url.clone(),
                },
            });
            protocol::validation::Validate::validate(&input).map_err(|_| c::Failure::new("turn_protocol_invalid"))?;
            match encode(&input) {
                Ok(frame)=>break (input,window,scratch_sections,frame),
                Err(failure) if failure.code=="request_limit" && !self.recall_calls.is_empty()=>{
                    self.register=before_projection.clone();
                    self.register.clear_requested();
                    for entry in history.iter_mut() {
                        if let c::Entry::ToolResult{id,output}=entry && self.recall_calls.contains(id) {
                            *output=json!({"is_error":true,"error":{"code":"continuation_recall_limit",
                                "message":"The combined recall would exceed the complete Run-to-Turn frame limit. Choose a smaller range; retained turns remain available."}});
                        }
                    }
                    self.recall_calls.clear();
                    // Retry preparation only, never provider dispatch or tool work.
                    // If this ordinary frame also exceeds the limit, fail normally.
                },
                Err(failure)=>return Err(failure),
            }
        };
        self.recall_calls.clear();
        if let Some(publisher)=&self.publisher {
            let mut stats=crate::stats::measure(&input.0.input,settings,self.initial_messages,self.responses.len()+1,&request_id);
            stats["body"] = crate::stats::body_with_scratch(&input.0.input, &window, &scratch_sections);
            self.scratch.include_empty_counts(&mut stats["body"]);
            if let Some(added)=stats.get_mut("added_messages") {
                let items=added["items"].as_u64().unwrap_or(0)-scratch_sections.len() as u64;
                let scratch_bytes=scratch_sections.iter().map(|s|s.bytes as u64).sum::<u64>();
                let bytes=added["bytes"].as_u64().unwrap_or(0)-scratch_bytes;
                *added=json!({"items":items,"bytes":bytes});
            }
            stats["provider_continuation_window"]=json!({"limit":self.continuation_window,"byte_target":self.continuation_bytes,
                "recent":self.register.recent,"byte_limited":self.register.byte_limited,"older_available":self.register.omitted,"restored":self.register.restored});
            stats["tool_result_window"] = serde_json::to_value(&window).expect("window measurements");
            publisher.emit_state(protocol::output::Kind::Data,"run.stats",&stats);
        }
        frame.push(b'\n');
        self.presented_history = Some(history.len());
        if let Some(publisher)=&self.publisher && !self.user_input.is_empty() {
            publisher.emit_surface(protocol::output::Kind::Data,"conversation.input",&protocol::interfaces::run::ConversationInput{messages:std::mem::take(&mut self.user_input)});
        }
        if let Some(publisher)=&self.publisher && !self.steering_input.is_empty() {
            publisher.emit_surface(protocol::output::Kind::Data,"conversation.steering",&protocol::interfaces::run::ConversationInput{messages:std::mem::take(&mut self.steering_input)});
        }
        for (submission_id,change) in self.runtime_changes.drain(..) {
            if let Some(publisher)=&self.publisher {
                publisher.emit_surface(protocol::output::Kind::Data,"run.control.applied",&protocol::interfaces::run::ControlApplied{submission_id,invocation:self.responses.len()+1,change});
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
        
        let product: protocol::interfaces::turn::Product = protocol::codec::decode_detailed(&cap.bytes, RESPONSE_BYTES+1).map_err(|error|invalid().caused(mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(Some(self.trace_id),None,None).rejected_product_with_secrets(cap.observed_reports.observation_ref.clone(),&error,None,&if input.0.config.credentials.access_token.is_empty(){vec![]}else{vec![input.0.config.credentials.access_token.as_bytes().to_vec()]}).ok()))?;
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

    // A synthetic Turn, but the coordinator, projection, Invocation framing and
    // subprocess exchange are production paths. No build helper or live service.
    const RECALL_TURN: &str = r#"
import json,sys
r=json.load(sys.stdin)
n=r['input']['origin']['invocation']
batch=sys.argv[1]=='batch'
context=r['input']['context']
assert any(t['name']=='fixture' for t in r['input']['tools'])
messages=[e['message']['content'] for e in context if e['type']=='message']
assert 'steering included in budget' in messages
assert any('scratch included in budget' in text for text in messages)
items=[v for e in context if e['type']=='continuation' for v in e['continuation']['output']]
private=[v['encrypted_content'] for v in items if 'encrypted_content' in v]
calls=[]
if n<=8:
 calls=[dict(id=f'work-{n}',name='fixture',arguments={})]
elif n==9:
 ranges=[(1,4),(5,8)] if batch else [(1,8)]
 calls=[dict(id=f'recall-{a}',name='run_continuations',arguments=dict(action='replay',start=a,end=b)) for a,b in ranges]
elif n==10:
 refused=[e['output'] for e in context if e['type']=='tool_result' and e['id'].startswith('recall-')]
 assert len(refused)==(2 if batch else 1)
 assert all(v.get('is_error') and v['error']['code']=='continuation_recall_limit' for v in refused)
 assert not private
 calls=[dict(id='smaller',name='run_continuations',arguments=dict(action='replay',start=1,end=1))]
elif n==11:
 assert private==['1:'+('x'*(2*1024*1024))], [len(v) for v in private]
 calls=[dict(id='advance',name='run_continuations',arguments=dict(action='list',start=1,end=1))]
elif n==12:
 assert not private
 assert any(e['type']=='tool_result' and e['id']=='advance' and e['output']['available']==10 for e in context)
else:
 raise AssertionError(n)
native=[]
if n<=8:
 native=[dict(type='reasoning',encrypted_content=str(n)+':'+('x'*(2*1024*1024)))]
native += [dict(type='function_call',call_id=c['id'],name=c['name'],arguments=json.dumps(c['arguments'])) for c in calls]
text='' if calls else 'recall corrected'
if not calls:
 native.append(dict(type='message',role='assistant',content=[dict(type='output_text',text=text)]))
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],
 result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation=dict(version=1,provider='openai_responses',output=native))))))
"#;

    async fn oversized_recall_is_correctable(batch: bool) {
        struct Host { calls:usize, scratch:crate::scratch::Projection }
        impl c::ToolHost for Host {
            async fn begin_turn(&mut self, turn:usize, _: &CancellationToken) -> Result<Vec<t::Message>,c::Failure> {
                Ok(if turn==1 {vec![t::Message{role:t::Role::User,content:"steering included in budget".into()}]}else{vec![]})
            }
            fn definitions(&self) -> Vec<t::ToolDefinition> {
                vec![t::ToolDefinition{name:"fixture".into(),description:"fixture".into(),parameters:json!({"type":"object"})}]
            }
            async fn scratch(&mut self, _: &CancellationToken) -> Result<crate::scratch::Projection,c::Failure> {
                Ok(self.scratch.clone())
            }
            async fn execute(&mut self, call: &c::Call, _: &CancellationToken) -> Result<Replay, c::Failure> {
                assert_eq!(call.name,"fixture");
                self.calls+=1;
                Ok(json!({"value":self.calls}))
            }
        }
        let directory=tempfile::tempdir().unwrap();
        let script=directory.path().join("turn.py");
        std::fs::write(&script,RECALL_TURN).unwrap();
        let endpoint=serde_json::from_value(json!({"command":"python3","args":[script,if batch {"batch"}else{"single"}]})).unwrap();
        let mut provider=TurnEndpoint::new(protocol::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap(),
            endpoint,None,protocol::interfaces::run::CredentialSelection::Snapshot{access_token:"synthetic".into(),expires_at:4102444800},0);
        provider.initial_entries=1;
        provider.continuation_window=1;
        let mut scratch=crate::scratch::Projection::default();
        scratch.update(false,&json!({"entries":[{"id":1,"revision":1,"title":"fixture","body":"scratch included in budget"}]})).unwrap();
        let settings=serde_json::from_value(json!({"model":"fixture","instructions":"s".repeat(1024),
            "reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"})).unwrap();
        let mut host=Host{calls:0,scratch};
        let outcome=crate::core::run(&mut provider,&mut host,
            vec![t::Message{role:t::Role::User,content:"fixture".into()}],settings,12,&CancellationToken::new()).await;
        assert_eq!(outcome.status,"completed","{}",serde_json::to_string(&outcome).unwrap());
        assert_eq!(outcome.turns,12);
        assert_eq!(host.calls,8,"original tool calls must not execute again");
        assert_eq!(outcome.texts.last().map(String::as_str),Some("recall corrected"));
        assert_eq!(provider.register.restored,0,"one-shot recall must expire");
    }

    #[tokio::test]
    async fn oversized_recall_can_choose_a_smaller_range_in_the_same_run() {
        oversized_recall_is_correctable(false).await;
    }

    #[tokio::test]
    async fn multiple_recall_ranges_share_the_complete_frame_limit() {
        oversized_recall_is_correctable(true).await;
    }

    #[tokio::test]
    async fn ordinary_oversized_frame_remains_a_request_limit() {
        let endpoint=serde_json::from_value(json!({"command":"/must-not-be-spawned","args":[]})).unwrap();
        let mut provider=TurnEndpoint::new(protocol::TraceId::parse("12345678-1234-4234-8234-123456789abc").unwrap(),
            endpoint,None,protocol::interfaces::run::CredentialSelection::Snapshot{access_token:"synthetic".into(),expires_at:4102444800},0);
        let settings=serde_json::from_value(json!({"model":"fixture","instructions":"x".repeat(16*1024*1024),
            "reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn"})).unwrap();
        let mut history=[c::Entry::Message(t::Message{role:t::Role::User,content:"fixture".into()})];
        let failure=provider.turn(&mut history,&settings,&CancellationToken::new()).await.err().unwrap();
        assert_eq!(failure.code,"request_limit");
        assert!(!failure.uncertain);
        assert!(provider.received().is_empty());
    }
}
