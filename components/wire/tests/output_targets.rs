use mrc_discovery_protocol as protocol;
use mrc_discovery_protocol::{component::Request, output::*, validation::Validate};
use mrc_wire_host::host;
use mrc_wire_broker::broker;
use serde_json::{Value,json};
fn trace()->mrc_discovery_protocol::TraceId{"12345678-1234-4234-8234-123456789abc".parse().unwrap()}
fn target()->Target {Target{producer_sockets:Default::default(), id:"console.answers".into(),socket_path:"/tmp/mrc-test.sock".into(),select:Selection{kinds:vec![Kind::Result,Kind::Text],components:vec!["mrc-run".into()], surfaces:vec![], fields:vec![]}}}
#[test]
fn selection_is_per_record_not_per_socket_type(){
 let target=target();target.validate().unwrap();assert!(target.selects("mrc-run",Kind::Result));assert!(!target.selects("mrc-turn",Kind::Result));assert!(!target.selects("mrc-run",Kind::Error));
 let mut all=target;all.select.components.clear();all.select.kinds.push(Kind::Error);assert!(all.selects("mrc-turn",Kind::Error));
}
#[test]
fn malformed_and_ambiguous_targets_are_rejected(){
 let good=target();assert!(validate_targets(&[good.clone(),good.clone()]).is_err());
 for path in ["relative","/tmp/a\0b"] {let mut bad=good.clone();bad.socket_path=path.into();assert!(bad.validate().is_err());}
 let mut bad=good.clone();bad.select.kinds.clear();assert!(bad.validate().is_err());
 let mut bad=good.clone();bad.select.kinds.push(Kind::Result);assert!(bad.validate().is_err());
 let mut bad=serde_json::to_value(&good).unwrap();bad["extra"]=json!(1);assert!(serde_json::from_value::<Target>(bad).is_err());
}
#[test]
fn envelope_has_no_legacy_channels(){
 let base=json!({"protocol":"mrc-component","version":1,"trace_id":trace(),"operation":"run","input":{},"config":{}});
 let request:Request<Value,Value>=serde_json::from_value(base.clone()).unwrap();request.validate().unwrap();assert!(request.output_targets.is_empty());assert_eq!(request.result_delivery,ResultDelivery::Stdout);
 for key in ["observation","error_socket"] {let mut bad=base.clone();bad[key]=json!({"socket_path":"/tmp/a"});assert!(serde_json::from_value::<Request<Value,Value>>(bad).is_err());}
 for key in ["output_targets","result_delivery"] {let mut bad=base.clone();bad[key]=Value::Null;assert!(serde_json::from_value::<Request<Value,Value>>(bad).is_err());}
}
#[test]
fn sessions_and_activity_ids_are_independent(){
 let target=target();let session=host::Registration{target:target.clone(),scope:host::Scope::Session{session_id:"work".into()}};
 assert!(session.matches(trace(),Some("work")));assert!(!session.matches(trace(),Some("other")));
 let all=host::Registration{target:target.clone(),scope:host::Scope::All};assert!(all.matches(trace(),None));
 let exact=host::Registration{target,scope:host::Scope::Activity{trace_id:trace()}};assert!(exact.matches(trace(),None));assert!(!exact.matches("12345678-1234-4234-8234-123456789abd".parse().unwrap(),Some("work")));
}
#[test]
fn service_control_contracts_are_explicit(){
 let request=host::Request{request_id:trace(),protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:trace(),command:host::Command::Register{presence_id:trace(),registration:host::Registration{target:target(),scope:host::Scope::All}}};request.validate().unwrap();
 let broker=broker::Request{request_id:trace(),protocol:broker::Protocol::MrcBroker,version:broker::VERSION,command:broker::Command::Open{target_id:"console.answers".into()}};broker.validate().unwrap();
 let record=Record{protocol:Protocol::Output,version:2,trace_id:trace(),timestamp_ms:1,target_id:"console.answers".into(),component:"mrc-run".into(),instance_id:"instance-1".into(),kind:Kind::Result,surface:"result".into(),values:std::collections::BTreeMap::from([(String::new(),json!({"text":"answer"}))])};record.validate().unwrap();
}

