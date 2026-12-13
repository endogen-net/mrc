//! Translate activity operations; never own activity state or cancellation policy.
use crate::{contract::*, output};
use mrc_wire_host::host;
use protocol::validation::Validate;
use serde_json::{json, Value};

pub struct GateCall {
    pub id:String,
    pub binary: String,
    pub request: Vec<u8>,
}
pub struct LiveSubmission {pub invocation_id:protocol::TraceId,pub submission_id:protocol::TraceId,pub command:Value}
pub struct Call {
    pub live:Option<LiveSubmission>,
    pub native: bool,
    pub trace_id: protocol::TraceId,
    pub correlation: Option<String>,
    pub host: ClientConfig,
    pub host_request: host::Request,
    pub gate: Option<GateCall>,
}
impl Call {
    pub fn prepare(trace_id: protocol::TraceId, op: Operation, correlation: Option<String>, targets: &[protocol::output::Target]) -> Result<Self, Value> {
        let op=match op {
            Operation::Service(command,host)=>return Ok(Self{live:None,native:true,trace_id,correlation,host,gate:None,
                host_request:host::Request{request_id:mrc_reporting::fresh_id().parse().expect("UUID"),protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id,command}}),
            other=>other,
        };
        let correlation=if matches!(&op,Operation::Units(_,Binding::Tool(_))|Operation::Resolve(_,Binding::Tool(_))|Operation::List(_,Binding::Tool(_))|Operation::Inspect(_,Binding::Tool(_))|Operation::Controls(_,Binding::Tool(_))|Operation::Cancel(_,Binding::Tool(_))|Operation::SetReasoning(_,Binding::Tool(_))|Operation::Steer(_,Binding::Tool(_))) {Some(mrc_reporting::fresh_id())}else{correlation};
        let mut live=None;
        let (name, input, command, binding) = match op {
            Operation::OpenSession(input,binding)=>("host_session_open",json!(input),host::Command::OpenSession{},binding),
            Operation::CloseSession(input,binding)=>{let command=host::Command::CloseSession{session_id:input.session_id.clone()};("host_session_close",json!(input),command,binding)},
            Operation::Execution(input,binding)=>{let command=host::Command::SessionExecution{session_id:input.session_id.clone()};("host_session_execution",json!(input),command,binding)},
            Operation::Units(input,binding)=>{let command=host::Command::UnitStatus{session_id:input.session_id.clone()};("host_units",json!(input),command,binding)},
            Operation::Resolve(input,binding)=>{let command=host::Command::ResolveInterruption{session_id:input.session_id.clone(),expected_interruption:input.expected_interruption};("host_resolve_interruption",json!(input),command,binding)},
            Operation::List(input, binding) => {
                let command = host::Command::List { session_id: input.session_id.clone(), after_id: input.after_id, limit: input.limit };
                ("activity_list", json!(input), command, binding)
            }
            Operation::Inspect(input, binding) => {
                let invocation_id = input.invocation_id.or(binding.host().current_activity_id).expect("admitted reference");
                ("activity_inspect", json!({"invocation_id":invocation_id}), host::Command::Inspect { invocation_id }, binding)
            }
            Operation::Controls(input, binding) => {
                let invocation_id = input.invocation_id.or(binding.host().current_activity_id).expect("admitted reference");
                ("activity_controls", json!({"invocation_id":invocation_id}), host::Command::MailboxInspect { invocation_id }, binding)
            }
            Operation::Cancel(input, binding) => {
                let invocation_id = input.invocation_id.or(binding.host().current_activity_id).expect("admitted reference");
                ("activity_cancel", json!({"invocation_id":invocation_id}), host::Command::Cancel { invocation_id }, binding)
            }
            Operation::Steer(mut input, binding) => {
                // Add the source at tool ingress, before constructing the Gate request.
                // The native client passes through the exact text it received.
                if matches!(&binding, Binding::Tool(_)) {
                    input.text.insert_str(0,"[MRC · model steering] ");
                }
                let steering=mrc_wire_session::run::RuntimeControl::Steering { text: input.text.clone() };
                steering.validate().map_err(|_|output::failure("limit","request_limit",false))?;
                live=Some(LiveSubmission { invocation_id: input.invocation_id,
                    submission_id: input.submission_id, command: json!(steering) });
                let command=host::Command::MailboxDescribe{invocation_id:input.invocation_id};
                ("activity_steer", json!(input), command, binding)
            }
            Operation::SetReasoning(input, binding) => {
                // The common envelope is activity-wide, propagated by Run/Execute,
                // not a model argument or a guess based on the latest activity.
                let id = uuid::Uuid::parse_str(&trace_id.to_string()).expect("admitted trace");
                let name = format!("set_reasoning_effort:{}", correlation.as_ref().expect("admitted tool-call ID"));
                let submission_id = uuid::Uuid::new_v5(&id, name.as_bytes()).to_string().parse().expect("UUID");
                live=Some(LiveSubmission { invocation_id: trace_id, submission_id,
                    command: json!(mrc_wire_session::run::RuntimeControl::SetReasoningEffort { effort: input.effort.clone() }) });
                let command=host::Command::MailboxDescribe{invocation_id:trace_id};
                ("set_reasoning_effort", json!(input), command, binding)
            }
            Operation::Describe | Operation::Service(..) => unreachable!(),
        };
        let host = binding.host().clone();
        let gate = if let Binding::Tool(cfg) = binding {
            let gate_id=mrc_reporting::fresh_id();
            let mut request = json!({"protocol":"mrc-component", "version":1, "trace_id":trace_id,
                "operation":name, "input":input, "config":cfg.host, "output_targets":targets});
            if let Some(id) = &correlation { request["request_id"] = json!(id); }
            let request = protocol::interfaces::runtime_gate::AdapterRequest {
                socket_path: cfg.runtime_gate.socket_path,
                call: protocol::interfaces::runtime_gate::Request {
                    protocol: protocol::interfaces::runtime_gate::Protocol::Gate, version:protocol::interfaces::runtime_gate::VERSION,
                    id:gate_id.clone(), target: "host".into(), timeout_seconds: None,
                    request: serde_json::from_value(request).expect("constructed component request"),
                },
            };
            let mut bytes = serde_json::to_vec(&request).unwrap();
            if bytes.len() > MAX_REQUEST { return Err(output::failure("limit", "request_limit", false)); }
            bytes.push(b'\n');
            Some(GateCall { id:gate_id, binary: cfg.runtime_gate.adapter_binary.to_str().expect("validated path").into(), request: bytes })
        } else { None };
        Ok(Self { live,native:false, trace_id, correlation, host, host_request: host::Request { request_id:uuid::Uuid::new_v4().to_string().parse().expect("UUID"),protocol: host::HostProtocol::MrcHost, version: host::VERSION, trace_id, command }, gate })
    }
    pub fn may_write(&self) -> bool {
        if self.live.is_some(){return true;}
        match &self.host_request.command {
            host::Command::QueueData{command}=>command.is_write(),
            command=>self.native || matches!(command, host::Command::OpenSession{} | host::Command::CloseSession{..} | host::Command::Cancel { .. } | host::Command::MailboxSubmit { .. } | host::Command::ResolveInterruption{..}),
        }
    }
    pub fn validate_result(&self, result: &ActivityResult) -> Result<(), protocol::codec::DecodeError> {
        result.validate().map_err(protocol::codec::DecodeError::Validation)?;
        if let Some(live)=&self.live {
            let valid=match result {
                ActivityResult::SteeringRequested{invocation_id,submission_id}=>*invocation_id==live.invocation_id&&*submission_id==live.submission_id&&live.command["type"]=="steering",
                ActivityResult::ReasoningRequested{invocation_id,submission_id,effort}=>*invocation_id==live.invocation_id&&*submission_id==live.submission_id&&live.command==json!(mrc_wire_session::run::RuntimeControl::SetReasoningEffort{effort:effort.clone()}),
                _=>false,
            };
            return if valid{Ok(())}else{Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("live result correlation mismatch")))};
        }

        match (&self.host_request.command, result) {
            (host::Command::OpenSession{},ActivityResult::SessionOpened{..})=>Ok(()),
            (host::Command::CloseSession{session_id},ActivityResult::SessionClosed{session_id:returned}) if session_id==returned=>Ok(()),
            (host::Command::SessionExecution{session_id},ActivityResult::SessionExecution{session_id:returned,..}) if session_id==returned=>Ok(()),
            (host::Command::UnitStatus{session_id},ActivityResult::Units{session_id:returned,..}) if session_id==returned=>Ok(()),
            (host::Command::ResolveInterruption{session_id,..},ActivityResult::Units{session_id:returned,interruption:None,..}) if session_id==returned=>Ok(()),
            (host::Command::MailboxSubmit { invocation_id, submission_id, command, .. },
                ActivityResult::SteeringRequested { invocation_id: id, submission_id: submission })
                if invocation_id == id && submission_id == submission && command["type"]=="steering" => Ok(()),
            (host::Command::MailboxSubmit { invocation_id, submission_id, command, .. },
                ActivityResult::ReasoningRequested { invocation_id: id, submission_id: submission, effort: requested })
                if invocation_id == id && submission_id == submission && command==&json!(mrc_wire_session::run::RuntimeControl::SetReasoningEffort{effort:requested.clone()}) => Ok(()),
            (host::Command::Inspect { invocation_id }, ActivityResult::Activity { activity, .. }) if *invocation_id == activity.invocation_id => Ok(()),
            (host::Command::MailboxInspect { invocation_id }, ActivityResult::Controls { invocation_id: id, .. }) if invocation_id == id => Ok(()),
            (host::Command::Cancel { invocation_id }, ActivityResult::CancelRequested { invocation_id: id, .. }) if invocation_id == id => Ok(()),
            (host::Command::List { session_id, after_id, limit }, ActivityResult::Activities { activities, .. }) => {
                if activities.len() > *limit { return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("host product does not match required framing, correlation, operation or receipt"))); }
                let mut previous = after_id.map(|id| id.to_string());
                for activity in activities {
                    let id = activity.invocation_id.to_string();
                    if session_id.is_some() && &activity.session_id != session_id || previous.as_ref().is_some_and(|p| p >= &id) { return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("host product does not match required framing, correlation, operation or receipt"))); }
                    previous = Some(id);
                }
                Ok(())
            }
            _ => Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("host product does not match required framing, correlation, operation or receipt"))),
        }
    }
    pub fn validate(&self, bytes: &[u8], terminal_failure: bool) -> Result<Option<Value>, protocol::codec::DecodeError> {
        if bytes.last() != Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n') { return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("host product does not match required framing, correlation, operation or receipt"))); }
        let product: protocol::component::Product<Value> = protocol::codec::decode_detailed(bytes, MAX_RESPONSE+1)?;
        if product.trace_id != self.trace_id || product.request_id != self.correlation { return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("host product does not match required framing, correlation, operation or receipt"))); }
        // A failed Host client exchange can explicitly carry no activity receipt.
        if terminal_failure && product.result == json!({"result_complete": false}) {
            return Ok(None);
        }
        let result: ActivityResult = serde_json::from_value(product.result).map_err(protocol::codec::DecodeError::Shape)?;
        self.validate_result(&result)?;
        Ok(Some(output::completed(json!(result))))
    }
    pub fn failure(&self,reports:Option<&protocol::observation::ObservedReports>,exit:Option<i32>)->Result<Option<Value>,()> {
        let reports=reports.ok_or(())?;
        let terminal=reports.terminal_for(CLIENT_COMPONENT,self.trace_id,self.correlation.as_deref(),exit).map_err(|_|())?;
        use protocol::message::ErrorOutcome;
        Ok(terminal.map(|t|{
            let mut failure=output::failure(match t.outcome{ErrorOutcome::Limit=>"limit",ErrorOutcome::Cancelled=>"cancelled",_=>"failed"},&t.code,t.settlement.is_some()||t.outcome==ErrorOutcome::DeliveryFailed);
            failure["causes"]=json!([t.report_id]);failure["dependencies"]=json!([reports.observation_ref]);failure
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "12345678-1234-4234-8234-123456789abc";
    const OTHER: &str = "22345678-1234-4234-8234-123456789abc";
    fn call(op: &str) -> Call {
        let raw = json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":"test",
            "operation":op,"input":if op == "activity_list" {json!({"session_id":"g","limit":1})} else {json!({})},
            "config":{"host_socket_path":"/host.sock","current_activity_id":ID}});
        let request = Request::parse(raw, true).unwrap();
        Call::prepare(request.trace_id, request.operation, request.request_id, &[]).ok().unwrap()
    }
    fn activity(id: &str) -> Value { json!({"invocation_id":id,"session_id":"g","state":"running","result":null}) }
    #[test]
    fn replies_match_operation_id_goal_page_and_state() {
        let inspect = call("activity_inspect");
        let good: ActivityResult = serde_json::from_value(json!({"type":"activity","activity":activity(ID),"output_targets":[]})).unwrap();
        assert!(inspect.validate_result(&good).is_ok());
        let wrong: ActivityResult = serde_json::from_value(json!({"type":"activity","activity":activity(OTHER),"output_targets":[]})).unwrap();
        assert!(inspect.validate_result(&wrong).is_err());
        assert!(call("activity_cancel").validate_result(&good).is_err());
        for data in [json!([activity(ID),activity(OTHER)]),json!([{"invocation_id":ID,"session_id":"other","state":"running","result":null}]),json!([{"invocation_id":ID,"session_id":"g","state":"exited","result":null}])] {
            let result: ActivityResult = serde_json::from_value(json!({"type":"activities","activities":data,"next_after":null})).unwrap();
            assert!(call("activity_list").validate_result(&result).is_err());
        }
    }
    #[test]
    fn products_require_matching_correlation_and_complete_framing() {
        let call = call("activity_cancel");
        let mut product = json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":"test",
            "result":{"type":"cancel_requested","invocation_id":ID,"requested":true}});
        let bytes = |v: &Value| {let mut b=serde_json::to_vec(v).unwrap(); b.push(b'\n'); b};
        assert!(call.validate(&bytes(&product), false).is_ok());
        assert!(call.validate(&serde_json::to_vec(&product).unwrap(), false).is_err());
        product["request_id"] = json!("wrong");
        assert!(call.validate(&bytes(&product), false).is_err());
        product["request_id"] = json!("test");
        product["result"] = json!({"result_complete":false});
        assert!(call.validate(&bytes(&product), true).unwrap().is_none());
        assert!(call.validate(&bytes(&product), false).is_err());
        product["result"]["unexpected"] = json!(1);
        assert!(call.validate(&bytes(&product), true).is_err());
        product["result"] = json!({"result_complete":false});
        product["request_id"] = json!("wrong");
        assert!(call.validate(&bytes(&product), true).is_err());
        assert!(call.validate(&bytes(&product), false).is_err());
    }
    #[test]
    fn reasoning_targets_envelope_activity_and_correlates_each_call() {
        let prepare = |trace: &str, request_id: &str| {
            let request = Request::parse(json!({"protocol":"mrc-component","version":1,
                "trace_id":trace,"request_id":request_id,"operation":"set_reasoning_effort",
                "input":{"effort":"xhigh"},
                "config":{"host_socket_path":"/host.sock","current_activity_id":OTHER}}), true).unwrap();
            Call::prepare(request.trace_id, request.operation, request.request_id, &[]).ok().unwrap()
        };
        let first = prepare(ID, "call-1");
        let LiveSubmission { invocation_id, submission_id, .. } = first.live.as_ref().expect("live control");
        assert!(matches!(first.host_request.command,host::Command::MailboxDescribe{..}));
        assert_eq!(invocation_id.to_string(), ID);
        let expected = ActivityResult::ReasoningRequested { invocation_id: *invocation_id,
            submission_id: *submission_id, effort: mrc_wire_provider::turn::Effort::Xhigh };
        assert!(first.validate_result(&expected).is_ok());
        assert!(first.may_write());
        assert!(prepare(ID, "call-1").validate_result(&expected).is_ok());
        assert!(prepare(ID, "call-2").validate_result(&expected).is_err());
        assert!(prepare(OTHER, "call-1").validate_result(&expected).is_err());
        let wrong = ActivityResult::ReasoningRequested { invocation_id: *invocation_id,
            submission_id: *submission_id, effort: mrc_wire_provider::turn::Effort::Medium };
        assert!(first.validate_result(&wrong).is_err());
    }
    #[test]
    fn steering_preserves_target_and_submission_through_gate() {
        let raw = json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":"tool-call",
            "operation":"activity_steer","input":{"invocation_id":OTHER,"submission_id":ID,"text":"Check this finding."},
            "config":{"host":{"host_socket_path":"/host.sock","current_activity_id":ID},
                "runtime_gate":{"socket_path":"/gate.sock","adapter_binary":"/bin/gate"}}});
        let req = Request::parse(raw, false).unwrap();
        let outer = Call::prepare(req.trace_id, req.operation, req.request_id, &[]).ok().unwrap();
        let gate: Value = serde_json::from_slice(&outer.gate.as_ref().unwrap().request).unwrap();
        let req = Request::parse(gate["call"]["request"].clone(), true).unwrap();
        let inner = Call::prepare(req.trace_id, req.operation, req.request_id, &[]).ok().unwrap();
        let mut native=gate["call"]["request"].clone();
        native["input"]["text"]=json!("Operator text");
        let req=Request::parse(native,true).unwrap();
        let direct=Call::prepare(req.trace_id,req.operation,req.request_id,&[]).ok().unwrap();
        assert_eq!(direct.live.unwrap().command["text"],"Operator text");
        for call in [&outer, &inner] {
            let LiveSubmission { invocation_id, submission_id, command } = call.live.as_ref().expect("steering control");
            assert!(matches!(call.host_request.command,host::Command::MailboxDescribe{..}));
            let text=command["text"].as_str().unwrap();
            assert_eq!(invocation_id.to_string(), OTHER);
            assert_eq!(submission_id.to_string(), ID);
            assert_eq!(text, "[MRC · model steering] Check this finding.");
            assert!(call.may_write());
            assert!(call.validate_result(&ActivityResult::SteeringRequested { invocation_id: *invocation_id, submission_id: *submission_id }).is_ok());
            assert!(call.validate_result(&ActivityResult::SteeringRequested { invocation_id: *submission_id, submission_id: *invocation_id }).is_err());
        }
    }
    #[test]
    fn controls_are_read_only_and_validate_target_shape_and_bounds() {
        let call = call("activity_controls");
        assert!(!call.may_write());
        assert!(matches!(call.host_request.command, host::Command::MailboxInspect { .. }));
        let good = json!({"type":"controls","invocation_id":ID,"component":"run","closed":false,
            "pending":[{"submission_id":OTHER,"command":{"type":"steering","text":"check"}}],"acknowledged":[]});
        let parse = |v| serde_json::from_value::<ActivityResult>(v).unwrap();
        assert!(call.validate_result(&parse(good.clone())).is_ok());
        let mut bad = good.clone(); bad["invocation_id"] = json!(OTHER);
        assert!(call.validate_result(&parse(bad)).is_err());
        // Inspection validates delivery structure, not another owner's command semantics.
        let mut future=good.clone();future["pending"][0]["command"]=json!({"type":"future_owner_operation"});
        assert!(call.validate_result(&parse(future)).is_ok());
        let mut bad = good.clone(); bad["pending"][0]["command"] = json!("not-an-object");
        assert!(call.validate_result(&parse(bad)).is_err());
        let mut bad = good.clone(); bad["acknowledged"] = json!(vec![ID; 64]);
        assert!(call.validate_result(&parse(bad)).is_err());
        assert!(self::call("activity_inspect").validate_result(&parse(good)).is_err());
    }
    #[test]
    fn discovery_error_codes_exist_in_wire() {
        for code in output::CODES { assert!(code.parse::<protocol::message::ErrorCode>().is_ok(), "{code}"); }
    }
}
