//! Ordinary unresolved model-submission composition, shared by runtime and cron clients.
use protocol::interfaces::{tool_runtime::{ClientConfig, SubmitInput}, submit};
use serde_json::{Value, json};
fn actor(config:&ClientConfig, id:&str)->Value {
    match config.actor_kind {
        protocol::interfaces::tool_runtime::ActorKind::User=>json!({"kind":"user"}),
        protocol::interfaces::tool_runtime::ActorKind::Model=>json!({"kind":"model","id":id}),
    }
}
fn submission_config(config: &ClientConfig) -> Value {
    let mut value = json!(config.submission);
    if value.get("output_broker").is_none() {
        value["output_broker"] = json!(config.broker_socket_path);
    }
    // Host supplies its Mailbox consumer binding at execution, not its admin socket.
    value
}
pub fn compose_submission(config: &ClientConfig, input: &SubmitInput, invocation_id: protocol::TraceId) -> Result<Value, protocol::codec::DecodeError> {
    compose_submission_as(config, input, invocation_id, &config.actor_id)
}
pub(crate) fn compose_goal_submission(config:&ClientConfig,input:&SubmitInput,goal:&protocol::interfaces::goal::Selector,invocation_id:protocol::TraceId)->Result<Value,protocol::codec::DecodeError>{
    let binding=config.goals.as_ref().expect("configured Goal endpoint");
    let mut payload=compose_submission(config,input,invocation_id)?;
    payload["input"]["selection"]=json!({"type":"goal","endpoint":binding.endpoint,"config":binding.config,"goal":goal,"expected_revision":null});
    payload["config"]["output_broker"]=json!(config.broker_socket_path);
    let _:submit::Request=protocol::codec::decode_detailed(&serde_json::to_vec(&payload).expect("JSON"),submit::MAX_REQUEST)?;
    Ok(payload)
}

/// Trusted caller-owned model identity. Never accepted from model submission arguments.
pub fn compose_submission_as(config: &ClientConfig, input: &SubmitInput, invocation_id: protocol::TraceId, actor_id: &str) -> Result<Value, protocol::codec::DecodeError> {
        let submission_config = submission_config(config);
        let selection = match &input.scope_id {
            Some(id) => json!({"type":"scoped","scope_id":id,"instructions":"","paths":[]}),
            None => json!({"type":"standalone"}),
        };
        let payload = json!({"protocol":"mrc-component","version":1,"trace_id":invocation_id,"operation":"run",
            "input":{"actor":actor(config,actor_id),"selection":selection,
                "runtime":{"type":"profile","directory":config.runtime_directory,"name":input.runtime,"expected_revision":null},
                "prompt":input.prompt},"config":submission_config});
        let _: submit::Request = protocol::codec::decode_detailed(
            &serde_json::to_vec(&payload).expect("JSON"),
            submit::MAX_REQUEST,
        )
        ?;
        Ok(payload)
}

