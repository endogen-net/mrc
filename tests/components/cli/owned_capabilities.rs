fn reference(n:u64)->protocol::interfaces::mailbox::Reference{protocol::interfaces::mailbox::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:n.try_into().unwrap()}}
use mrc_cli::{capabilities,stats::Stats};
use mrc_wire_session::cli as c;
use protocol::validation::Validate;
use serde_json::{json,Value};

#[test]
fn contracts_validate_and_do_not_advertise_static_support_as_instances(){
    let discovery=capabilities::discovery();
    discovery.validate().unwrap();
    assert!(discovery.contracts.is_empty());
    let live=&discovery.live_interfaces[0];live.validate().unwrap();
    for cap in live.capabilities().unwrap(){
        assert_eq!(cap.owner,"cli");assert_eq!(cap.target,protocol::commands::Target::ExactInstance);
        let command=match cap.command.operation {"measurement"=>c::LiveCommand::Measurement{view:c::Measurement::History},
            "future_settings"=>c::LiveCommand::FutureSettings{},
            "future_reasoning_set"=>c::LiveCommand::FutureReasoningSet{effort:mrc_wire_provider::turn::Effort::High},
            "future_reasoning_reset"=>c::LiveCommand::FutureReasoningReset{},
            "detach"=>c::LiveCommand::Detach{},
            "picker_open"=>c::LiveCommand::PickerOpen{candidates:vec![c::PickerCandidate{id:"one".into(),label:"One".into()}]},
            "picker_status"=>c::LiveCommand::PickerStatus{picker_id:mrc_cli::client::trace()},
            "picker_dismiss"=>c::LiveCommand::PickerDismiss{picker_id:mrc_cli::client::trace()},
            "goal_selection"=>c::LiveCommand::GoalSelection{},"goal_previous"=>c::LiveCommand::GoalPrevious{},"goal_choose"=>c::LiveCommand::GoalChoose{},
            "goal_select"=>c::LiveCommand::GoalSelect{goal:mrc_wire_session::goal::Selector::Id{id:"g".into()}},
            "wizard_open"=>c::LiveCommand::WizardOpen{goal:Some(mrc_wire_session::goal::Selector::Id{id:"g".into()})},
            "target"=>c::LiveCommand::Target{name:"ordinary".into()},
            "edit"=>c::LiveCommand::Edit{action:c::EditAction::Left},
            "spawn"=>c::LiveCommand::Spawn{name:"bunny".into()},
            "environment_switch"=>c::LiveCommand::EnvironmentSwitch{name:Some("bunny".into())},
            "submit_prompt"=>c::LiveCommand::SubmitPrompt{text:"make a zip".into()},
            "history_previous"=>c::LiveCommand::HistoryPrevious{},"history_next"=>c::LiveCommand::HistoryNext{},
            "command_mode"=>c::LiveCommand::CommandMode{},"insert_mode"=>c::LiveCommand::InsertMode{},
            "reasoning_mode"=>c::LiveCommand::ReasoningMode{},
            "consolidate"=>c::LiveCommand::Consolidate{goal_id:"g".into()},"last_answer"=>c::LiveCommand::LastAnswer{goal_id:"g".into()},
            "inspect"=>c::LiveCommand::Inspect{goal_id:"g".into(),query:"".into()},
            "scratch"=>c::LiveCommand::Scratch{goal_id:"g".into(),scope:c::ScratchScope::Both,before:None},
            "goal_command"=>c::LiveCommand::GoalCommand{goal_id:"g".into(),action:"list".into(),name:None,key:None},
            "queue_append"=>c::LiveCommand::QueueAppend{goal_id:"g".into(),queue_id:"q".into(),prompt:"work".into()},operation=>panic!("missing fixture for {operation}")};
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
        }else if matches!(cap.command.operation,"inspect"|"scratch"|"goal_command"){
            // Composed replies are exercised by their service-specific tests.
            json!({})
        }else if cap.command.operation.starts_with("goal_"){
            let selection=json!({"goal_id":"g","session_id":null,"previous_goal_id":null});
            if cap.command.operation=="goal_choose"{json!({"selected":false,"selection":selection})}else{selection}
        }else if matches!(cap.command.operation,"consolidate"|"queue_append"|"submit_prompt"){json!({"invocation_id":mrc_cli::client::trace()})}
        else if cap.command.operation=="last_answer"{json!({"state":"no_state"})}
        else if matches!(cap.command.operation,"wizard_open"|"spawn"|"environment_switch"){json!({"handoff_requested":true})}
        else if cap.command.operation=="target"{json!({"target":"ordinary","choices":["ordinary","wizard"]})}
        else if matches!(cap.command.operation,"edit"|"history_previous"|"history_next"|"command_mode"|"insert_mode"|"reasoning_mode"){Value::Null}
        else{capabilities::Session::default().apply(command,&Stats::default()).unwrap()};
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
}
#[test]
fn shell_statistics_are_not_advertised_or_accepted(){
    let live=c::live_description();
    assert!(live.capabilities().unwrap().iter().all(|cap|cap.command.operation!="exec_snapshot"));
    assert!(serde_json::from_value::<c::LiveCommand>(json!({"type":"exec_snapshot"})).is_err());
    assert!(capabilities::discovery().contracts.is_empty());
}
#[test]
fn real_executable_describes_live_support_without_query_contracts(){
    let output=std::process::Command::new(env!("CARGO_BIN_EXE_mrc-cli")).args(["describe","--json"]).env_remove("MRC_ERROR_SOCKET").output().unwrap();
    assert!(output.status.success());let discovery:protocol::Discovery=protocol::codec::decode(&output.stdout,256*1024).unwrap();
    discovery.validate().unwrap();assert!(discovery.contracts.is_empty());assert_eq!(discovery.live_interfaces.len(),1);
    let output=std::process::Command::new(env!("CARGO_BIN_EXE_mrc-cli")).arg("invoke").env_remove("MRC_ERROR_SOCKET").output().unwrap();
    assert_eq!(output.status.code(),Some(2));assert!(output.stdout.is_empty());
}

