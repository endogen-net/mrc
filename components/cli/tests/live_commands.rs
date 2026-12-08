fn reference(n:u64)->protocol::interfaces::mailbox::Reference{protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:n.try_into().unwrap()}}
use mrc_cli::{command_frontend::{Catalogue,Resolution},live::{Commands,Delivery}};
use protocol::interfaces::mailbox::LiveDescription;
use serde_json::json;

fn description()->LiveDescription {
 LiveDescription{response:None,max_response_bytes:None,component:"widget".into(),interface:"widget-control".into(),version:1,
  schema:json!({"oneOf":[{"type":"object","description":"Resize the running widget.","x-mrc-command":true,"x-mrc-outcome":"receipt_only",
   "properties":{"type":{"const":"resize"},"size":{"type":"integer","minimum":1}},
   "required":["type","size"],"additionalProperties":false}]})}
}
fn commands()->Commands {
 Commands::bound("widget".into(),mrc_cli::client::trace(),reference(1),description(),Delivery::Mailbox("/unused/socket".into())).unwrap()
}
#[test]
fn unfamiliar_live_commands_use_owner_schema_without_host_or_run() {
 let mut catalogue=Catalogue::default();catalogue.bind_live(commands()).unwrap();
 assert_eq!(catalogue.completions()["/live widget"],["resize"]);
 assert!(!catalogue.independent("/live widget resize"));
 let Some(Resolution::Display(help))=catalogue.resolve("/live widget") else{panic!("help")};
 assert!(help.contains("Resize the running widget"));
 assert!(matches!(catalogue.resolve(r#"/live widget resize {"size":4}"#),Some(Resolution::Invoke(_))));
 for input in [r#"{"type":"resize","size":4}"#,r#"{"size":3,"size":4}"#] {
  assert!(matches!(catalogue.resolve(&format!("/live widget resize {input}")),Some(Resolution::Display(_))));
 }
 for input in [r#"{"size":0}"#,r#"{"size":"bad"}"#] {
  assert!(matches!(catalogue.resolve(&format!("/live widget resize {input}")),Some(Resolution::Invoke(_))));
 }
 assert!(matches!(catalogue.resolve("/live widget future_operation {}"),Some(Resolution::Invoke(_))));
 catalogue.unbind_live();assert!(catalogue.completions().is_empty());
 assert!(matches!(catalogue.resolve(r#"/live widget resize {"size":4}"#),Some(Resolution::Display(_))));
}
#[test]
fn owner_mismatch_is_rejected_and_independent_removal_does_not_reserve_live_name() {
 assert!(Commands::bound("wrong".into(),mrc_cli::client::trace(),reference(1),description(),Delivery::Mailbox("/unused/socket".into())).is_err());
 let mut catalogue=Catalogue::default();catalogue.unbind("widget");
 assert!(!catalogue.independent("/live widget resize {}"));
 assert!(catalogue.bind_live(commands()).is_ok());
}

#[test]
fn local_binding_survives_runtime_replacement_and_explicit_targets_never_retarget(){
 use protocol::interfaces::cli as c;
 let mut catalogue=Catalogue::default();let id=mrc_cli::client::trace();let other=mrc_cli::client::trace();
 catalogue.bind_local(id,c::live_description()).unwrap();
 let request=format!("/live --instance {id} cli future_reasoning_set high");
 let Some(Resolution::Invoke(captured))=catalogue.resolve(&request)else{panic!("local binding")};
 assert_eq!(captured.local_payload().unwrap(),json!({"type":"future_reasoning_set","effort":"high"}));
 catalogue.replace_live(vec![Commands::bound("cli".into(),id,reference(1),c::live_description(),Delivery::Mailbox("/unused".into())).unwrap()]).unwrap();
 assert!(matches!(catalogue.resolve(&request),Some(Resolution::Invoke(call)) if call.local_payload().is_some()));
 catalogue.replace_live(vec![Commands::bound("cli".into(),other,reference(1),c::live_description(),Delivery::Mailbox("/unused".into())).unwrap()]).unwrap();
 assert!(matches!(catalogue.resolve("/live cli detach"),Some(Resolution::Display(text)) if text.contains("Ambiguous")));
 assert!(matches!(catalogue.resolve(&request),Some(Resolution::Invoke(call)) if call.local_payload().is_some()));
 assert!(matches!(catalogue.resolve(&format!("/live --instance {} cli detach",mrc_cli::client::trace())),Some(Resolution::Display(_))));
 assert!(catalogue.resolve("/quit").is_none());assert!(catalogue.resolve("/cli detach").is_none());
 catalogue.unbind_live();assert!(matches!(catalogue.resolve("/live cli detach"),Some(Resolution::Invoke(_))));
 assert_eq!(captured.local_payload().unwrap()["effort"],"high");
 assert!(captured.render_local(Ok(json!({"invented":true}))).contains("dependency_error"));
}