/// Dedicated Submit consolidation, not a conversational Run prompt. Goal
/// settings and the runtime profile are resolved by Submit at Host dispatch.
pub(crate) fn compose_goal_consolidation(
    config: &ClientConfig,
    goal: &protocol::interfaces::goal::Selector,
    invocation_id: protocol::TraceId,
) -> Result<Value, protocol::codec::DecodeError> {
    let binding = config.goals.as_ref().expect("validated Goal binding");
    let mut config_value = submission_config(config);
    config_value["output_broker"] = json!(config.broker_socket_path);
    let payload = json!({"protocol":"mrc-component","version":1,"trace_id":invocation_id,"operation":"consolidate",
        "config":config_value,
        "input":{"actor":actor(config,&config.actor_id),
            "selection":{"type":"goal","endpoint":binding.endpoint,"config":binding.config,"goal":goal,"expected_revision":null},
            "runtime":{"type":"profile","directory":config.runtime_directory,"name":null,"expected_revision":null},
            "prompt":"","overrides":{}}});
    let _: submit::Request = protocol::codec::decode_detailed(
        &serde_json::to_vec(&payload).expect("JSON"), submit::MAX_REQUEST,
    )?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config() -> ClientConfig {
        let ep=json!({"command":"/bin/component","args":["invoke"]});
        serde_json::from_value(json!({"host_socket_path":"/tmp/host.sock","broker_socket_path":"/tmp/broker.sock",
            "submit_endpoint":ep,"submission":{"setup_endpoint":ep,"auth_endpoint":ep,"consolidate_endpoint":ep,"output_broker":"/tmp/other.sock"},
            "runtime_directory":"/tmp/profiles","actor_id":"trusted-model","current_session_id":"wrong-session",
            "goals":{"endpoint":ep,"config":{}}})).unwrap()
    }
    #[test]
    fn consolidation_is_dedicated_goal_submit_with_model_provenance() {
        let config=config();
        let id="12345678-1234-4234-8234-123456789abc".parse().unwrap();
        let selector=protocol::interfaces::goal::Selector::Id{id:"goal-id".into()};
        let payload=compose_goal_consolidation(&config,&selector,id).unwrap();
        assert_eq!(payload["operation"],"consolidate");
        assert_eq!(payload["trace_id"],json!(id));
        assert_eq!(payload["input"]["prompt"],"");
        assert_eq!(payload["input"]["actor"],json!({"kind":"model","id":"trusted-model"}));
        assert_eq!(payload["input"]["selection"]["goal"],json!({"id":"goal-id"}));
        assert_eq!(payload["input"]["selection"]["expected_revision"],Value::Null);
        assert_eq!(payload["input"]["runtime"]["name"],Value::Null);
        assert!(payload["input"].get("tools").is_none());
        assert!(payload.get("mailbox").is_none());
        assert!(payload["config"].get("control").is_none());
        assert_eq!(payload["config"]["output_broker"],"/tmp/broker.sock");
        assert!(payload["input"].get("parent").is_none());
    }
    #[test]
    fn interactive_client_uses_native_user_actor_without_model_id() {
        let mut config=config();
        config.actor_kind=protocol::interfaces::tool_runtime::ActorKind::User;
        let id="12345678-1234-4234-8234-123456789abc".parse().unwrap();
        let selector=protocol::interfaces::goal::Selector::Id{id:"goal-id".into()};
        let consolidate=compose_goal_consolidation(&config,&selector,id).unwrap();
        assert_eq!(consolidate["input"]["actor"],json!({"kind":"user"}));
        let _:protocol::interfaces::state::Actor=serde_json::from_value(consolidate["input"]["actor"].clone()).unwrap();
        let input=SubmitInput{prompt:"hello".into(),runtime:None,session_id:Some("session".into()),scope_id:None};
        let run=compose_goal_submission(&config,&input,&selector,id).unwrap();
        assert_eq!(run["input"]["actor"],json!({"kind":"user"}));
        let request=json!({"protocol":"mrc-component","version":1,"trace_id":id,"operation":"runtime_consolidate_goal","input":{"goal":{"id":"goal-id"}},"config":config});
        assert!(protocol::interfaces::tool_runtime::Request::parse(request.clone(),true).is_ok());
        let mut model=request;model["config"]=json!({"runtime":config,"runtime_gate":{"adapter_binary":"/bin/invoke","socket_path":"/tmp/gate.sock"}});
        assert!(protocol::interfaces::tool_runtime::Request::parse(model,false).is_err());
    }
    #[test]
    fn ordinary_goal_submission_still_has_run_semantics() {
        let config=config();
        let id="12345678-1234-4234-8234-123456789abc".parse().unwrap();
        let selector=protocol::interfaces::goal::Selector::Id{id:"goal-id".into()};
        let input=SubmitInput{prompt:"next task".into(),runtime:None,session_id:Some("goal-session".into()),scope_id:None};
        let payload=compose_goal_submission(&config,&input,&selector,id).unwrap();
        assert_eq!(payload["operation"],"run");
        assert_eq!(payload["input"]["prompt"],"next task");
        assert!(payload.get("mailbox").is_none());
        assert_eq!(payload["config"]["output_broker"],"/tmp/broker.sock");
    }
}
