//! The frontend dispatches an owner operation it has no compiled knowledge of.
#![cfg(unix)]
fn reference(n:u64)->protocol::interfaces::mailbox::Reference{protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:n.try_into().unwrap()}}
mod common;
use mrc_cli::component_commands::Commands;
use protocol::interfaces::invocation::{Address, Endpoint};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn discovery_replacement_preserves_independent_and_rejects_partial_updates(){
    use mrc_cli::{command_frontend::Catalogue,live::{Commands as Live,Delivery}};
    let (_dir,endpoint)=fixture(description(),"failure");let mut catalogue=Catalogue::default();
    catalogue.bind(Commands::discover(&endpoint,"mrc-fixture").await.unwrap(),json!({"store":"selected"})).unwrap();
    let id=mrc_cli::client::trace();
    let live=||Live::bound("run".into(),id,reference(1),protocol::interfaces::run::live_description(),Delivery::Mailbox("/not-used".into())).unwrap();
    catalogue.replace_live(vec![live()]).unwrap();let before=catalogue.completions();
    assert!(catalogue.replace_live(vec![live(),live()]).is_err());assert_eq!(catalogue.completions(),before);
    catalogue.replace_live(vec![]).unwrap();assert!(catalogue.completions().contains_key("/bin fixture"));assert!(!catalogue.completions().contains_key("/live run"));
}

fn description() -> Value {
    let mut discovery = common::goal_discovery();
    discovery["component"]["id"] = json!("mrc-fixture");
    let contract = &mut discovery["contracts"][0];
    contract["id"] = json!("mrc-fixture");
    contract["owner"] = json!("fixture");
    contract["request"] = json!({"oneOf":[{
        "type":"object","additionalProperties":false,
        "properties":{"protocol":{"const":"mrc-component"},"version":{"const":1},
            "trace_id":{"type":"string"},"request_id":{"type":"string"},"operation":{"const":"inspect_widget"},
            "input":{"type":"object","properties":{"number":{"type":"integer"},"nested":{"type":"object","properties":{"x":{"type":"integer"}},"additionalProperties":false}},
                "required":["number"],"additionalProperties":false,"x-mrc-outcome":"receipt_only",
                "description":"Inspect a widget without model work."},
            "config":{"type":"object","properties":{"store":{"type":"string"}},
                "required":["store"],"additionalProperties":false}},
        "required":["protocol","version","trace_id","operation","input","config"]
    }]});
    contract["response"]["x-mrc-operation-results"] = json!({"inspect_widget":{
        "type":"object","properties":{"answer":{"type":"integer"}},
        "required":["answer"],"additionalProperties":false}});
    discovery
}

fn fixture(discovery: Value, mode: &str) -> (tempfile::TempDir, Endpoint) {
    let dir = tempfile::tempdir().unwrap();
    let command = dir.path().join("component");
    let script = r#"#!/usr/bin/python3
import json,pathlib,sys
r=json.loads(sys.stdin.readline())
with pathlib.Path(__file__).with_suffix('.calls').open('a') as out:
 out.write(r['operation']+'\n')
if MODE=='failure':
 sys.exit(1)
if MODE=='wait':
 import socket
 with socket.socket(socket.AF_UNIX) as gate:
  gate.connect(str(pathlib.Path(__file__).with_suffix('.sock')))
  gate.sendall(b'ready')
  gate.recv(1)
result={'answer':r['input']['number']}
if MODE=='bad-result': result={'answer':'not an integer'}
if MODE=='correlation': r['request_id']='wrong'
print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],
 'request_id':r['request_id'],'result':result}))
"#.replace("MODE", &format!("{mode:?}"));
    std::fs::write(&command, common::advertise(&script, &discovery)).unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o700)).unwrap();
    (dir, Endpoint::new(Address { command, args: vec![], ssh: None, discovery: None }))
}

