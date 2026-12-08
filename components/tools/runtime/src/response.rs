use serde_json::{Value, json};

/// Diagnostic identity and control inputs selected from the parsed public
/// contract. Never serialize an entire request, submission or configuration.
pub fn operation_facts(operation: &crate::contract::Operation) -> Value {
    use crate::contract::Operation;
    use protocol::interfaces::tool_queue::Action;
    let target = match operation {
        Operation::Describe => json!({}),
        Operation::Submit(input, binding) => json!({
            "runtime":input.runtime, "requested_scope_id":input.scope_id,
            "session_id":input.session_id.as_ref().or(binding.config().current_session_id.as_ref())}),
        Operation::SubmitGoal(input, _) => json!({"goal":input.goal}),
        Operation::ConsolidateGoal(input, _) => json!({"goal":input.goal}),
        Operation::Read(input, _) => json!({"handle":input.handle,"offset":input.offset,
            "max_bytes":input.max_bytes,"wait_ms":input.wait_ms}),
        Operation::Release(input, _) => json!({"handle":input.handle}),
        Operation::Queue(action, _) => {
            let mut target = json!({"queue_id":action.queue_id()});
            let detail = match action {
                Action::Create(input) => json!({"name":input.name}),
                Action::Collections(input) => json!({"queue_ids":input.queue_ids}),
                Action::Rename(input) => {
                    json!({"name":input.name,"expected_revision":input.expected_revision})
                }
                Action::Move(input) => json!({"source_queue_id":input.source_queue_id,
                    "destination_queue_id":input.destination_queue_id,
                    "selection":input.selection,"destination_policy":input.destination_policy}),
                Action::Add(input) => json!({"runtime":input.submission.runtime,
                    "requested_session_id":input.submission.session_id,"requested_scope_id":input.submission.scope_id}),
                Action::List(input) => {
                    json!({"after_number":input.after_number,"limit":input.limit})
                }
                Action::Read(input) => json!({"invocation_id":input.invocation_id,
                    "offset":input.offset,"max_bytes":input.max_bytes}),
                Action::Edit(input) => json!({"number":input.number}),
                Action::Delete(input) => {
                    json!({"number":input.number,"session_id":input.session_id})
                }
                Action::Restore(input) => json!({"number":input.number}),
                Action::Start(input) => json!({"session_id":input.session_id}),
                Action::Autostart(input) => json!({"on":input.on}),
                Action::Clear(_) | Action::Stop(_) => json!({}),
            };
            target
                .as_object_mut()
                .unwrap()
                .extend(detail.as_object().unwrap().clone());
            target
        }
    };
    json!({"operation_input":target})
}

/// Archive only owner-selected recovery facts, never the functional output,
/// prompts, Queue contents or configuration.
pub fn recovery_facts(reply: &Value) -> Value {
    let mut facts = serde_json::Map::new();
    let result = &reply["result"];
    if let Some(id) = result
        .get("invocation_id")
        .and_then(|value| serde_json::from_value::<protocol::TraceId>(value.clone()).ok())
    {
        facts.insert("invocation_id".into(), json!(id));
    }
    if let Some(handle) = result.get("handle").and_then(|value| {
        serde_json::from_value::<protocol::interfaces::tool_runtime::Handle>(value.clone()).ok()
    }) {
        facts.insert("handle".into(), json!(handle));
    }
    for key in ["offset", "next_offset"] {
        if let Some(value) = result.get(key).and_then(Value::as_u64) {
            facts.insert(key.into(), json!(value));
        }
    }
    if let Some(value) = result.get("result_complete").and_then(Value::as_bool) {
        facts.insert("result_complete".into(), json!(value));
    }
    // Positive receipts, not claims that an unconfirmed effect did not happen.
    // In particular submitted=false must never authorize resubmission.
    for (key, fact) in [
        ("submitted", "submission_confirmed"),
        ("released", "release_confirmed"),
    ] {
        if let Some(value) = result.get(key).and_then(Value::as_bool) {
            facts.insert(fact.into(), json!(value));
        }
    }
    Value::Object(facts)
}

#[cfg(test)]
mod archive_tests {
    use super::*;
    #[test]
    fn recovery_facts_are_typed_and_exclude_functional_data() {
        let id = "a1b2c3d4-1111-4111-8111-000000000001";
        let handle = json!({"invocation_id":id,"collection_id":id});
        let facts = recovery_facts(&json!({"result":{
            "invocation_id":id,"handle":handle,"submitted":false,"released":false,
            "result_complete":false,"offset":3,"next_offset":8,
            "data_base64":"private", "queue":{"prompt":"private"},"config":{"token":"private"}
        }}));
        assert_eq!(
            facts,
            json!({"invocation_id":id,"handle":handle,
            "submission_confirmed":false,"release_confirmed":false,
            "result_complete":false,"offset":3,"next_offset":8})
        );
    }
    #[test]
    fn invalid_recovery_fields_are_not_archived_as_arbitrary_objects() {
        assert_eq!(
            recovery_facts(&json!({"result":{
                "invocation_id":{"private":true},"handle":{"private":true},
                "submitted":{"private":true},"released":"private","offset":-1
            }})),
            json!({})
        );
    }
}

pub fn completed(result: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"status":"completed","result":result})
}
pub fn failure(status: &str, code: &str, uncertain: bool) -> Value {
    let mut value = json!({"protocol":"mrc-component","version":1,"status":if uncertain {"failed"} else {status},
        "error":{"code":code,"message":"Runtime client operation did not complete; inspect retained handle and settlement."}});
    if uncertain {
        value["settlement"] = json!("uncertain");
    }
    value
}
