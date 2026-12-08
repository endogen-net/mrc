//! Gate adapter composition and validation; service ownership stays with Host/Broker.
use crate::{contract::*, output};
use protocol::validation::Validate;
use serde_json::{Value, json};
pub struct GateCall {
    pub id: String,
    pub binary: String,
    pub request: Vec<u8>,
}
pub struct Call {
    pub trace_id: protocol::TraceId,
    pub correlation: Option<String>,
    pub operation: Operation,
    pub gate: Option<GateCall>,
    pub reporting: Option<mrc_reporting::Context>,
}
impl Call {
    pub fn operation_name(operation: &Operation) -> &'static str {
        match operation {
            Operation::Describe => "describe",
            Operation::Submit(..) => "runtime_submit",
            Operation::SubmitGoal(..) => "runtime_submit_goal",
            Operation::ConsolidateGoal(..) => "runtime_consolidate_goal",
            Operation::Read(..) => "runtime_read",
            Operation::Release(..) => "runtime_release",
            Operation::Queue(action, _) => action.name(),
        }
    }

    pub fn prepare(
        trace_id: protocol::TraceId,
        operation: Operation,
        correlation: Option<String>,
        targets: &[protocol::output::Target],
    ) -> Result<Self, Value> {
        let correlation = if matches!(
            &operation,
            Operation::Submit(_, Binding::Tool(_))
                | Operation::SubmitGoal(_, Binding::Tool(_))
                | Operation::ConsolidateGoal(_, Binding::Tool(_))
                | Operation::Queue(
                    protocol::interfaces::tool_queue::Action::Add(_),
                    Binding::Tool(_)
                )
        ) {
            Some(correlation.unwrap_or_else(mrc_reporting::fresh_id))
        } else {
            correlation
        };
        let name = Self::operation_name(&operation);
        let (input, binding) = match &operation {
            Operation::Submit(i, b) => (json!(i), b),
            Operation::SubmitGoal(i, b) => (json!(i), b),
            Operation::ConsolidateGoal(i, b) => (json!(i), b),
            Operation::Read(i, b) => (json!(i), b),
            Operation::Release(i, b) => (json!(i), b),
            Operation::Queue(a, b) => (json!(a)["input"].clone(), b),
            Operation::Describe => unreachable!(),
        };
        let gate = if let Binding::Tool(c) = binding {
            let id = mrc_reporting::fresh_id();
            let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,
                "operation":name,"input":input,"config":c.runtime,"output_targets":targets});
            if let Some(id) = &correlation {
                request["request_id"] = json!(id);
            }
            let request = protocol::interfaces::runtime_gate::AdapterRequest {
                socket_path: c.runtime_gate.socket_path.clone(),
                call: protocol::interfaces::runtime_gate::Request {
                    protocol: protocol::interfaces::runtime_gate::Protocol::Gate,
                    version: protocol::interfaces::runtime_gate::VERSION,
                    id: id.clone(),
                    target: "runtime".into(),
                    timeout_seconds: None,
                    request: serde_json::from_value(request).expect("constructed request"),
                },
            };
            request
                .validate()
                .map_err(|_| output::failure("limit", "request_limit", false))?;
            let mut bytes = protocol::codec::encode(&request, MAX_REQUEST)
                .map_err(|_| output::failure("limit", "request_limit", false))?;
            bytes.push(b'\n');
            Some(GateCall {
                id,
                binary: c
                    .runtime_gate
                    .adapter_binary
                    .to_str()
                    .expect("validated path")
                    .into(),
                request: bytes,
            })
        } else {
            None
        };
        Ok(Self {
            trace_id,
            correlation,
            operation,
            gate,
            reporting: None,
        })
    }
    pub fn invocation_id(&self) -> protocol::TraceId {
        let namespace = uuid::Uuid::parse_str(&self.trace_id.to_string()).expect("trace UUID");
        uuid::Uuid::new_v5(
            &namespace,
            format!(
                "{}:{}",
                if matches!(self.operation, Operation::Queue(..)) {
                    "queue_add"
                } else {
                    "runtime_submit"
                },
                self.correlation.as_deref().unwrap_or("")
            )
            .as_bytes(),
        )
        .to_string()
        .parse()
        .expect("UUID")
    }
    pub fn preserve_recovery(&self, value: &mut Value) {
        if value["status"] == "completed" || value.get("result").is_some() {
            return;
        }
        let mut result = RuntimeResult::default();
        result.result_complete = false;
        match &self.operation {
            Operation::Submit(..) | Operation::SubmitGoal(..) | Operation::ConsolidateGoal(..)
            | Operation::Queue(protocol::interfaces::tool_queue::Action::Add(_), _) => {
                result.invocation_id = Some(self.invocation_id())
            }
            Operation::Read(i, _) => {
                result.invocation_id = Some(i.handle.invocation_id);
                result.handle = Some(i.handle.clone());
            }
            Operation::Release(i, _) => {
                result.invocation_id = Some(i.handle.invocation_id);
                result.handle = Some(i.handle.clone());
            }
            Operation::Queue(..) | Operation::Describe => {}
        }
        value["result"] = json!(result);
    }
    pub fn may_write(&self) -> bool {
        !matches!(self.operation, Operation::Read(..))
            && !matches!(&self.operation,Operation::Queue(a,_) if !a.is_write())
    }
    pub fn validate(&self, bytes: &[u8]) -> Result<Value, protocol::codec::DecodeError> {
        use protocol::codec::DecodeError;
        if bytes.last() != Some(&b'\n') || bytes[..bytes.len() - 1].contains(&b'\n') {
            return Err(DecodeError::Validation(protocol::validation::Invalid(
                "invalid runtime product frame",
            )));
        }
        let p: protocol::component::Product<RuntimeResult> =
            protocol::codec::decode_detailed(bytes, MAX_RESPONSE + 1)?;
        if p.trace_id != self.trace_id || p.request_id != self.correlation {
            return Err(DecodeError::Validation(protocol::validation::Invalid(
                "runtime product correlation mismatch",
            )));
        }
        p.result.validate().map_err(DecodeError::Validation)?;
        if let Operation::Queue(a, _) = &self.operation {
            let valid_scope = p
                .result
                .queue
                .as_ref()
                .is_none_or(|q| Some(q.queue_id.as_str()) == a.queue_id());
            let valid_bytes = p.result.queue_bytes.as_ref().is_none_or(|b| match a {
                protocol::interfaces::tool_queue::Action::Read(i) => {
                    b.invocation_id == i.invocation_id
                        && b.offset == i.offset
                        && b.bytes.len() <= i.max_bytes
                }
                _ => false,
            });
            if !valid_scope || !valid_bytes {
                return Err(DecodeError::Validation(protocol::validation::Invalid(
                    "queue receipt scope mismatch",
                )));
            }
            if matches!(a, protocol::interfaces::tool_queue::Action::Add(_))
                && p.result
                    .invocation_id
                    .is_some_and(|id| id != self.invocation_id())
            {
                return Err(DecodeError::Validation(protocol::validation::Invalid(
                    "queued invocation mismatch",
                )));
            }
        }

        let handle = match &self.operation {
            Operation::Read(i, _) => Some(&i.handle),
            Operation::Release(i, _) => Some(&i.handle),
            _ => None,
        };
        if let Some(h) = handle {
            if p.result.handle.as_ref().is_none_or(|r| {
                r.invocation_id != h.invocation_id || r.collection_id != h.collection_id
            }) {
                return Err(DecodeError::Validation(protocol::validation::Invalid(
                    "runtime handle mismatch",
                )));
            }
        }
        if let Operation::Read(i, _) = &self.operation {
            if p.result.offset.is_some_and(|n| n != i.offset)
                || p.result
                    .next_offset
                    .zip(p.result.offset)
                    .is_some_and(|(n, o)| n - o > i.max_bytes as u64)
            {
                return Err(DecodeError::Validation(protocol::validation::Invalid(
                    "runtime read bounds mismatch",
                )));
            }
        }
        if p.result.result_complete {
            let valid = match &self.operation {
                Operation::Submit(..) | Operation::SubmitGoal(..) | Operation::ConsolidateGoal(..) => {
                    p.result.submitted
                        && p.result.invocation_id == Some(self.invocation_id())
                        && p.result.handle.is_some()
                        && p.result.collection.is_some()
                        && !p.result.released
                        && p.result.data_base64.is_none()
                }
                Operation::Read(..) => {
                    p.result.activity.is_some()
                        && p.result.data_base64.is_some()
                        && !p.result.submitted
                        && !p.result.released
                }
                Operation::Release(..) => {
                    p.result.released
                        && p.result.activity.as_ref().is_some_and(|a| {
                            a.state == protocol::interfaces::host::ActivityState::Exited
                        })
                        && !p.result.submitted
                }
                Operation::Queue(a, _) => {
                    (match a {
                        protocol::interfaces::tool_queue::Action::Collections(i)=>p.result.queue_collections.as_ref().is_some_and(|cs|cs.len()==i.queue_ids.len()&&cs.iter().zip(&i.queue_ids).all(|(c,id)|&c.queue_id==id)),
                        protocol::interfaces::tool_queue::Action::Rename(i)=>p.result.queue_collections.as_ref().is_some_and(|cs|cs.len()==1&&cs[0].queue_id==i.queue_id&&cs[0].name==i.name&&i.expected_revision.checked_add(1)==Some(cs[0].revision)),
                        protocol::interfaces::tool_queue::Action::Move(i)=>p.result.queue_change.as_ref().is_some_and(|change|match change{
                            protocol::interfaces::queue::CollectionChange::Rejected{..}=>true,
                            protocol::interfaces::queue::CollectionChange::Transferred{source_queue_id,destination_queue_id,items}=>source_queue_id==&i.source_queue_id&&destination_queue_id==&i.destination_queue_id&&match &i.selection{protocol::interfaces::queue::TransferSelection::All=>true,protocol::interfaces::queue::TransferSelection::Items{item_ids}=>items.len()==item_ids.len()&&items.iter().all(|item|item_ids.contains(&item.item_id))},
                            _=>false,
                        }),
                        protocol::interfaces::tool_queue::Action::Clear(i)=>p.result.queue_change.as_ref().is_some_and(|change|match change{protocol::interfaces::queue::CollectionChange::Rejected{..}=>true,protocol::interfaces::queue::CollectionChange::Cleared{queue_id,..}=>queue_id==&i.queue_id,_=>false}),
                        protocol::interfaces::tool_queue::Action::Create(_) => {
                            p.result.queue_id.as_ref().is_some_and(|id| id.parse::<uuid::Uuid>().is_ok())
                                && p.result.queue.is_none()
                                && p.result.queue_bytes.is_none()
                        }
                        protocol::interfaces::tool_queue::Action::Read(i) => {
                            p.result.queue_bytes.as_ref().is_some_and(|b| {
                                b.invocation_id == i.invocation_id
                                    && b.offset == i.offset
                                    && b.bytes.len() <= i.max_bytes
                            })
                        }
                        _ => p
                            .result
                            .queue
                            .as_ref()
                            .is_some_and(|s| Some(s.queue_id.as_str()) == a.queue_id()),
                    }) && !p.result.submitted
                        && !p.result.released
                        && p.result.handle.is_none()
                }
                Operation::Describe => false,
            };
            if !valid {
                return Err(DecodeError::Validation(protocol::validation::Invalid(
                    "runtime operation receipt mismatch",
                )));
            }
        }
        let mut value = if p.result.result_complete {
            output::completed(json!(p.result))
        } else {
            output::failure("failed", "dependency_session_failed", self.may_write())
        };
        value["result"] = json!(p.result);
        Ok(value)
    }
    pub fn failure(
        &self,
        reports: Option<&protocol::observation::ObservedReports>,
        exit: Option<i32>,
    ) -> Result<Option<Value>, ()> {
        let reports = reports.ok_or(())?;
        let terminal = reports
            .terminal_for(
                CLIENT_COMPONENT,
                self.trace_id,
                self.correlation.as_deref(),
                exit,
            )
            .map_err(|_| ())?;
        use protocol::message::ErrorOutcome;
        Ok(terminal.map(|t| {
            let mut v = output::failure(
                match t.outcome {
                    ErrorOutcome::Limit => "limit",
                    ErrorOutcome::Cancelled => "cancelled",
                    _ => "failed",
                },
                &t.code,
                t.settlement.is_some() || t.outcome == ErrorOutcome::DeliveryFailed,
            );
            v["causes"] = json!([t.report_id]);
            v["dependencies"] = json!([reports.observation_ref]);
            v
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "12345678-1234-4234-8234-123456789abc";
    fn call(correlation: &str) -> Call {
        let endpoint = json!({"command":"/bin/component","args":["invoke"]});
        let raw = json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":correlation,
            "operation":"runtime_submit","input":{"prompt":"work","runtime":"test"},
            "config":{"host_socket_path":"/host.sock","broker_socket_path":"/broker.sock","submit_endpoint":endpoint,
                "submission":{"setup_endpoint":endpoint,"auth_endpoint":endpoint,"consolidate_endpoint":endpoint},
                "runtime_directory":"/profiles",
                "actor_id":"test"}});
        let r = Request::parse(raw, true).unwrap();
        Call::prepare(r.trace_id, r.operation, r.request_id, &[])
            .ok()
            .unwrap()
    }
    #[test]
    fn recovery_identity_is_stable_per_originating_tool_call() {
        assert_eq!(call("a").invocation_id(), call("a").invocation_id());
        assert_ne!(call("a").invocation_id(), call("b").invocation_id());
        let c = call("a");
        let mut failure = output::failure("failed", "runtime_gate_failed", true);
        c.preserve_recovery(&mut failure);
        assert_eq!(failure["result"]["invocation_id"], json!(c.invocation_id()));
        assert_eq!(failure["result"]["submitted"], false);
    }
    #[test]
    fn response_requires_correlation_and_operation_receipt() {
        let c = call("a");
        let mut r = RuntimeResult::default();
        r.invocation_id = Some(c.invocation_id());
        r.result_complete = false;
        let mut p = json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":"a","result":r});
        let bytes = |v: &Value| {
            let mut b = serde_json::to_vec(v).unwrap();
            b.push(b'\n');
            b
        };
        assert_eq!(c.validate(&bytes(&p)).unwrap()["status"], "failed");
        p["result"]["result_complete"] = json!(true);
        assert!(c.validate(&bytes(&p)).is_err());
        p["result"]["result_complete"] = json!(false);
        p["request_id"] = json!("wrong");
        assert!(c.validate(&bytes(&p)).is_err());
        p["request_id"] = json!("a");
        assert!(c.validate(&serde_json::to_vec(&p).unwrap()).is_err());
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    const ID: &str = "12345678-1234-4234-8234-123456789abc";
    fn raw(name: &str, input: Value, tool: bool) -> Value {
        let ep = json!({"command":"/bin/false","args":["invoke"]});
        let config = json!({"host_socket_path":"/host.sock","broker_socket_path":"/broker.sock","submit_endpoint":ep,
            "submission":{"setup_endpoint":ep,"auth_endpoint":ep,"consolidate_endpoint":ep},"runtime_directory":"/profiles","actor_id":"trusted-model"});
        json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":"queue-call","operation":name,"input":input,
            "config":if tool{json!({"runtime":config,"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"}})}else{config}})
    }
    fn operations() -> Vec<(&'static str, Value)> {
        vec![
            ("queue_create", json!({})),
            ("queue_add", json!({"queue_id":"queue","prompt":"task","runtime":"test"})),
            ("queue_list", json!({"queue_id":"queue"})),
            (
                "queue_read",
                json!({"queue_id":"queue","invocation_id":ID,"offset":0,"max_bytes":20}),
            ),
            (
                "queue_edit",
                json!({"queue_id":"queue","number":2,"prompt":"edited"}),
            ),
            ("queue_delete", json!({"queue_id":"queue","number":2})),
            ("queue_restore", json!({"queue_id":"queue","number":2})),
            ("queue_start", json!({"queue_id":"queue","session_id":"session"})),
            ("queue_stop", json!({"queue_id":"queue"})),
            ("queue_autostart", json!({"queue_id":"queue","on":true})),
        ]
    }
    #[test]
    fn every_queue_operation_routes_to_shared_composer_without_storage_bindings() {
        for (name, input) in operations() {
            let request =
                protocol::interfaces::tool_queue::Request::parse(raw(name, input.clone(), false));
            assert!(request.is_err());
            let request =
                protocol::interfaces::tool_queue::Request::parse(raw(name, input, true)).unwrap();
            let call = Call::prepare(request.trace_id, request.operation, request.request_id, &[])
                .unwrap();
            let gate: Value = serde_json::from_slice(&call.gate.as_ref().unwrap().request).unwrap();
            assert_eq!(gate["call"]["target"], "runtime");
            assert_eq!(gate["call"]["request"]["operation"], name);
            assert!(
                gate["call"]["request"]["config"]
                    .get("runtime_gate")
                    .is_none()
            );
            assert_eq!(
                call.may_write(),
                !matches!(name, "queue_list" | "queue_read")
            );
            Request::parse(gate["call"]["request"].clone(), true).unwrap();
        }
    }
    #[test]
    fn queue_arguments_cannot_override_actor_endpoints_or_submission_package() {
        for (name, input) in operations() {
            for key in [
                "actor",
                "actor_id",
                "runtime_gate",
                "database_path",
                "submission",
                "host_socket_path",
                "invocation",
            ] {
                let mut input = input.clone();
                input[key] = json!("override");
                assert!(
                    Request::parse(raw(name, input, true), false).is_err(),
                    "{name}: {key}"
                );
            }
        }
        for (name, input) in [
            ("queue_add", json!({"prompt":"task","runtime":"test"})),
            ("queue_delete", json!({"queue_id":"queue","number":0})),
            (
                "queue_edit",
                json!({"queue_id":"queue","number":1,"prompt":" "}),
            ),
            (
                "queue_read",
                json!({"queue_id":"queue","invocation_id":ID,"max_bytes":65537}),
            ),
        ] {
            assert!(Request::parse(raw(name, input, true), false).is_err());
        }
        for name in [
            "queue_append",
            "queue_clear",
            "queue_remove",
            "queue_replace",
            "queue_resume",
            "queue_get_next",
        ] {
            assert!(Request::parse(raw(name, json!({}), true), false).is_err());
        }
    }
    #[test]
    fn queue_receipts_require_correlation_queue_and_read_identity() {
        for (name, input) in operations() {
            let request = Request::parse(raw(name, input, true), false).unwrap();
            let call = Call::prepare(request.trace_id, request.operation, request.request_id, &[])
                .unwrap();
            let mut result = RuntimeResult::default();
            if name == "queue_create" {
                result.queue_id = Some(ID.into());
            } else if name == "queue_read" {
                result.queue_bytes = Some(QueueBytes {
                    invocation_id: ID.parse().unwrap(),
                    offset: 0,
                    total_bytes: 3,
                    bytes: b"abc".to_vec(),
                    handoff: false,
                });
            } else {
                result.queue = Some(protocol::interfaces::host::QueueStatus {
                    queue_id: "queue".into(),
                    autostart: false,
                    enabled: false,
                    active: vec![],
                    queued_active: None,
                    pending_count: 0,
                    items: vec![],
                    more: false,
                    fault: None,
                    unresolved_handoffs: vec![],
                });
            }
            let bytes = |result: &RuntimeResult, id: &str| {
                let mut b=serde_json::to_vec(&json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":id,"result":result})).unwrap();
                b.push(b'\n');
                b
            };
            assert!(
                call.validate(&bytes(&result, "queue-call")).is_ok(),
                "{name}"
            );
            assert!(call.validate(&bytes(&result, "wrong")).is_err());
            if let Some(q) = &mut result.queue {
                q.queue_id = "wrong".into();
            } else if let Some(id)=&mut result.queue_id {
                *id="invalid".into();
            } else {
                result.queue_bytes.as_mut().unwrap().offset = 1;
                result.queue_bytes.as_mut().unwrap().total_bytes = 4;
            }
            assert!(
                call.validate(&bytes(&result, "queue-call")).is_err(),
                "{name}"
            );
            if name == "queue_add" {
                let mut failed = output::failure("failed", "runtime_gate_failed", true);
                call.preserve_recovery(&mut failed);
                assert_eq!(
                    failed["result"]["invocation_id"],
                    json!(call.invocation_id())
                );
            }
        }
    }
}
