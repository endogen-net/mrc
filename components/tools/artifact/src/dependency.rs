//! Adapt model operations to Artifact's public executable contract, through Gate.
use crate::{contract::*, output};
use serde_json::{Value, json};
pub struct Call {
    pub gate_id:String,
    pub trace_id: protocol::TraceId,
    pub binary: AbsolutePath,
    pub request: Vec<u8>,
    pub correlation: Option<String>,
}
impl Call {
    pub fn prepare(
        trace_id: protocol::TraceId,
        op: Operation,
        correlation: Option<String>,
        targets: &[protocol::output::Target],
    ) -> Result<Self, Value> {
        let _=correlation;let correlation=Some(mrc_reporting::fresh_id());
        let gate_id=mrc_reporting::fresh_id();
        let Operation::Retrieve(input, cfg) = op else {
            unreachable!()
        };
        let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,"operation":"artifact_retrieve",
   "input":input,"config":{},"output_targets":targets});
        if let Some(id) = &correlation {
            request["request_id"] = json!(id);
        }
        let request = serde_json::from_value(request).expect("constructed Artifact request");
        let adapter = protocol::interfaces::runtime_gate::AdapterRequest {
            socket_path: cfg.runtime_gate.socket_path,
            call: protocol::interfaces::runtime_gate::Request {
                protocol: protocol::interfaces::runtime_gate::Protocol::Gate,
                version:protocol::interfaces::runtime_gate::VERSION,
                id:gate_id.clone(),
                target: "artifact".into(),
                timeout_seconds: None,
                request,
            },
        };
        let mut bytes = serde_json::to_vec(&adapter).expect("adapter request");
        if bytes.len() > MAX_REQUEST {
            return Err(output::failure("limit", "request_limit", false));
        }
        bytes.push(b'\n');
        Ok(Self { gate_id,
            trace_id,
            binary: AbsolutePath(
                cfg.runtime_gate
                    .adapter_binary
                    .to_str()
                    .expect("validated path")
                    .into(),
            ),
            request: bytes,
            correlation,
        })
    }
    pub fn may_write(&self) -> bool {
        false
    }
    pub fn validate(&self, bytes: &[u8]) -> Result<Value, protocol::codec::DecodeError> {
        if bytes.last() != Some(&b'\n') || bytes[..bytes.len() - 1].contains(&b'\n') {
            return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("artifact product does not match required framing, correlation, operation or receipt")));
        }
        let product: protocol::component::Product<Value> =
            protocol::codec::decode_detailed(bytes, MAX_RESPONSE + 1)?;
        if product.trace_id != self.trace_id || product.request_id != self.correlation {
            return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("artifact product does not match required framing, correlation, operation or receipt")));
        }
        protocol::interfaces::artifact::validate_result(
            "artifact_retrieve",
            product.result.clone(),
        )
        .map_err(protocol::codec::DecodeError::Validation)?;
        Ok(output::completed(product.result))
    }
    pub fn failure(&self,reports:Option<&protocol::observation::ObservedReports>,exit:Option<i32>)->Result<Option<Value>,()> {
        let reports=reports.ok_or(())?;
        let terminal=reports.terminal_for("mrc-artifact",self.trace_id,self.correlation.as_deref(),exit).map_err(|_|())?;
        use protocol::message::ErrorOutcome;
        Ok(terminal.map(|t|{
            let mut failure=output::failure(match t.outcome{ErrorOutcome::Limit=>"limit",ErrorOutcome::Cancelled=>"cancelled",_=>"failed"},&t.code,t.settlement.is_some()||t.outcome==ErrorOutcome::DeliveryFailed);
            failure["causes"]=json!([t.report_id]);failure["dependencies"]=json!([reports.observation_ref]);failure
        }))
    }
}
