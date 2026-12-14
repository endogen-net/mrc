//! Run owns both the tool and the pending setting. The next invocation
//! consumes the last valid choice, after processing any operator controls.
use mrc_wire_provider::turn::{Effort, ToolDefinition};
use mrc_wire_session::run::{REASONING_TOOL, ReasoningInput};
use protocol::TraceId;
use serde_json::{Value, json};

pub(super) fn configure(tools: &mut Vec<ToolDefinition>, enabled: bool) {
    // Older Host binaries may advertise the same name.
    tools.retain(|d| d.name != REASONING_TOOL);
    if enabled {
        tools.push(ToolDefinition {
            name: REASONING_TOOL.into(),
            description: "Choose reasoning effort for this Run from the next model Turn onward. May accompany other calls. The last valid choice in the batch wins. A pending operator setting takes precedence.".into(),
            parameters: protocol::schemas::generated::<ReasoningInput>(),
        });
    }
}

pub(super) fn request(args: &Value, pending: &mut Option<(TraceId, Effort)>) -> Value {
    // Require a plain enum string even when a deserializer accepts other
    // representations. Never echo a rejected value.
    let parsed = args
        .get("effort")
        .filter(|v| v.is_string())
        .and_then(|_| serde_json::from_value::<ReasoningInput>(args.clone()).ok());
    let Some(ReasoningInput { effort }) = parsed else {
        let schema = protocol::schemas::generated::<ReasoningInput>();
        let message = protocol::tools::argument_hint(args, &schema)
            .unwrap_or_else(|| "Supply only effort, using one of its listed values.".into());
        return json!({"is_error":true, "message":message});
    };
    let id: TraceId = mrc_reporting::fresh_id().parse().expect("generated UUID");
    let result = json!({"type":"reasoning_requested","submission_id":id,"effort":effort});
    *pending = Some((id, effort));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_valid_choice_replaces_the_pending_setting() {
        let mut pending = None;
        let first = request(&json!({"effort":"high"}), &mut pending);
        for bad in [
            json!({}), json!({"effort":"bogus"}), json!({"effort":{"high":null}}),
            json!({"effort":"low","invocation_id":"other"}), json!(["low"]),
        ] {
            let rejected = request(&bad, &mut pending);
            assert_eq!(rejected["is_error"], true);
            assert!(!rejected.to_string().contains("bogus"));
            assert!(!rejected.to_string().contains("invocation_id"));
            assert_eq!(json!(pending.as_ref().unwrap().0), first["submission_id"]);
            assert_eq!(pending.as_ref().unwrap().1, Effort::High);
        }
        let last = request(&json!({"effort":"low"}), &mut pending);
        let (id, effort) = pending.unwrap();
        assert_eq!(json!(id), last["submission_id"]);
        assert_eq!(effort, Effort::Low);
    }
}
