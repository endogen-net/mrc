use mrc_wire_entry::{wizard_live as w, wizard as attachment};
use mrc_discovery_protocol::validation::Validate;
use serde_json::json;
#[test]
fn wizard_semantics_are_owner_reply_commands_not_attachment_messages(){
    let description=w::description();description.validate().unwrap();
    assert_eq!(description.component,"wizard");assert_eq!(description.commands().unwrap().len(),5);
    for command in [w::Command::Submit{text:"hello".into()},w::Command::Context {},w::Command::Clear {},w::Command::Cancel {},w::Command::Stop {}] {
        let op=command.operation();let capability=description.commands().unwrap().into_iter().find(|c|c.operation==op).unwrap();
        assert_eq!(capability.live_outcome().unwrap(),"owner_reply");
        command.validate().unwrap();
        jsonschema::validator_for(&capability.request_schema()).unwrap().validate(&serde_json::to_value(&command).unwrap()).unwrap();
        let reply=match command {w::Command::Submit{..}=>w::Result::Queued {},w::Command::Context {}=>w::Result::Context{text:"prepared".into()},w::Command::Clear {}=>w::Result::Cleared {},w::Command::Cancel {}=>w::Result::CancellationRequested{active:true,pending_removed:false},w::Command::Stop {}=>w::Result::StopRequested {}};
        command.validate_result(&reply).unwrap();
        jsonschema::validator_for(&description.response_schema(op).unwrap().unwrap()).unwrap().validate(&serde_json::to_value(reply).unwrap()).unwrap();
        assert!(serde_json::from_value::<attachment::HostRequest>(json!({"operation":op,"text":"hello"})).is_err());
    }
    assert!(w::Command::Submit{text:" ".into()}.validate().is_err());
    assert!(w::Command::Context {}.validate_result(&w::Result::StopRequested {}).is_err());
    assert!(serde_json::from_value::<w::Command>(json!({"type":"context","instance_id":"another"})).is_err());
}
