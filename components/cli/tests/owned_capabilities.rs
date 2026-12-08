fn reference(n:u64)->protocol::interfaces::mailbox::Reference{protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:n.try_into().unwrap()}}
use mrc_cli::{capabilities,exec_stats::ExecStats,stats::Stats};
use protocol::{interfaces::cli as c,validation::Validate};
use serde_json::{json,Value};
use std::io::Write;

#[test]
fn contracts_validate_and_do_not_advertise_static_support_as_instances(){
    let discovery=capabilities::discovery();
    discovery.validate().unwrap();
    let contract=&discovery.contracts[0];
    let commands=contract.commands().unwrap();
    assert_eq!(commands.len(),1);assert_eq!(commands[0].operation,"exec_history");
    let live=&discovery.live_interfaces[0];live.validate().unwrap();
    for cap in live.capabilities().unwrap(){
        assert_eq!(cap.owner,"cli");assert_eq!(cap.target,protocol::commands::Target::ExactInstance);
        let command=match cap.command.operation {"measurement"=>c::LiveCommand::Measurement{view:c::Measurement::History},"exec_snapshot"=>c::LiveCommand::ExecSnapshot {},
            "future_settings"=>c::LiveCommand::FutureSettings{},
            "future_reasoning_set"=>c::LiveCommand::FutureReasoningSet{effort:protocol::interfaces::turn::Effort::High},
            "future_reasoning_reset"=>c::LiveCommand::FutureReasoningReset{},
            "detach"=>c::LiveCommand::Detach{},
            "picker_open"=>c::LiveCommand::PickerOpen{candidates:vec![c::PickerCandidate{id:"one".into(),label:"One".into()}]},
            "picker_status"=>c::LiveCommand::PickerStatus{picker_id:mrc_cli::client::trace()},
            "picker_dismiss"=>c::LiveCommand::PickerDismiss{picker_id:mrc_cli::client::trace()},
            "goal_selection"=>c::LiveCommand::GoalSelection{},"goal_previous"=>c::LiveCommand::GoalPrevious{},"goal_choose"=>c::LiveCommand::GoalChoose{},
            "goal_select"=>c::LiveCommand::GoalSelect{goal:protocol::interfaces::goal::Selector::Id{id:"g".into()}},
            "wizard_open"=>c::LiveCommand::WizardOpen{goal:Some(protocol::interfaces::goal::Selector::Id{id:"g".into()})},
            "target"=>c::LiveCommand::Target{name:"ordinary".into()},
            "edit"=>c::LiveCommand::Edit{action:c::EditAction::Left},
            "spawn"=>c::LiveCommand::Spawn{name:"bunny".into()},
            "environment_switch"=>c::LiveCommand::EnvironmentSwitch{name:Some("bunny".into())},
            "submit_prompt"=>c::LiveCommand::SubmitPrompt{text:"make a zip".into()},
            "history_previous"=>c::LiveCommand::HistoryPrevious{},"history_next"=>c::LiveCommand::HistoryNext{},
            "command_mode"=>c::LiveCommand::CommandMode{},"insert_mode"=>c::LiveCommand::InsertMode{},
            "reasoning_mode"=>c::LiveCommand::ReasoningMode{},
            "consolidate"=>c::LiveCommand::Consolidate{goal_id:"g".into()},"last_answer"=>c::LiveCommand::LastAnswer{goal_id:"g".into()},
            "queue_append"=>c::LiveCommand::QueueAppend{goal_id:"g".into(),queue_id:"q".into(),prompt:"work".into()},_=>panic!()};
        jsonschema::validator_for(&cap.command.request_schema()).unwrap().validate(&serde_json::to_value(&command).unwrap()).unwrap();
        if cap.command.operation=="wizard_open" {
            for input in [json!({"type":"wizard_open"}),json!({"type":"wizard_open","goal":null})] {
                let global: c::LiveCommand=serde_json::from_value(input.clone()).unwrap();global.validate().unwrap();
                assert!(matches!(global,c::LiveCommand::WizardOpen{goal:None}));
                jsonschema::validator_for(&cap.command.request_schema()).unwrap().validate(&input).unwrap();
            }
        }
        let result=if cap.command.operation.starts_with("picker_") {
            serde_json::to_value(c::PickerSnapshot{picker_id:mrc_cli::client::trace(),outcome:c::PickerState::Pending{dismissal_requested:false}}).unwrap()
        }else if cap.command.operation.starts_with("goal_"){
            let selection=json!({"goal_id":"g","session_id":null,"previous_goal_id":null});
            if cap.command.operation=="goal_choose"{json!({"selected":false,"selection":selection})}else{selection}
        }else if matches!(cap.command.operation,"consolidate"|"queue_append"|"submit_prompt"){json!({"invocation_id":mrc_cli::client::trace()})}
        else if cap.command.operation=="last_answer"{json!({"state":"no_state"})}
        else if matches!(cap.command.operation,"wizard_open"|"spawn"|"environment_switch"){json!({"handoff_requested":true})}
        else if cap.command.operation=="target"{json!({"target":"ordinary","choices":["ordinary","wizard"]})}
        else if matches!(cap.command.operation,"edit"|"history_previous"|"history_next"|"command_mode"|"insert_mode"|"reasoning_mode"){Value::Null}
        else{capabilities::Session::default().apply(command,&Stats::default(),&ExecStats::default()).unwrap()};
        jsonschema::validator_for(&live.response_schema(cap.command.operation).unwrap().unwrap()).unwrap()
            .validate(&result).unwrap();
    }
}
#[test]
fn snapshots_preserve_missing_partial_and_selected_trace(){
    let trace=mrc_cli::client::trace();let mut stats=Stats::default();stats.select(trace);
    let record:protocol::output::Record=serde_json::from_value(json!({"protocol":"mrc-output","version":2,"trace_id":trace,
        "timestamp_ms":17,"target_id":"cli.stats","component":"mrc-context","instance_id":"context-1",
        "kind":"data","surface":"context.stats","values":{"":{"history":{"items":3}}}})).unwrap();
    stats.record(&record);
    let history=stats.snapshot(c::Measurement::History);
    assert_eq!(history.value,Some(json!({"items":3})));assert!(!history.observation_complete);
    assert_eq!(history.timestamp_ms,Some(17));assert_eq!(history.trace_id,Some(trace));
    let missing=stats.snapshot(c::Measurement::Consolidation);assert!(missing.value.is_none());assert_eq!(missing.timestamp_ms,Some(17));
    stats.select(mrc_cli::client::trace());assert!(stats.snapshot(c::Measurement::History).value.is_none());
    let mut exec=ExecStats::default();exec.select(trace,true);
    assert!(exec.snapshot().reattached);assert!(!exec.snapshot().observation_complete);
}
#[test]
fn independent_query_is_read_only_scoped_and_failure_is_not_empty(){
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("exec.sqlite");
    let config=c::Config{database_path:path.to_string_lossy().into()};
    let missing=capabilities::query(&config,c::Command::ExecHistory{goal_id:"goal-a".into()}).unwrap();
    assert_eq!(missing["database_present"],false);assert!(!path.exists());
    let mut exec=ExecStats::default();exec.select(mrc_cli::client::trace(),true);
    mrc_cli::exec_stats::store::save(&path,"goal-a",&exec).unwrap();
    let observed=capabilities::query(&config,c::Command::ExecHistory{goal_id:"goal-a".into()}).unwrap();
    assert_eq!(observed["observed_runs"],1);assert_eq!(observed["reattached"],true);
    let other=capabilities::query(&config,c::Command::ExecHistory{goal_id:"goal-b".into()}).unwrap();assert_eq!(other["observed_runs"],0);
    std::fs::write(&path,"broken sqlite").unwrap();assert!(capabilities::query(&config,c::Command::ExecHistory{goal_id:"goal-a".into()}).is_err());
    assert!(capabilities::query(&c::Config{database_path:"relative".into()},c::Command::ExecHistory{goal_id:"goal-a".into()}).is_err());
}
fn invoke(bytes:&[u8])->std::process::Output {
    let mut child=std::process::Command::new(env!("CARGO_BIN_EXE_mrc-cli")).arg("invoke")
        .env_remove("MRC_ERROR_SOCKET").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();child.wait_with_output().unwrap()
}
#[test]
fn real_executable_query_and_strict_rejection_without_host(){
    let dir=tempfile::tempdir().unwrap();
    let request=json!({"protocol":"mrc-component","version":1,"trace_id":mrc_cli::client::trace(),"request_id":"query-1",
        "operation":"exec_history","config":{"database_path":dir.path().join("missing.sqlite")},"input":{"goal_id":"goal-a"}});
    let bytes=format!("{}\n",request);let output=invoke(bytes.as_bytes());
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    let value:Value=serde_json::from_slice(&output.stdout).unwrap();assert_eq!(value["trace_id"],request["trace_id"]);assert_eq!(value["request_id"],"query-1");
    assert_eq!(value["result"]["database_present"],false);
    let duplicate=bytes.replace("\"goal_id\":\"goal-a\"","\"goal_id\":\"goal-a\",\"goal_id\":\"goal-b\"");
    let output=invoke(duplicate.as_bytes());assert_eq!(output.status.code(),Some(2));assert!(output.stdout.is_empty());
    let output=std::process::Command::new(env!("CARGO_BIN_EXE_mrc-cli")).args(["describe","--json"]).env_remove("MRC_ERROR_SOCKET").output().unwrap();
    assert!(output.status.success());let discovery:protocol::Discovery=protocol::codec::decode(&output.stdout,256*1024).unwrap();assert_eq!(discovery.contracts[0].owner.as_deref(),Some("cli"));
}