#[tokio::test]
async fn independent_command_wait_has_no_invented_execution_deadline() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (dir, endpoint) = fixture(description(), "wait");
    let listener = tokio::net::UnixListener::bind(dir.path().join("component.sock")).unwrap();
    let commands = Commands::discover(&endpoint, "mrc-fixture").await.unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let selected = cancel.clone();
    let call = tokio::spawn(async move {
        commands.call_cancellable("inspect_widget", json!({"number":37}),
            json!({"store":"selected"}), mrc_cli::client::trace(), &selected).await
    });
    let (mut gate, _) = listener.accept().await.unwrap();
    let mut ready = [0; 5];
    gate.read_exact(&mut ready).await.unwrap();
    assert_eq!(&ready, b"ready");
    // Advance only after the real child is running. No wall-clock long wait.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(91)).await;
    tokio::task::yield_now().await;
    let cancelled = cancel.is_cancelled();
    let finished = call.is_finished();
    tokio::time::resume();
    assert!(!cancelled, "the frontend imposed a deadline on owner work");
    assert!(!finished, "the component has not produced its result yet");
    gate.write_all(b"x").await.unwrap();
    assert_eq!(call.await.unwrap().unwrap(), json!({"answer":37}));
    assert_eq!(std::fs::read_to_string(dir.path().join("component.calls")).unwrap(), "inspect_widget\n");
}

