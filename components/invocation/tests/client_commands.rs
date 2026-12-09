//! Independent discovery and invocation have no Host, Submit or model dependency.
use protocol::{interfaces::invocation::{Address,Endpoint,Discovery as DiscoveryArgs}, interfaces::ssh::Connection, validation::Validate};
use mrc_wire_session::state;
use serde_json::{Value,json};
use std::{io::Write,process::{Command,Stdio}};

fn endpoint(command:&str,args:Vec<String>)->Endpoint {
    Endpoint::new(Address{command:command.into(),args,ssh:None,discovery:None})
}
fn arguments(command:&Command)->Vec<String> {
    command.get_args().map(|a|a.to_str().unwrap().to_string()).collect()
}

#[test]
fn default_discovery_uses_execution_address_but_not_execution_arguments() {
    let endpoint=endpoint("/bin/echo",vec!["invoke".into()]);
    let command=mrc_invocation::describe_command(&endpoint,None).unwrap();
    assert_eq!(command.get_program(),"/bin/echo");
    assert_eq!(arguments(&command),["describe","--json"]);
}

#[test]
fn client_discovery_keeps_its_own_arguments_and_does_not_inherit_execution_discovery() {
    let mut endpoint=endpoint("/remote-local/not-runnable-here",vec!["invoke".into()]);
    endpoint.discovery=Some(DiscoveryArgs{args:vec!["wrong-description".into()],invocation:vec!["invoke".into()]});
    endpoint.client=Some(Address{command:"/bin/echo".into(),args:vec!["different-invoke".into()],ssh:None,
        discovery:Some(DiscoveryArgs{args:vec!["client-description".into()],invocation:vec!["invoke".into()]})});
    let output=mrc_invocation::describe_command(&endpoint,None).unwrap().output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(),"client-description\n");
    assert_eq!(endpoint.command.to_str().unwrap(),"/remote-local/not-runnable-here");
}

#[test]
fn failed_client_discovery_never_invokes_the_working_execution_route() {
    let directory=tempfile::tempdir().unwrap();
    let mut endpoint=endpoint("/bin/echo",vec![]);
    endpoint.client=Some(Address{command:directory.path().join("missing"),args:vec![],ssh:None,discovery:None});
    assert!(mrc_invocation::describe_command(&endpoint,None).unwrap().output().is_err());
}

#[test]
fn remote_client_discovery_uses_only_explicit_client_ssh_configuration() {
    let mut endpoint=endpoint("/remote-local/state",vec!["invoke".into()]);
    endpoint.client=Some(Address{command:"/remote-local/state".into(),args:vec!["invoke".into()],
        discovery:None,ssh:Some(Connection{ssh_binary:"/usr/bin/ssh".into(),destination:"state-host".into(),config_file:"/client/ssh.conf".into()})});
    let command=mrc_invocation::describe_command(&endpoint,None).unwrap();
    let args=arguments(&command);
    assert_eq!(command.get_program(),"/usr/bin/ssh");
    assert!(args.windows(2).any(|a|a==["-F","/client/ssh.conf"]));
    assert!(args.iter().any(|a|a=="state-host"));
    assert!(args.last().unwrap().ends_with("'/remote-local/state' 'describe' '--json'"));
}

fn exchange(endpoint:&Endpoint,operation:&str,input:Value,database:&std::path::Path)->Value {
    let trace=uuid::Uuid::new_v4().to_string();
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":trace,
        "operation":operation,"input":input,"config":{"database_path":database}});
    let selected=endpoint.client_endpoint();
    let mut command=mrc_invocation::command(&selected.command,&selected.args,selected.ssh.as_ref(),None).unwrap();
    let mut child=command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut frame=serde_json::to_vec(&request).unwrap(); frame.push(b'\n');
    child.stdin.take().unwrap().write_all(&frame).unwrap();
    let output=child.wait_with_output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    let product:protocol::component::Product<Value>=serde_json::from_slice(&output.stdout).unwrap();
    product.validate().unwrap();
    assert_eq!(serde_json::to_value(&product.trace_id).unwrap(),json!(trace));
    assert_eq!(product.version,1);
    product.result
}

#[test]
#[ignore="requires explicit source-built MRC_TEST_STATE_BIN; optional MRC_TEST_STATE_CLIENT JSON address"]
fn real_state_description_and_history_query_without_host_or_submit() {
    let binary=std::env::var("MRC_TEST_STATE_BIN").expect("explicit State binary");
    let directory=tempfile::tempdir().unwrap();
    let database=directory.path().join("state.sqlite");
    let mut endpoint=endpoint("/remote-local/unreachable-from-client",vec!["invoke".into()]);
    endpoint.client=Some(match std::env::var("MRC_TEST_STATE_CLIENT") {
        Ok(value)=>serde_json::from_str(&value).unwrap(),
        Err(_)=>Address{command:binary.into(),args:vec!["invoke".into()],ssh:None,discovery:None},
    });
    let output=mrc_invocation::describe_command(&endpoint,None).unwrap().output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    let discovery:protocol::Discovery=serde_json::from_slice(&output.stdout).unwrap();
    discovery.validate().unwrap();
    assert_eq!(discovery.component.role,Some(protocol::ComponentRole::State));
    let commands=discovery.contracts[0].commands().unwrap();
    assert!(commands.iter().any(|c|c.operation=="history_index"));
    assert!(!database.exists(),"discovery must not initialize State");
    assert_eq!(exchange(&endpoint,"database_status",json!({}),&database),json!({"exists":false}));
    exchange(&endpoint,"database_init",json!({}),&database);
    assert_eq!(exchange(&endpoint,"database_status",json!({}),&database),json!({"exists":true}));
    let scope=exchange(&endpoint,"scope_create",json!({}),&database);
    let result=exchange(&endpoint,"history_index",json!({"scope_id":scope["scope_id"],
        "after_ordinal":0,"through_ordinal":null,"offset":null}),&database);
    let result:state::HistoryIndexResult=serde_json::from_value(result).unwrap();
    assert_eq!(result.count,0);
}