#[test]
fn socket_path_is_the_target_key_not_the_receiver_local_label(){
 let first=target();let mut second=first.clone();second.socket_path="/tmp/other.sock".into();
 validate_targets(&[first.clone(),second]).unwrap();
 let mut alias=first.clone();alias.id="other-label".into();assert!(validate_targets(&[first,alias]).is_err());
}
#[test]
fn obsolete_presence_and_control_versions_are_rejected(){
 let old=json!({"protocol":"mrc-host","request_id":"12345678-1234-4234-8234-123456789abc","version":2,"trace_id":trace(),"command":{"operation":"registrations"}});
 let old:host::Request=serde_json::from_value(old).unwrap();assert!(old.validate().is_err());
 let presence=json!({"protocol":"mrc-host","request_id":"12345678-1234-4234-8234-123456789abc","version":3,"trace_id":trace(),"command":{"operation":"present","target_ids":["monitor"]}});
 assert!(serde_json::from_value::<host::Request>(presence).is_err());
 let old=broker::Request{request_id:trace(),protocol:broker::Protocol::MrcBroker,version:1,command:broker::Command::List{}};
 assert!(old.validate().is_err());
 let remove=host::Request{request_id:trace(),protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:trace(),command:host::Command::Unregister{reference:host::RegistrationRef{socket_path:"/tmp/receiver.sock".into(),presence_id:trace(),registration_id:trace()}}};
 remove.validate().unwrap();
}

#[test]
fn host_presence_is_connection_owned_and_schema_versions_match() {
    let request = json!({"protocol":"mrc-host","request_id":"12345678-1234-4234-8234-123456789abc","version":host::VERSION,"trace_id":trace(),"command":{"operation":"acquire_presence"}});
    let decoded: host::Request = serde_json::from_value(request.clone()).unwrap();
    decoded.validate().unwrap();
    let mut old = request.clone(); old["version"] = json!(4);
    assert!(serde_json::from_value::<host::Request>(old).unwrap().validate().is_err());
    let mut renewal = request; renewal["command"] = json!({"operation":"renew_presence","presence_id":trace()});
    assert!(serde_json::from_value::<host::Request>(renewal).is_err());
    let reply = json!({"type":"presence","presence_id":trace()});
    assert!(serde_json::from_value::<host::Reply>(reply.clone()).is_ok());
    let mut lease = reply; lease["ttl_ms"] = json!(30_000);
    assert!(serde_json::from_value::<host::Reply>(lease).is_err());
    for schema in [schemars::schema_for!(host::Request), schemars::schema_for!(host::Response)] {
        let schema = serde_json::to_value(schema).unwrap();
        assert_eq!(schema["properties"]["version"]["const"], host::VERSION);
    }
}

#[test]
fn producer_routes_are_bounded_and_preserve_receiver_identity(){
 use protocol::validation::Validate;
 let mut value=serde_json::json!({"id":"viewer","socket_path":"/local.sock","producer_sockets":{"mrc-execute":"/remote.sock"},"select":{"kinds":["diagnostic"]}});
 let target:protocol::output::Target=serde_json::from_value(value.clone()).unwrap();target.validate().unwrap();assert_eq!(target.socket_path,"/local.sock");
 value["producer_sockets"]["mrc-execute"]=serde_json::json!("relative");
 assert!(serde_json::from_value::<protocol::output::Target>(value).unwrap().validate().is_err());
}

#[test]
fn ssh_output_connection_has_no_socket_names(){
 use protocol::interfaces::ssh;
 use mrc_wire_broker::broker;
 use protocol::validation::Validate;
 let mut value=serde_json::json!({"ssh_binary":"/usr/bin/ssh","config_file":"/ssh-config","destination":"server1"});
 serde_json::from_value::<ssh::Connection>(value.clone()).unwrap().validate().unwrap();
 value["remote_socket"]=serde_json::json!("/should-not-be-in-profile");assert!(serde_json::from_value::<ssh::Connection>(value).is_err());
 let request=serde_json::json!({"protocol":"mrc-broker","request_id":"12345678-1234-4234-8234-123456789abc","version":broker::VERSION,"command":{"operation":"route","target_id":"viewer","socket_path":"/local.sock","connection":{"ssh_binary":"/usr/bin/ssh","config_file":"/ssh-config","destination":"-invalid"}}});
 assert!(protocol::codec::decode::<broker::Request>(&serde_json::to_vec(&request).unwrap(),broker::MAX_CONTROL).is_err());
}
