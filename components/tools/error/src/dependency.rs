//! Adapt model operations to Error's public executable contract, through Gate.
use crate::{contract::*,output};
use serde_json::{Value,json};
pub struct Call {
    pub gate_id:String,
 pub trace_id:protocol::TraceId,pub binary:AbsolutePath,pub request:Vec<u8>,
 pub correlation:Option<String>,pub operation:protocol::error_store::Operation,
}
impl Call {
 pub fn prepare(trace_id:protocol::TraceId,op:Operation,correlation:Option<String>,targets:&[protocol::output::Target])->Result<Self,Value>{
        let _=correlation;let correlation=Some(mrc_reporting::fresh_id());
        let gate_id=mrc_reporting::fresh_id();
  let Operation::Error(operation,cfg)=op else{unreachable!()};
  let storage=serde_json::to_value(&operation).expect("Error query operation");
  let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":trace_id,
   "operation":storage["operation"],"input":storage["input"],
   "config":{"socket_path":cfg.error.socket_path},"output_targets":targets});
  if let Some(id)=&correlation{request["request_id"]=json!(id);}
  let request=serde_json::from_value(request).expect("constructed Error request");
  let adapter=protocol::interfaces::runtime_gate::AdapterRequest{socket_path:cfg.runtime_gate.socket_path,call:protocol::interfaces::runtime_gate::Request{
   protocol:protocol::interfaces::runtime_gate::Protocol::Gate,version:protocol::interfaces::runtime_gate::VERSION,id:gate_id.clone(),target:"error".into(),timeout_seconds:cfg.error.timeout_seconds,request}};
  let mut bytes=serde_json::to_vec(&adapter).expect("adapter request");
  if bytes.len()>MAX_REQUEST{return Err(output::failure("limit","request_limit",false));}bytes.push(b'\n');
  Ok(Self { gate_id,trace_id,binary:AbsolutePath(cfg.runtime_gate.adapter_binary.to_str().expect("validated path").into()),request:bytes,correlation,operation})
 }
 pub fn may_write(&self)->bool{false}
 pub fn validate(&self,bytes:&[u8])->Result<Value,protocol::codec::DecodeError>{
  use protocol::validation::Invalid;
  if bytes.last()!=Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n'){return Err(protocol::codec::DecodeError::Validation(Invalid("Error product framing mismatch")));}
  let p:protocol::component::Product<Value>=protocol::codec::decode_detailed(bytes,MAX_RESPONSE+1)?;
  if p.trace_id!=self.trace_id || p.request_id!=self.correlation{return Err(protocol::codec::DecodeError::Validation(Invalid("Error correlation mismatch")));}
  protocol::error_store::QueryResult::parse_for(&self.operation,p.result.clone()).map_err(protocol::codec::DecodeError::Validation)?;
  Ok(output::completed(p.result))
 }
    pub fn failure(&self,reports:Option<&protocol::observation::ObservedReports>,exit:Option<i32>)->Result<Option<Value>,()> {
        let reports=reports.ok_or(())?;
        let terminal=reports.terminal_for("mrc-error",self.trace_id,self.correlation.as_deref(),exit).map_err(|_|())?;
        use protocol::message::ErrorOutcome;
        Ok(terminal.map(|t|{
            let mut failure=output::failure(match t.outcome{ErrorOutcome::Limit=>"limit",ErrorOutcome::Cancelled=>"cancelled",_=>"failed"},"dependency_error",t.settlement.is_some()||t.outcome==ErrorOutcome::DeliveryFailed);
            failure["result"]=json!({"dependency_code":t.code,"error":failure["error"].clone()});
            failure["causes"]=json!([t.report_id]);failure["dependencies"]=json!([reports.observation_ref]);failure
        }))
    }
}