#[tokio::test]
async fn release_transport_failure_retains_the_exact_correlation(){
    use mrc_cli::live::{Commands,Delivery};
    let dir=tempfile::tempdir().unwrap();let missing=dir.path().join("absent.sock");
    let instance=mrc_cli::client::trace();let submission=mrc_cli::client::trace();
    for delivery in [Delivery::Mailbox(missing.clone()),Delivery::Host(missing.clone()),
        Delivery::HostSet{socket:missing.clone(),set_id:reference(1)}] {
        let commands=Commands::bound("cli".into(),instance,reference(1),c::live_description(),delivery).unwrap();
        let error=commands.release_submission("future_settings",submission).await.unwrap_err();
        assert_eq!(error.facts["live_correlation"],json!({"mailbox_id":reference(1),"instance_id":instance,"submission_id":submission,
            "interface":c::LIVE_INTERFACE,"version":c::LIVE_VERSION,"operation":"future_settings"}));
        assert!(!error.uncertain); // No connection, hence no release delivery.
    }
}

#[test]
fn future_settings_and_detach_are_owned_by_one_ui_and_do_not_retarget_work(){
    use mrc_wire_provider::turn::Effort;
    let mut a=capabilities::Session::default();let mut b=capabilities::Session::default();
    let stats=Stats::default();
    a.apply(c::LiveCommand::FutureReasoningSet{effort:Effort::High},&stats).unwrap();
    assert_eq!(a.apply(c::LiveCommand::FutureSettings{},&stats).unwrap()["reasoning_effort_override"],"high");
    assert!(b.apply(c::LiveCommand::FutureSettings{},&stats).unwrap()["reasoning_effort_override"].is_null());
    a.apply(c::LiveCommand::FutureReasoningReset{},&stats).unwrap();assert!(a.effort().is_none());
    a.set_effort(Some(Effort::Low)).unwrap();
    assert_eq!(a.apply(c::LiveCommand::Detach{},&stats).unwrap()["detach_requested"],true);
    assert!(a.detaching());assert!(!b.detaching());
    assert!(a.apply(c::LiveCommand::FutureReasoningSet{effort:Effort::High},&stats).is_err());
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