#[tokio::test]
async fn independent_command_wait_remains_explicitly_cancellable_without_replay() {
    use tokio::io::AsyncReadExt;
    use mrc_cli::command_frontend::{Catalogue, Resolution};
    let (dir, endpoint) = fixture(description(), "wait");
    let listener = tokio::net::UnixListener::bind(dir.path().join("component.sock")).unwrap();
    let commands = Commands::discover(&endpoint, "mrc-fixture").await.unwrap();
    let mut catalogue = Catalogue::default();
    catalogue.bind(commands, json!({"store":"selected"})).unwrap();
    let Resolution::Invoke(invocation) = catalogue.resolve(r#"/bin fixture inspect_widget {"number":37}"#).unwrap() else {
        panic!("expected an independent command");
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let call = tokio::spawn(invocation.execute_cancellable(cancel.clone()));
    let (mut gate, _) = listener.accept().await.unwrap();
    gate.read_exact(&mut [0; 5]).await.unwrap();
    cancel.cancel();
    let rendered = call.await.unwrap();
    assert!(rendered.contains("effects unconfirmed; inspect before retrying"), "{rendered}");
    assert_eq!(std::fs::read_to_string(dir.path().join("component.calls")).unwrap(), "inspect_widget\n");
}

#[tokio::test]
async fn hierarchical_help_lists_only_base_commands_then_owner_operations_without_invocation() {
    use mrc_cli::command_frontend::Catalogue;
    let (directory, endpoint) = fixture(common::auth_discovery(), "failure");
    let mut catalogue = Catalogue::default();
    catalogue.bind_endpoint("auth", Commands::configured(endpoint, "auth"), json!({}));
    let base = catalogue.help("");
    assert!(base.contains("/quota") && base.contains("/live"));
    assert!(!base.contains("/bin auth"));
    assert!(catalogue.help("bin").contains("/bin auth"));
    assert!(!base.contains("account_query"));
    assert!(!base.contains("/mrc-"));
    catalogue.describe_owner("auth").await.unwrap();
    for name in ["bin auth", "/bin auth"] {
        let help = catalogue.help(name);
        assert!(help.contains("/bin auth OPERATION"), "{help}");
        assert!(help.contains("account_query"), "{help}");
        let schema = catalogue.help(&format!("{name} account_query"));
        assert!(schema.contains("Owner request schema"), "{schema}");
        assert!(schema.contains("account"), "{schema}");
    }
    assert!(catalogue.help("stats").contains("Use /help"));
    for name in ["absent", "mrc-auth", "auth invented", "auth account_query extra"] {
        assert!(!catalogue.help(name).is_empty());
    }
    assert!(!directory.path().join("component.calls").exists());
    assert!(matches!(catalogue.resolve("/bin mrc-auth account_query {}"), Some(mrc_cli::command_frontend::Resolution::Display(_))));
}

#[tokio::test]
async fn unprefixed_goal_operations_share_the_namespace_without_consuming_selection_aliases() {
    use mrc_cli::command_frontend::{Catalogue, Resolution};
    let (directory, endpoint) = fixture(common::goal_discovery(), "failure");
    let mut catalogue = Catalogue::default();
    catalogue.bind(Commands::discover(&endpoint, "mrc-goal").await.unwrap(), json!({"database_path":"selected"})).unwrap();
    assert_eq!(catalogue.completions().keys().map(String::as_str).collect::<Vec<_>>(), ["/bin goal"]);
    assert!(!matches!(catalogue.resolve("/bin goal"),Some(Resolution::Invoke(_))));
    assert!(matches!(catalogue.resolve("/bin goal future_operation {}"),Some(Resolution::Invoke(_))));
    assert!(catalogue.help("bin goal").contains("goal_get"));
    assert!(catalogue.help("bin goal goal_get").contains("Owner request schema"));
    assert!(matches!(catalogue.resolve(r#"/bin goal goal_get {"goal":{"name":"example"}}"#), Some(Resolution::Invoke(_))));
    assert!(matches!(catalogue.resolve("/bin mrc-goal goal_get {}"), Some(Resolution::Display(_))));
    assert!(!directory.path().join("component.calls").exists());
}

#[tokio::test]
async fn interactive_catalogue_resolves_owner_help_and_unfamiliar_operations() {
    use mrc_cli::command_frontend::{Catalogue, Resolution};
    let (directory, endpoint) = fixture(description(), "ok");
    let commands = Commands::discover(&endpoint, "mrc-fixture").await.unwrap();
    let mut catalogue = Catalogue::default();
    catalogue.bind(commands, json!({"store":"selected-resource"})).unwrap();
    assert_eq!(catalogue.completions()["/bin fixture"], ["inspect_widget"]);
    let Some(Resolution::Display(help)) = catalogue.resolve("/bin fixture") else { panic!("help") };
    assert!(help.contains("Inspect a widget"));
    let Some(Resolution::Display(help)) = catalogue.resolve("/bin fixture inspect_widget --help") else { panic!("schema") };
    assert!(help.contains("integer"));
    assert!(!help.contains("selected-resource"));
    assert!(matches!(catalogue.resolve("/bin goal some-name"),Some(Resolution::Display(_))));
    let Some(Resolution::Invoke(call)) = catalogue.resolve(r#"/bin fixture inspect_widget {"number":37}"#) else { panic!("invocation") };
    let result = call.execute().await;
    assert!(result.contains(r#""answer": 37"#), "{result}");
    assert_eq!(std::fs::read_to_string(directory.path().join("component.calls")).unwrap(), "inspect_widget\n");
}

#[tokio::test]
async fn interactive_catalogue_rejects_syntax_but_leaves_operation_validation_to_owners() {
    use mrc_cli::command_frontend::{Catalogue, Resolution};
    let (directory, endpoint) = fixture(description(), "ok");
    let mut catalogue = Catalogue::default();
    catalogue.bind(Commands::discover(&endpoint, "mrc-fixture").await.unwrap(), json!({"store":"ok"})).unwrap();
    for command in ["/bin absent inspect_widget {}", "/bin fixture inspect_widget []", "/bin fixture inspect_widget {",
        r#"/bin fixture inspect_widget {"number":1,"number":2}"#,
        r#"/bin fixture inspect_widget {"number":1,"nested":{"x":1,"x":2}}"#,
        "/bin fixture inspect_widget {} {}"] {
        assert!(matches!(catalogue.resolve(command), Some(Resolution::Display(_))), "{command}");
    }
    for command in ["/bin fixture invented {}","/bin fixture inspect_widget {}",r#"/bin fixture inspect_widget {"number":"bad"}"#] {
        assert!(matches!(catalogue.resolve(command),Some(Resolution::Invoke(_))),"{command}");
    }
    assert!(!directory.path().join("component.calls").exists());
    let duplicate = Commands::discover(&endpoint, "mrc-fixture").await.unwrap();
    assert!(catalogue.bind(duplicate, json!({"store":"wrong"})).is_err());
}

#[tokio::test]
async fn interactive_catalogue_does_not_replay_a_lost_result() {
    use mrc_cli::command_frontend::{Catalogue, Resolution};
    let (directory, endpoint) = fixture(description(), "failure");
    let mut catalogue = Catalogue::default();
    catalogue.bind(Commands::discover(&endpoint, "mrc-fixture").await.unwrap(), json!({"store":"ok"})).unwrap();
    let Some(Resolution::Invoke(call)) = catalogue.resolve(r#"/bin fixture inspect_widget {"number":37}"#) else { panic!("call") };
    let output = call.execute().await;
    assert!(output.contains("effects unconfirmed"), "{output}");
    assert_eq!(std::fs::read_to_string(directory.path().join("component.calls")).unwrap(), "inspect_widget\n");
}

#[tokio::test]
async fn unfamiliar_owner_operation_supplies_help_and_dispatch_without_a_switch() {
    let (dir, endpoint) = fixture(description(), "ok");
    let commands = Commands::discover(&endpoint, "mrc-fixture").await.unwrap();
    let catalogue = commands.commands();
    assert_eq!(catalogue.len(), 1);
    assert_eq!(catalogue[0].operation, "inspect_widget");
    assert!(catalogue[0].help.contains("widget"));
    assert!(!dir.path().join("component.calls").exists());
    assert_eq!(commands.call(catalogue[0].operation, json!({"number":37}),
        json!({"store":"explicit"}), mrc_cli::client::trace()).await.unwrap(), json!({"answer":37}));
    assert_eq!(std::fs::read_to_string(dir.path().join("component.calls")).unwrap(), "inspect_widget\n");
}

#[tokio::test]
async fn configured_address_invokes_without_discovery_or_an_operation_allowlist() {
    // This executable deliberately has no usable discovery. Calls still work.
    let (dir, endpoint) = fixture(json!({"not_a_discovery":true}), "ok");
    let commands = Commands::configured(endpoint, "mrc-fixture");
    for operation in ["missing", "formerly_unexposed", "inspect_widget"] {
        assert_eq!(commands.call(operation,json!({"number":37}),json!({}),mrc_cli::client::trace()).await.unwrap(),json!({"answer":37}));
    }
    assert_eq!(std::fs::read_to_string(dir.path().join("component.calls")).unwrap(),"missing\nformerly_unexposed\ninspect_widget\n");
}

#[tokio::test]
async fn explicit_help_checks_identity_but_addressing_needs_no_result_description() {
    let (dir,endpoint)=fixture(description(),"ok");
    assert!(Commands::discover(&endpoint,"mrc-other").await.is_err());
    assert!(!dir.path().join("component.calls").exists());
    let mut missing_result=description();
    missing_result["contracts"][0]["response"]["x-mrc-operation-results"]=json!({});
    let (dir,endpoint)=fixture(missing_result,"ok");
    let commands=Commands::discover(&endpoint,"mrc-fixture").await.unwrap();
    assert_eq!(commands.call("inspect_widget",json!({"number":37}),json!({}),mrc_cli::client::trace()).await.unwrap(),json!({"answer":37}));
    assert_eq!(std::fs::read_to_string(dir.path().join("component.calls")).unwrap(),"inspect_widget\n");
}

#[tokio::test]
async fn client_route_is_used_for_both_description_and_call() {
    let (dir, mut endpoint) = fixture(description(), "ok");
    endpoint.client = Some(Address { command: endpoint.command.clone(), args: endpoint.args.clone(),
        ssh: None, discovery: None });
    endpoint.command = "/remote-local/not-present-here".into();
    let commands = Commands::discover(&endpoint, "mrc-fixture").await.unwrap();
    assert_eq!(commands.call("inspect_widget", json!({"number":37}), json!({"store":"x"}),
        mrc_cli::client::trace()).await.unwrap(), json!({"answer":37}));
    assert!(dir.path().join("component.calls").exists());
}

#[tokio::test]
async fn failed_or_invalid_products_are_uncertain_and_never_replayed() {
    for mode in ["failure", "bad-result", "correlation"] {
        let (dir, endpoint) = fixture(description(), mode);
        let commands = Commands::discover(&endpoint, "mrc-fixture").await.unwrap();
        let failure = commands.call("inspect_widget", json!({"number":37}), json!({"store":"x"}),
            mrc_cli::client::trace()).await.unwrap_err();
        assert!(failure.uncertain);
        assert_eq!(std::fs::read_to_string(dir.path().join("component.calls")).unwrap(), "inspect_widget\n");
    }
}

#[tokio::test]
#[ignore="requires explicit MRC_TEST_GOAL_BIN; optional MRC_TEST_GOAL_CLIENT JSON address"]
async fn real_goal_existing_alias_adapter_uses_discovery_without_host() {
    use protocol::interfaces::goal::{GoalDefinition, Operation, Selector, StatusFilter};
    let binary = std::env::var("MRC_TEST_GOAL_BIN").expect("explicit Goal binary");
    let directory = tempfile::tempdir().unwrap();
    let endpoint = Endpoint { command: "/remote-local/not-on-client".into(), args: vec!["invoke".into()],
        discovery: None, ssh: None, client: Some(match std::env::var("MRC_TEST_GOAL_CLIENT") {
            Ok(value) => serde_json::from_str(&value).unwrap(),
            Err(_) => Address { command: binary.into(), args: vec!["invoke".into()], ssh: None, discovery: None },
        }) };
    let goals = mrc_cli::goals::Goals { endpoint, database: directory.path().join("goals.sqlite").to_str().unwrap().into() };
    let trace = mrc_cli::client::trace();
    goals.call(Operation::DatabaseInit { create_only:true }, trace).await.unwrap();
    assert_eq!(goals.call(Operation::DefaultGet {}, trace).await.unwrap(), json!({"goal":null}));
    let definition: GoalDefinition = serde_json::from_value(json!({"name":"/projects/command-check",
        "instructions":"isolated existing command verification","locations":[],"scope_id":"fixture-scope",
        "runtime_ref":"fixture","account":"fixture","model":"fixture","reasoning_effort":"low"})).unwrap();
    let created = goals.call(Operation::GoalCreate { definition }, trace).await.unwrap();
    let goal = &created["goal"];
    let selector = Selector::Id { id:goal["id"].as_str().unwrap().into() };
    assert_eq!(serde_json::to_value(goals.resolve("/projects/command-check").await.unwrap()).unwrap(), *goal);
    assert_eq!(goals.list().await.unwrap().len(),1);
    let deactivated = goals.call(Operation::GoalActiveSet { goal:selector.clone(), active:false,
        expected_revision:goal["revision"].as_i64().unwrap() }, trace).await.unwrap();
    assert_eq!(deactivated["goal"]["active"],false);
    assert!(goals.list().await.unwrap().is_empty());
    assert_eq!(goals.list_status(StatusFilter::Inactive).await.unwrap().len(),1);

}

#[tokio::test]
#[ignore="requires explicit MRC_TEST_STATE_BIN; optional MRC_TEST_STATE_CLIENT JSON address"]
async fn real_state_discovered_queries_use_the_same_client_route_without_host() {
    let binary = std::env::var("MRC_TEST_STATE_BIN").expect("explicit State binary");
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("state.sqlite");
    let endpoint = Endpoint { command: "/remote-local/not-on-client".into(), args: vec!["invoke".into()],
        discovery: None, ssh: None, client: Some(match std::env::var("MRC_TEST_STATE_CLIENT") {
            Ok(value) => serde_json::from_str(&value).unwrap(),
            Err(_) => Address { command: binary.into(), args: vec!["invoke".into()], ssh: None, discovery: None },
        }) };
    let commands = Commands::discover(&endpoint, "mrc-state").await.unwrap();
    assert!(commands.commands().iter().any(|command| command.operation == "database_status"));
    assert!(!database.exists());
    let config = json!({"database_path":database});
    let result = commands.call("database_status", json!({}), config.clone(), mrc_cli::client::trace()).await.unwrap();
    assert_eq!(result, json!({"exists":false}));
    assert!(!database.exists(), "read-only status must not initialize State");
    // Fixture allocation uses State's ordinary public interface, not its DB.
    let selected = endpoint.client_endpoint();
    use std::{io::Write, process::Stdio};
    let mut child = mrc_invocation::command(&selected.command, &selected.args, selected.ssh.as_ref(), None).unwrap()
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let request = json!({"protocol":"mrc-component","version":1,"trace_id":mrc_cli::client::trace(),
        "operation":"database_init","input":{},"config":config});
    child.stdin.take().unwrap().write_all(format!("{request}\n").as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(commands.call("database_status", json!({}), config.clone(), mrc_cli::client::trace()).await.unwrap(),
        json!({"exists":true}));
    // The exact interactive resolver/help/renderer also works without Host and
    // cannot accidentally invoke the deliberately unusable execution address.
    use mrc_cli::command_frontend::{Catalogue, Resolution};
    let mut catalogue = Catalogue::default();
    catalogue.bind(commands, config).unwrap();
    let Some(Resolution::Invoke(query)) = catalogue.resolve("/bin state database_status {}") else {panic!("query")};
    assert!(query.execute().await.contains(r#""exists": true"#));
}

#[tokio::test]
#[ignore="requires explicit MRC_TEST_BIN_DIR containing matching source-built clients"]
async fn real_auth_and_existing_service_adapters_bind_without_starting_services() {
    let binaries=std::path::PathBuf::from(std::env::var("MRC_TEST_BIN_DIR").expect("source-built binaries"));
    for (binary,owner,operation) in [
        ("mrc-host-client","mrc-host-client","queue_status"),
        ("mrc-broker-client","mrc-broker-client","endpoint_list"),
        ("mrc-submit","mrc-submit","queue"),
        ("mrc-auth","auth","status"),
    ] {
        let endpoint=Endpoint::new(Address{command:binaries.join(binary),args:vec!["invoke".into()],ssh:None,discovery:None});
        let commands=Commands::discover(&endpoint,owner).await.unwrap();
        assert!(commands.commands().iter().any(|c|c.operation==operation),"{owner}");
        if owner=="auth" {
            assert!(!commands.commands().iter().any(|c|c.operation=="credentials"));
            let directory=tempfile::tempdir().unwrap();
            std::fs::set_permissions(directory.path(),std::fs::Permissions::from_mode(0o700)).unwrap();
            commands.call("status",json!({}),json!({"directory":directory.path()}),mrc_cli::client::trace()).await.unwrap();
        }
    }
}

fn live_fixture(instance: protocol::TraceId) -> mrc_cli::live::Commands {
    mrc_cli::live::Commands::bound("fixture".into(), instance,reference(1),
        protocol::interfaces::mailbox::LiveDescription{response:None,max_response_bytes:None, component: "fixture".into(), interface: "fixture-control".into(), version: 1,
            schema: json!({"oneOf":[{"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only",
                "properties":{"type":{"const":"inspect_widget"},"number":{"type":"integer"}},
                "required":["type","number"],"additionalProperties":false}]}) },
        mrc_cli::live::Delivery::Mailbox("/unused/live-fixture".into())).unwrap()
}

#[tokio::test]
async fn same_owner_and_operation_coexist_by_access_and_exact_instance_without_overwrite() {
    use mrc_cli::command_frontend::{BindingId, Catalogue, Resolution};
    use protocol::commands::Access;
    let (directory, endpoint) = fixture(description(), "ok");
    let mut catalogue = Catalogue::default();
    catalogue.bind(Commands::discover(&endpoint, "mrc-fixture").await.unwrap(), json!({"store":"original"})).unwrap();
    let first = mrc_cli::client::trace(); let second = mrc_cli::client::trace();
    catalogue.bind_live(live_fixture(first)).unwrap();
    catalogue.bind_live(live_fixture(second)).unwrap();
    assert!(catalogue.bind_live(live_fixture(first)).is_err());
    assert_eq!(catalogue.completions()["/bin fixture"], ["inspect_widget"]);
    assert!(matches!(catalogue.resolve(r#"/live fixture inspect_widget {"number":3}"#), Some(Resolution::Display(_))));
    let captured = catalogue.invocation(Access::Live, "fixture", Some(first), Some(("fixture-control", 1)), "inspect_widget", json!({"number":3})).unwrap();
    assert_eq!(captured.binding(), &BindingId::Live { instance:first, interface:"fixture-control".into(), version:1 });
    for (owner, instance, interface) in [("wrong",first,("fixture-control",1)), ("fixture",mrc_cli::client::trace(),("fixture-control",1)),
        ("fixture",first,("wrong",1)), ("fixture",first,("fixture-control",2))] {
        assert!(catalogue.invocation(Access::Live, owner, Some(instance), Some(interface), "inspect_widget", json!({"number":3})).is_err());
    }
    assert!(catalogue.invocation(Access::Live,"fixture",None,None,"inspect_widget",json!({"number":3})).is_err());
    assert!(catalogue.invocation(Access::Bin,"fixture",Some(first),None,"inspect_widget",json!({"number":3})).is_err());
    let bin = catalogue.invocation(Access::Bin,"fixture",None,Some(("mrc-fixture",1)),"inspect_widget",json!({"number":3})).unwrap();
    assert!(bin.execute().await.contains(r#""answer": 3"#));
    catalogue.unbind_instance(first);
    assert!(catalogue.invocation(Access::Live,"fixture",Some(first),None,"inspect_widget",json!({"number":3})).is_err());
    assert!(catalogue.invocation(Access::Live,"fixture",Some(second),None,"inspect_widget",json!({"number":3})).is_ok());
    assert_eq!(captured.binding(), &BindingId::Live { instance:first, interface:"fixture-control".into(), version:1 });
    catalogue.unbind("fixture");
    assert!(!catalogue.independent("/live fixture inspect_widget {}"));
    assert!(catalogue.invocation(Access::Bin,"fixture",None,None,"inspect_widget",json!({"number":3})).is_err());
    assert!(catalogue.invocation(Access::Live,"fixture",Some(second),None,"inspect_widget",json!({"number":3})).is_ok());
    catalogue.unbind_live(); assert!(catalogue.completions().is_empty());
    assert_eq!(std::fs::read_to_string(directory.path().join("component.calls")).unwrap(), "inspect_widget\n");
}

#[tokio::test]
async fn supported_live_interfaces_do_not_activate_a_mailbox_and_owner_is_not_adapter_identity() {
    use mrc_cli::command_frontend::Catalogue;
    use protocol::commands::Access;
    let mut d = description();
    d["component"]["id"] = json!("adapter-executable-identity");
    d["contracts"][0]["owner"] = json!("semantic-owner");
    d["live_interfaces"] = json!([protocol::interfaces::run::live_description()]);
    let (directory, endpoint) = fixture(d, "ok");
    let mut catalogue = Catalogue::default();
    catalogue.bind(Commands::discover(&endpoint, "adapter-executable-identity").await.unwrap(), json!({"store":"original"})).unwrap();
    assert_eq!(catalogue.completions().keys().map(String::as_str).collect::<Vec<_>>(), ["/bin semantic-owner"]);
    assert!(catalogue.invocation(Access::Live,"run",Some(mrc_cli::client::trace()),None,"steering",json!({"text":"hello"})).is_err());
    assert!(!directory.path().join("component.calls").exists());
}

#[tokio::test]
async fn discovery_without_owner_is_rejected_not_inferred_and_multiple_owner_interfaces_are_preserved() {
    use mrc_cli::command_frontend::{BindingId,Catalogue};
    use protocol::commands::Access;
    let mut d=description(); d["contracts"][0].as_object_mut().unwrap().remove("owner");
    let (directory, endpoint)=fixture(d,"ok");
    assert!(Commands::discover(&endpoint,"mrc-fixture").await.is_err());
    assert!(!directory.path().join("component.calls").exists());
    let mut d=description(); let mut other=d["contracts"][0].clone();
    other["id"]=json!("another-interface");
    other["request"]["oneOf"][0]["properties"]["operation"]["const"]=json!("another_operation");
    other["response"]["x-mrc-operation-results"]["another_operation"]=other["response"]["x-mrc-operation-results"]["inspect_widget"].clone();
    d["contracts"].as_array_mut().unwrap().push(other);
    let (_directory,endpoint)=fixture(d,"ok"); let mut catalogue=Catalogue::default();
    catalogue.bind(Commands::discover(&endpoint,"mrc-fixture").await.unwrap(),json!({"store":"original"})).unwrap();
    assert_eq!(catalogue.completions()["/bin fixture"],["another_operation","inspect_widget"]);
    let call=catalogue.invocation(Access::Bin,"fixture",None,Some(("another-interface",1)),"another_operation",json!({"number":7})).unwrap();
    assert_eq!(call.binding(),&BindingId::Bin {owner:"fixture".into(),interface:"another-interface".into(),version:1});
}

#[test]
fn help_spellings_share_lookup_and_leave_invocations_alone() {
    use mrc_cli::command_frontend::help_query;
    for line in ["/bin auth", "/bin auth --help", "/help bin auth", "/help /bin auth"] {
        assert_eq!(help_query(line).as_deref(), Some("bin auth"));
    }
    assert_eq!(help_query("/live").as_deref(), Some("live"));
    assert_eq!(help_query("/live --instance ID run steering --help").as_deref(),
               Some("live --instance ID run steering"));
    assert!(help_query("/bin auth status").is_none());
    assert!(help_query("/live run steering keep  these spaces").is_none());
}
