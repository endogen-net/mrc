//! Understanding's public wire contract only. Never import its implementation or access storage.
use crate::{contract::*, output};
use serde_json::{Value, json};

pub struct Call {
    pub gate_id:String,
    pub trace_id: protocol::correlation::TraceId,
    pub binary: AbsolutePath,
    pub scope: Id,
    pub publication: Option<(Content, Coverage, ExpectedRevision)>,
    pub request: Vec<u8>,
    pub correlation: Option<Correlation>,
}
impl Call {
    pub fn prepare(trace_id: protocol::correlation::TraceId, op: Operation, correlation: Option<Correlation>, output_targets:&[protocol::output::Target]) -> Result<Self, Value> {
        let _=correlation;let correlation=Some(Correlation(mrc_reporting::fresh_id()));
        let gate_id=mrc_reporting::fresh_id();
        let (binding, database, scope, seconds, publication) = match op {
            Operation::Publish(input, cfg) => (cfg.runtime_gate, cfg.database_path, cfg.scope_id, cfg.timeout_seconds,
                Some((input.content, cfg.coverage, cfg.expected_revision))),
            Operation::Current(cfg) => (cfg.runtime_gate, cfg.database_path, cfg.scope_id, cfg.timeout_seconds, None),
            Operation::Describe => unreachable!("description has no dependency"),
        };
        let input = match &publication {
            Some((content, coverage, revision)) => json!({"scope_id":scope,"understanding_type":"consolidation","content":content,"coverage":coverage,"expected_revision":revision}),
            None => json!({"scope_id":scope,"understanding_type":"consolidation"}),
        };
        let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,"operation":if publication.is_some(){"publish"}else{"current"},"input":input,"config":{"database_path":database}});
        request["output_targets"]=json!(output_targets);
        if let Some(id) = &correlation { request["request_id"] = json!(id); }
        protocol::interfaces::understanding::Request::parse(request.clone()).map_err(|_|output::failure("failed","invalid_request",false))?;
        let request:protocol::tools::Request=serde_json::from_value(request).expect("constructed component request");
        let adapter=protocol::interfaces::runtime_gate::AdapterRequest{socket_path:binding.socket_path,call:protocol::interfaces::runtime_gate::Request{
            protocol:protocol::interfaces::runtime_gate::Protocol::Gate,version:protocol::interfaces::runtime_gate::VERSION,id:gate_id.clone(),target:"understanding".into(),timeout_seconds:seconds.map(|seconds| seconds.0 as u64),request}};
        let mut request = serde_json::to_vec(&adapter).expect("owned request serialization");
        let binary=AbsolutePath(binding.adapter_binary.to_str().expect("validated path").into());
        if request.len() > MAX_REQUEST { return Err(output::failure("limit", "request_limit", false)); }
        request.push(b'\n');
        Ok(Self { gate_id, trace_id, binary, scope, publication, request, correlation })
    }
    pub fn may_write(&self) -> bool { self.publication.is_some() }
    pub fn validate(&self, bytes: &[u8]) -> Result<Value, protocol::codec::DecodeError> {
        if bytes.last()!=Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n'){return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("understanding product does not match required framing, correlation, operation or receipt")));}
        let response:protocol::component::Product<Value>=protocol::codec::decode_detailed(bytes,MAX_RESPONSE+1)?;
        if response.trace_id!=self.trace_id {return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("understanding product does not match required framing, correlation, operation or receipt")));}
        if response.request_id.as_deref()!=self.correlation.as_ref().map(|id|id.0.as_str()) {return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("understanding product does not match required framing, correlation, operation or receipt")));}
        let result = response.result;
        if self.may_write() {
            let result: PublishResult = serde_json::from_value(result).map_err(protocol::codec::DecodeError::Shape)?;
            self.record(&result.understanding)?;
            Ok(output::completed(json!(result)))
        } else {
            if result.get("understanding").is_none() { return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("understanding product does not match required framing, correlation, operation or receipt"))); }
            let result: CurrentResult = serde_json::from_value(result).map_err(protocol::codec::DecodeError::Shape)?;
            if let Some(record) = &result.understanding { self.record(record)?; }
            Ok(output::completed(json!(result)))
        }
    }
    // Dependency records are validated facts, not captured stderr to forward.
    pub fn failure(&self,reports:Option<&protocol::observation::ObservedReports>,exit:Option<i32>)->Result<Option<Value>,()> {
        let reports=reports.ok_or(())?;
        let terminal=reports.terminal_for("mrc-understanding",self.trace_id,self.correlation.as_ref().map(|id|id.0.as_str()),exit).map_err(|_|())?;
        use protocol::message::ErrorOutcome;
        Ok(terminal.map(|t|{
            let mut failure=output::failure(match t.outcome{ErrorOutcome::Limit=>"limit",ErrorOutcome::Cancelled=>"cancelled",_=>"failed"},&t.code,t.settlement.is_some()||t.outcome==ErrorOutcome::DeliveryFailed);
            failure["causes"]=json!([t.report_id]);failure["dependencies"]=json!([reports.observation_ref]);failure
        }))
    }
    fn record(&self, r: &Record) -> Result<(), protocol::codec::DecodeError> {
        if r.scope_id.0 != self.scope.0 { return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("understanding product does not match required framing, correlation, operation or receipt"))); }
        if let Some((content, coverage, expected)) = &self.publication {
            if r.content.0 != content.0 || r.coverage.through_ordinal.0 != coverage.through_ordinal.0 || r.coverage.through_interaction_id.as_ref().map(|id|&id.0)!=coverage.through_interaction_id.as_ref().map(|id|&id.0) || Some(r.revision) != expected.0.checked_add(1) { return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("understanding product does not match required framing, correlation, operation or receipt"))); }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prepare()->Call {
        let r=Request::parse(json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","request_id":"call-1","operation":"understanding_publish","input":{"content":"synthesis"},"config":{
            "runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},"database_path":"/component-host/understanding.db","scope_id":"scope","expected_revision":0,"coverage":{"through_ordinal":2,"through_interaction_id":"interaction-2"}}})).unwrap();
        Call::prepare(r.trace_id,r.operation,r.request_id,&[]).unwrap()
    }
    fn receipt()->Value {json!({"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","request_id":"call-1","result":{"understanding":{
        "id":"understanding-1","scope_id":"scope","understanding_type":"consolidation","revision":1,"content":"synthesis",
        "coverage":{"through_ordinal":2,"through_interaction_id":"interaction-2"},"created_at":"2026-10-07T00:00:00Z"}}})}
    fn bytes(v:&Value)->Vec<u8>{let mut b=serde_json::to_vec(v).unwrap();b.push(b'\n');b}
    #[test]
    fn publication_guards_survive_transport_adaptation(){
        let call=prepare();let mut good=receipt();good["request_id"]=json!(call.correlation.as_ref().unwrap().0);assert!(call.validate(&bytes(&good)).is_ok());
        for (pointer,value) in [("/result/understanding/scope_id",json!("other")),("/result/understanding/content",json!("different")),("/result/understanding/revision",json!(2)),
            ("/result/understanding/coverage/through_ordinal",json!(3)),("/result/understanding/coverage/through_interaction_id",json!("other")),("/request_id",json!("other"))] {
            let mut bad=good.clone();*bad.pointer_mut(pointer).unwrap()=value;assert!(call.validate(&bytes(&bad)).is_err(),"{pointer}");
        }
        let wrapped:protocol::interfaces::runtime_gate::AdapterRequest=protocol::codec::decode(&call.request,protocol::interfaces::runtime_gate::REQUEST_BYTES).unwrap();
        assert_eq!(wrapped.call.target,"understanding");assert_eq!(wrapped.call.request.config["database_path"],"/component-host/understanding.db");
    }
}
