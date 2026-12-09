use mrc_discovery_protocol::{codec,observation::ObservedReports};
use serde_json::{Value,json};
fn summary()->Value{json!({"observation_ref":{"observation_id":"00000000-0000-4000-8000-000000000001"},"report_refs":[],"terminal_summary":{"report_id":"00000000-0000-4000-8000-000000000002","instance_id":"00000000-0000-4000-8000-000000000003","component":"fixture","code":"input_invalid","outcome":"rejected"},"reporting_state":"valid","retention_state":"disabled","observed_bytes":100,"acknowledged_bytes":0})}
#[test]fn startup_reports_do_not_acquire_invented_correlation(){
 let value=summary();let observed:ObservedReports=codec::decode(&serde_json::to_vec(&value).unwrap(),65536).unwrap();
 let trace="00000000-0000-4000-8000-000000000004".parse().unwrap();
 let terminal=observed.terminal_for("fixture",trace,Some("expected-child-id"),Some(2)).unwrap().unwrap();assert!(terminal.trace_id.is_none()&&terminal.request_id.is_none());
 let mut wrong=value.clone();wrong["terminal_summary"]["request_id"]=json!("another-call");let observed:ObservedReports=codec::decode(&serde_json::to_vec(&wrong).unwrap(),65536).unwrap();assert!(observed.terminal_for("fixture",trace,Some("expected-child-id"),Some(2)).is_err());
}
#[test]fn remote_summaries_reject_invalid_control_facts(){
 for (field,value) in [("code",json!("invalid code")),("component",json!("")),("request_id",json!("")),("settlement",json!("uncertain")),("message",json!("copied body"))]{let mut report=summary();report["terminal_summary"][field]=value;assert!(codec::decode::<ObservedReports>(&serde_json::to_vec(&report).unwrap(),65536).is_err(),"{field}");}
}
