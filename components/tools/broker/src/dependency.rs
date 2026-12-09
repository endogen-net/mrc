//! Endpoint operation translation; Broker owns receiver state and readiness.
use crate::{contract::*, output};
use mrc_wire_broker::broker;
use protocol::validation::Validate;
use serde_json::{Value, json};

pub struct GateCall {
    pub id:String,
    pub binary: String,
    pub request: Vec<u8>,
}
pub struct Call {
    pub trace_id: protocol::TraceId,
    pub correlation: Option<String>,
    pub broker: ClientConfig,
    pub broker_request: broker::Request,
    pub gate: Option<GateCall>,
    pub read: Option<ReadInput>,
}
impl Call {
    pub fn prepare(
        trace_id: protocol::TraceId,
        op: Operation,
        correlation: Option<String>,
        targets: &[protocol::output::Target],
    ) -> Result<Self, Value> {
        let mut read = None;
        let (name, input, command, binding) = match op {
            Operation::List(binding) => (
                "endpoint_list",
                json!({}),
                broker::Command::List {},
                binding,
            ),
            Operation::Inspect(input, binding) => {
                let command = broker::Command::Inspect {
                    target_id: input.target_id.clone(),
                };
                ("endpoint_inspect", json!(input), command, binding)
            }
            Operation::Read(input, binding) => {
                let command = broker::Command::Attach {
                    target_id: input.target_id.clone(),
                };
                let value = json!(input);
                read = Some(input);
                ("endpoint_read", value, command, binding)
            }
            Operation::ReadCollection(input, binding) => {
                let command = broker::Command::ReadCollection {
                    target_id: input.target_id.clone(),
                    collection_id: input.collection_id,
                    offset: input.offset,
                    max_bytes: input.max_bytes,
                    wait_ms: input.wait_ms,
                };
                ("endpoint_read_collection", json!(input), command, binding)
            }
            Operation::Describe => unreachable!(),
        };
        let correlation=if matches!(&binding,Binding::Tool(_)){Some(mrc_reporting::fresh_id())}else{correlation};
        let broker = binding.broker().clone();
        let gate = if let Binding::Tool(cfg) = binding {
            let gate_id=mrc_reporting::fresh_id();
            let mut request = json!({"protocol":"mrc-component", "version":1, "trace_id":trace_id,
                "operation":name, "input":input, "config":cfg.broker, "output_targets":targets});
            if let Some(id) = &correlation {
                request["request_id"] = json!(id);
            }
            let request = protocol::interfaces::runtime_gate::AdapterRequest {
                socket_path: cfg.runtime_gate.socket_path,
                call: protocol::interfaces::runtime_gate::Request {
                    protocol: protocol::interfaces::runtime_gate::Protocol::Gate,
                    version:protocol::interfaces::runtime_gate::VERSION,
                    id:gate_id.clone(),
                    target: "broker".into(),
                    timeout_seconds: None,
                    request: serde_json::from_value(request)
                        .expect("constructed component request"),
                },
            };
            let mut bytes = serde_json::to_vec(&request).unwrap();
            if bytes.len() > MAX_REQUEST {
                return Err(output::failure("limit", "request_limit", false));
            }
            bytes.push(b'\n');
            Some(GateCall { id:gate_id,
                binary: cfg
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
            broker,
            broker_request: broker::Request {
                request_id:uuid::Uuid::new_v4().to_string().parse().expect("UUID"),protocol: broker::Protocol::MrcBroker,
                version: broker::VERSION,
                command,
            },
            gate,
            read,
        })
    }
    pub fn validate_result(&self, result: &EndpointResult) -> Result<(), protocol::codec::DecodeError> {
        result.validate().map_err(protocol::codec::DecodeError::Validation)?;
        if let Some(input) = &self.read {
            return match result {
                EndpointResult::Read { read } => read.validate_for(input).map_err(protocol::codec::DecodeError::Validation),
                _ => Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("broker product does not match required framing, correlation, operation or receipt"))),
            };
        }
        match (&self.broker_request.command, result) {
            (broker::Command::Inspect { target_id }, EndpointResult::Endpoint { endpoint })
                if target_id == &endpoint.target_id =>
            {
                Ok(())
            }
            (broker::Command::List {}, EndpointResult::Targets { .. }) => Ok(()),
            (broker::Command::ReadCollection { target_id, collection_id, offset, max_bytes, .. },
                EndpointResult::CollectionRead { target_id: actual, collection, offset: start, next_offset, .. })
                if target_id == actual && collection_id == &collection.collection_id
                    && offset == start && next_offset - start <= u64::from(*max_bytes) => Ok(()),
            _ => Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("broker product does not match required framing, correlation, operation or receipt"))),
        }
    }
    pub fn validate(&self, bytes: &[u8]) -> Result<Value, protocol::codec::DecodeError> {
        if bytes.last() != Some(&b'\n') || bytes[..bytes.len() - 1].contains(&b'\n') {
            return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("broker product does not match required framing, correlation, operation or receipt")));
        }
        let product: protocol::component::Product<Value> =
            protocol::codec::decode_detailed(bytes, MAX_RESPONSE + 1)?;
        if product.trace_id != self.trace_id || product.request_id != self.correlation {
            return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("broker product does not match required framing, correlation, operation or receipt")));
        }
        let result: EndpointResult = serde_json::from_value(product.result).map_err(protocol::codec::DecodeError::Shape)?;
        self.validate_result(&result)?;
        Ok(output::completed(json!(result)))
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
    fn call() -> Call {
        let req = Request::parse(json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":"test",
            "operation":"endpoint_inspect","input":{"target_id":"receiver"},"config":{"broker_socket_path":"/broker.sock"}}), true).unwrap();
        Call::prepare(req.trace_id, req.operation, req.request_id, &[])
            .ok()
            .unwrap()
    }
    #[test]
    fn replies_require_matching_operation_identity_and_framing() {
        let call = call();
        let mut product = json!({"protocol":"mrc-component","version":1,"trace_id":ID,"request_id":"test",
            "result":{"type":"endpoint","endpoint":{"target_id":"receiver","socket_path":"/receiver.sock","deleting":false,
            "ingress_ready":true,"attach_available":true,"advertisement":null,"exports":[]}}});
        let bytes = |v: &Value| {
            let mut b = serde_json::to_vec(v).unwrap();
            b.push(b'\n');
            b
        };
        assert!(call.validate(&bytes(&product)).is_ok());
        assert!(
            call.validate(&serde_json::to_vec(&product).unwrap())
                .is_err()
        );
        product["result"]["endpoint"]["target_id"] = json!("other");
        assert!(call.validate(&bytes(&product)).is_err());
        product["result"] = json!({"type":"targets","target_ids":[]});
        assert!(call.validate(&bytes(&product)).is_err());
    }
    #[test]
    fn discovery_codes_exist_in_wire() {
        for code in output::CODES {
            assert!(
                code.parse::<protocol::message::ErrorCode>().is_ok(),
                "{code}"
            );
        }
    }
    fn collection_call(tool: bool) -> Call {
        let config = json!({"broker_socket_path":"/broker.sock", "timeout_seconds":1});
        let config = if tool { json!({"broker":config,"runtime_gate":{
            "socket_path":"/gate.sock","adapter_binary":"/adapter"}}) } else { config };
        let req = Request::parse(json!({"protocol":"mrc-component","version":1,"trace_id":ID,
            "operation":"endpoint_read_collection","input":{"target_id":"receiver","collection_id":ID,
                "offset":1,"max_bytes":3,"wait_ms":1200},"config":config}), !tool).unwrap();
        Call::prepare(req.trace_id, req.operation, req.request_id, &[]).ok().unwrap()
    }
    #[test]
    fn collection_receipts_match_target_generation_cursor_and_requested_bound() {
        let call = collection_call(false);
        let receipt = json!({"type":"collection_read", "target_id":"receiver", "offset":1,
            "next_offset":4, "data_base64":"AP9h", "collection":{"collection_id":ID,
                "max_bytes":100,"retained_bytes":5,"observed_records":1,"dropped_records":0,"stopped":null}});
        let valid = |v| call.validate_result(&serde_json::from_value(v).unwrap());
        assert!(valid(receipt.clone()).is_ok());
        for (key, value) in [("target_id",json!("other")), ("offset",json!(0)),
            ("data_base64",json!("AP9hYg==")), ("next_offset",json!(5))] {
            let mut bad = receipt.clone();
            bad[key] = value;
            assert!(valid(bad).is_err());
        }
        let mut bad = receipt.clone();
        bad["collection"]["collection_id"] = json!("87654321-1234-4234-8234-123456789abc");
        assert!(valid(bad).is_err());
        let mut bad = receipt;
        bad["next_offset"] = json!(5);
        bad["data_base64"] = json!("AP9hYg==");
        assert!(valid(bad).is_err()); // Valid chunk, larger than the requested three bytes.
        assert!(valid(json!({"type":"targets","target_ids":[]})).is_err());
    }
    #[test]
    fn collection_gate_request_is_read_only_without_invented_deadline() {
        let call = collection_call(true);
        assert!(call.read.is_none()); // No Attach operation or live consumer.
        assert!(matches!(call.broker_request.command, broker::Command::ReadCollection { wait_ms:1200, .. }));
        let gate = call.gate.unwrap();
        let request: Value = serde_json::from_slice(&gate.request).unwrap();
        assert!(request["call"].get("timeout_seconds").is_none());
        assert_eq!(request["call"]["target"], "broker");
        assert_eq!(request["call"]["request"]["operation"], "endpoint_read_collection");
        assert_eq!(request["call"]["request"]["input"]["wait_ms"], 1200);
    }
}
