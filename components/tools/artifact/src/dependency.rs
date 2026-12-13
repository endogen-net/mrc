//! Adapt model operations to Artifact's public executable contract, through Gate.
use crate::{contract::*, output};
use serde_json::{Value, json};
pub struct Call {
    operation: &'static str,
    ranges: Vec<(String,u64,usize)>,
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
        let (operation,input,cfg,ranges) = match op {
            Operation::Retrieve(input,cfg)=>("artifact_retrieve",json!(input),cfg,vec![(input.artifact_id,input.offset,input.max_bytes as usize)]),
            Operation::RetrieveMany(input,cfg)=>{
                let ranges=input.items.iter().map(|i|(i.artifact_id.clone(),i.offset,i.max_bytes)).collect();
                ("artifact_retrieve_many",json!(input),cfg,ranges)
            },
            Operation::Describe=>unreachable!(),
        };
        let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,"operation":operation,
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
        Ok(Self { operation, ranges, gate_id,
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
        mrc_wire_artifact::artifact::validate_result(
            self.operation,
            product.result.clone(),
        )
        .map_err(protocol::codec::DecodeError::Validation)?;
        if self.operation=="artifact_retrieve_many" {
            let result:mrc_wire_artifact::artifact::RetrievalManyResult=serde_json::from_value(product.result.clone()).expect("validated batch product");
            if result.items.len()!=self.ranges.len() || result.items.iter().zip(&self.ranges).any(|(i,(id,offset,max))| i.artifact_id!=*id || i.offset!=*offset || i.bytes_read>*max) {
                return Err(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("artifact batch product does not match requested ranges")));
            }
        }
        let mut result = product.result;
        if self.operation == "artifact_retrieve" {
            use base64::{Engine, engine::general_purpose::STANDARD};
            let invalid = || protocol::codec::DecodeError::Validation(protocol::validation::Invalid(
                "artifact product does not match the requested range or byte count"
            ));
            let (id, offset, max) = &self.ranges[0];
            let bytes = STANDARD.decode(result["data"].as_str().ok_or_else(invalid)?).map_err(|_| invalid())?;
            if result["artifact_id"] != id.as_str() || result["offset"] != *offset
                || bytes.len() > *max || result["bytes_read"] != bytes.len() {
                return Err(invalid());
            }
            if let Ok(text) = String::from_utf8(bytes) {
                result["data"] = Value::String(text);
                result["encoding"] = json!("utf8");
            }
        }
        Ok(output::completed(result))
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

#[cfg(test)]
mod tests {
    use super::*;
    fn call() -> Call {
        let value=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
            "operation":"artifact_retrieve_many","input":{"items":[{"store_root":"/tmp/store","artifact_id":"00000000-0000-4000-8000-000000000001","relative_path":"response","offset":7,"max_bytes":10}]},
            "config":{"runtime_gate":{"adapter_binary":"/bin/false","socket_path":"/tmp/unavailable.sock"}}});
        let r=Request::parse(value).unwrap();
        Call::prepare(r.trace_id,r.operation,r.request_id,&r.output_targets).unwrap()
    }
    fn product(call:&Call,result:Value)->Vec<u8> {
        let mut bytes=serde_json::to_vec(&json!({"protocol":"mrc-component","version":1,"trace_id":call.trace_id,"request_id":call.correlation,"result":result})).unwrap();bytes.push(b'\n');bytes
    }
    #[test]
    fn text_and_binary_single_reads_preserve_range_semantics() {
        let mut c = call();
        c.operation = "artifact_retrieve";
        for (encoded, size, encoding, data) in [("b2s=",2,"utf8","ok"),("/w==",1,"base64","/w==")] {
            let mut item=valid()["items"][0].take();
            item.as_object_mut().unwrap().remove("position");
            item["encoding"]=json!("base64");
            item["data"]=json!(encoded);
            item["bytes_read"]=json!(size);
            let projected=c.validate(&product(&c,item.clone())).unwrap();
            assert_eq!(projected["result"]["encoding"],encoding);
            assert_eq!(projected["result"]["data"],data);
            item["bytes_read"]=json!(99);
            assert!(c.validate(&product(&c,item)).is_err());
        }
    }
    fn valid()->Value {json!({"complete":true,"requested_items":1,"items":[{"position":0,"artifact_id":"00000000-0000-4000-8000-000000000001","offset":7,"bytes_read":2,"eof":true,"truncated":false,"encoding":"utf8","data":"ok","read_error":null}]})}
    #[test]
    fn selected_operation_is_one_gate_request_and_read_only() {
        let c=call();let request:Value=serde_json::from_slice(&c.request).unwrap();
        assert_eq!(request["call"]["target"],"artifact");
        assert_eq!(request["call"]["request"]["operation"],"artifact_retrieve_many");
        assert_eq!(request["call"]["request"]["input"]["items"].as_array().unwrap().len(),1);
        assert!(!c.may_write());assert!(c.validate(&product(&c,valid())).is_ok());
    }
    #[test]
    fn failures_and_malformed_or_mismatched_products_never_become_empty_success() {
        let c=call();
        assert!(c.validate(b"").is_err());assert!(c.validate(b"{}\n").is_err());
        assert!(c.validate(&product(&c,json!({"complete":true,"requested_items":1,"items":[]}))).is_err());
        assert!(c.validate(&product(&c,json!({"complete":false,"requested_items":1,"items":[],"result_complete":false}))).is_err());
        for (field,value) in [("artifact_id",json!("00000000-0000-4000-8000-000000000002")),("offset",json!(0)),("bytes_read",json!(1)),("position",json!(1)),("encoding",json!("lossy"))] {
            let mut r=valid();r["items"][0][field]=value;assert!(c.validate(&product(&c,r)).is_err(),"{field}");
        }
        assert!(c.failure(None,Some(1)).is_err());
    }
}