#[cfg(test)]
mod tests {
 use super::*;
 fn raw(op:&str,input:Value)->Value{json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":op,"input":input,"config":{"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},"error":{"socket_path":"/error.sock"}}})}
 const ID:&str="12345678-1234-4234-8234-123456789abc";
 fn call(op:&str,input:Value)->Call{let r=Request::parse(raw(op,input)).unwrap();Call::prepare(r.trace_id,r.operation,None,&[]).unwrap()}
 fn bytes(c:&Call,v:Value)->Vec<u8>{format!("{}\n",json!({"protocol":"mrc-component","version":1,"trace_id":c.trace_id,"request_id":c.correlation,"result":v})).into_bytes()}
 #[test] fn public_query_and_trusted_socket(){
  let c=call("error_list",json!({"limit":1}));assert!(!c.may_write());
  let a:protocol::interfaces::runtime_gate::AdapterRequest=serde_json::from_slice(&c.request).unwrap();
  assert_eq!(a.call.target,"error");let r=serde_json::to_value(a.call.request).unwrap();assert_eq!(r["operation"],"list");assert_eq!(r["config"]["socket_path"],"/error.sock");
  for key in ["socket_path","database_path","runtime_gate","operation"]{let mut r=raw("error_list",json!({}));r["input"][key]=json!("injected");assert!(Request::parse(r).is_err());}
 }
 #[test] fn mutations_and_invalid_ranges_rejected(){
  for op in ["append","error_append","error_settle","serve","export"]{assert!(Request::parse(raw(op,json!({}))).is_err());}
  for length in [0,protocol::error_store::READ_BYTES+1]{assert!(Request::parse(raw("error_read_raw",json!({"observation_id":ID,"offset":0,"length":length}))).is_err());}
  assert!(Request::parse(raw("error_list",json!({"limit":101}))).is_err());
 }
 #[test] fn binary_reads_validate_identity_bounds_and_correlation(){
  let c=call("error_read_evidence",json!({"report_id":ID,"attachment":"stderr","offset":3,"length":4}));
  let good=json!({"report_id":ID,"attachment":"stderr","offset":3,"data_base64":"AP9h","next_offset":6});
  assert!(c.validate(&bytes(&c,good.clone())).is_ok());
  for (k,v) in [("report_id",json!("wrong")),("attachment",json!("other")),("offset",json!(0)),("next_offset",json!(7)),("data_base64",json!("invalid"))]{let mut bad=good.clone();bad[k]=v;assert!(c.validate(&bytes(&c,bad)).is_err());}
  let mut bad:Value=serde_json::from_slice(&bytes(&c,good)).unwrap();bad["request_id"]=json!("wrong");assert!(c.validate(format!("{bad}\n").as_bytes()).is_err());assert!(c.validate(b"").is_err());
 }
 #[test] fn list_and_observation_cursors_checked(){
  let c=call("error_list",json!({"after":4,"limit":1}));
  let good=json!({"reports":[{"sequence":5,"report_id":ID,"observation_id":ID,"level":"error","code":"fixture_failed","timestamp_ms":0,"identity_conflict":false}],"next_after":5});assert!(c.validate(&bytes(&c,good.clone())).is_ok());
  let mut bad=good;bad["next_after"]=json!(6);assert!(c.validate(&bytes(&c,bad)).is_err());
  let c=call("error_get_observation",json!({"observation_id":ID}));
  let good=json!({"observation_id":ID,"descriptor":{"observer":{"component":"fixture","instance_id":ID},"boundary_kind":"mrc_process","expected":{}},"durable_through":100,"settlement":null,"defects":[],"next_after":0});assert!(c.validate(&bytes(&c,good.clone())).is_ok());let mut bad=good;bad["observation_id"]=json!("wrong");assert!(c.validate(&bytes(&c,bad)).is_err());
 }
 #[test] fn archived_failure_is_a_successful_read(){
  let c=call("error_get",json!({"report_id":ID}));
  let v=json!({"header":{"protocol":"mrc-message","version":2,"record":"report","report_id":ID,"instance_id":ID,"component":"fixture","component_version":"1","timestamp_ms":0,"level":"error","disposition":"terminal","code":"fixture_failed","outcome":"failed","message":"Original 日本語","facts_version":1,"facts":{}},"sequence":1,"observation_id":ID,"attachments":[],"storage":{"durable_through":100,"settlement":null}});
  let result=c.validate(&bytes(&c,v.clone())).unwrap();assert_eq!(result["status"],"completed");assert_eq!(result["result"],v);
  let mut bad=v.clone();bad["storage"]["durable_through"]=json!("unknown");assert!(c.validate(&bytes(&c,bad)).is_err());
  let mut bad=v;bad["header"]["facts_version"]=json!(0);assert!(c.validate(&bytes(&c,bad)).is_err());
 }
}