#[tokio::test]
async fn release_transport_failure_retains_the_exact_correlation(){
    use mrc_cli::live::{Commands,Delivery};
    let dir=tempfile::tempdir().unwrap();let missing=dir.path().join("absent.sock");
    let instance=mrc_cli::client::trace();let submission=mrc_cli::client::trace();
    for delivery in [Delivery::Mailbox(missing.clone()),Delivery::Host(missing.clone()),
        Delivery::HostSet{socket:missing.clone(),set_id:reference(1)}] {
        let commands=Commands::bound("cli".into(),instance,reference(1),c::live_description(),delivery).unwrap();
        let error=commands.release_submission("exec_snapshot",submission).await.unwrap_err();
        assert_eq!(error.facts["live_correlation"],json!({"mailbox_id":reference(1),"instance_id":instance,"submission_id":submission,
            "interface":c::LIVE_INTERFACE,"version":c::LIVE_VERSION,"operation":"exec_snapshot"}));
        assert!(!error.uncertain); // No connection, hence no release delivery.
    }
}

#[test]
fn future_settings_and_detach_are_owned_by_one_ui_and_do_not_retarget_work(){
    use protocol::interfaces::turn::Effort;
    let mut a=capabilities::Session::default();let mut b=capabilities::Session::default();
    let stats=Stats::default();let exec=ExecStats::default();
    a.apply(c::LiveCommand::FutureReasoningSet{effort:Effort::High},&stats,&exec).unwrap();
    assert_eq!(a.apply(c::LiveCommand::FutureSettings{},&stats,&exec).unwrap()["reasoning_effort_override"],"high");
    assert!(b.apply(c::LiveCommand::FutureSettings{},&stats,&exec).unwrap()["reasoning_effort_override"].is_null());
    a.apply(c::LiveCommand::FutureReasoningReset{},&stats,&exec).unwrap();assert!(a.effort().is_none());
    a.set_effort(Some(Effort::Low)).unwrap();
    assert_eq!(a.apply(c::LiveCommand::Detach{},&stats,&exec).unwrap()["detach_requested"],true);
    assert!(a.detaching());assert!(!b.detaching());
    assert!(a.apply(c::LiveCommand::FutureReasoningSet{effort:Effort::High},&stats,&exec).is_err());
    assert!(matches!(a.effort(),Some(Effort::Low)));
    assert!(serde_json::from_value::<c::LiveCommand>(json!({"type":"detach","cancel":true})).is_err());
    assert!(serde_json::from_value::<c::LiveCommand>(json!({"type":"future_reasoning_set","effort":"invented"})).is_err());
}

#[tokio::test]
async fn picker_validates_before_handoff_and_targets_only_its_own_interaction(){
    let mut picker=mrc_cli::picker::Interaction::default();let mut output=mrc_cli::terminal::Console::default();
    let candidate=c::PickerCandidate{id:"one".into(),label:"First".into()};
    assert!(picker.open(vec![candidate.clone(),candidate.clone()],&mut output).is_err());
    assert!(picker.open(vec![],&mut output).is_err());
    assert!(!picker.active());
    let id=mrc_cli::client::trace();assert!(picker.status(id).is_err());assert!(picker.dismiss(id).is_err());
    picker.close(&mut output).await.unwrap();
    assert!(c::LiveCommand::PickerOpen{candidates:vec![candidate]}.validate().is_ok());
    assert!(serde_json::from_value::<c::LiveCommand>(json!({"type":"picker_dismiss","picker_id":id,"select":"other"})).is_err());
}
