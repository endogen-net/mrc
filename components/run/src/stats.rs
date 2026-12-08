//! Measurements of the prepared Turn input, not provider-specific replay interpretation.
use protocol::interfaces::turn::{Entry, Input, Settings};
use serde_json::{Value, json};
fn bytes(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).expect("prepared input serializes").len()
}
pub(crate) fn measure(input: &Input, settings: &Settings, initial_messages: usize, turn: usize, request_id: &str) -> Value {
    let (mut messages, mut added, mut continuations, mut results) = ((0,0),(0,0),(0,0),(0,0));
    let mut seen_messages = 0;
    for entry in &input.context {
        let section = match entry {
            Entry::Message { .. } => {
                seen_messages += 1;
                if seen_messages <= initial_messages { &mut messages } else { &mut added }
            },
            Entry::Continuation { .. } => &mut continuations,
            Entry::ToolResult { .. } => &mut results,
        };
        section.0 += 1;
        section.1 += bytes(entry);
    }
    let section = |(items, bytes): (usize, usize)| json!({"items":items,"bytes":bytes});
    json!({"request_id":request_id,"turn":turn,"unit":"serialized_utf8_bytes",
        "initial_messages":section(messages),"added_messages":section(added),
        "provider_continuations":section(continuations),"tool_results":section(results),
        "context_bytes":bytes(&input.context),
        "tools":{"definitions":input.tools.len(),"bytes":bytes(&input.tools)},
        "instructions_bytes":bytes(&settings.instructions)})
}

/// Disjoint contributions of the Run-owned suffix and catalog in the prepared
/// representation. Initial history/instructions are deliberately excluded.
#[cfg(test)]
pub(crate) fn body(input: &Input, window: &crate::working_context::Window) -> Value {
    body_with_scratch(input,window,&[])
}
pub(crate) fn body_with_scratch(input:&Input,window:&crate::working_context::Window,sections:&[crate::scratch::Section])->Value {
    let start = input.origin.expect("Run supplies input origin").initial_entries;
    let mut steering = 0;
    let mut continuations = 0;
    let mut full = 0;
    let mut references = 0;
    for (index, entry) in input.context.iter().enumerate().skip(start+sections.len()) {
        let target = match entry {
            Entry::Message { .. } => &mut steering,
            Entry::Continuation { .. } => &mut continuations,
            Entry::ToolResult { .. } if window.is_reference(index-sections.len()) => &mut references,
            Entry::ToolResult { .. } => &mut full,
        };
        *target += bytes(entry);
    }
    let tools = bytes(&input.tools);
    let suffix = &input.context[start..];
    let framing = 2 + suffix.len().saturating_sub(1);
    let total = bytes(&suffix) + tools;
    let scratch_bytes:usize=sections.iter().map(|s|s.bytes).sum();
    debug_assert_eq!(total, tools + steering + continuations + full + references + framing + scratch_bytes);
    let mut body=json!({"total_bytes":total,"tools_bytes":tools,"steering_bytes":steering,
        "continuations_bytes":continuations,"full_results_bytes":full,
        "references_bytes":references,"framing_bytes":framing});
    for section in sections { body[section.name]=json!({"items":section.items,"total":section.total,"bytes":section.bytes}); }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::interfaces::turn::{Message,Role};
    #[test]
    fn run_body_excludes_the_entire_initial_prefix_and_reconciles_window_projection() {
        let result = |id: &str| Entry::ToolResult { id:id.into(), output:json!({
            "output":{"body":"秘密\n\"\\"}, "reference":{"retrieve_response":{
                "store_root":"/evidence","artifact_id":"12345678-1234-4234-8234-123456789abc",
                "relative_path":"response","offset":0,"max_bytes":4096}}}) };
        let original=vec![Entry::Message{message:Message{role:Role::User,content:"initial".into()}},
            result("old"), Entry::Continuation{continuation:json!({"initial":"replay"})},
            Entry::Message{message:Message{role:Role::User,content:"steering".into()}},
            Entry::Continuation{continuation:json!({"current":"replay"})},result("a"),result("b")];
        for start in 0..=original.len() {
            let mut input=Input{origin:Some(protocol::interfaces::turn::InputOrigin{initial_entries:start,invocation:2}),
                context:original.clone(),tools:vec![]};
            let window=crate::working_context::apply(&mut input.context,1,original.len(),true);
            let body=body(&input,&window);
            let total=bytes(&input.context[start..].to_vec())+bytes(&input.tools);
            assert_eq!(body["total_bytes"],total);
            let sum:u64=["tools_bytes","steering_bytes","full_results_bytes","references_bytes","continuations_bytes","framing_bytes"]
                .iter().map(|key|body[key].as_u64().unwrap()).sum();
            assert_eq!(sum,total as u64);
            if start==3 {
                assert_eq!(body["references_bytes"],bytes(&input.context[5]));
                assert_eq!(body["full_results_bytes"],bytes(&input.context[6]));
                assert_eq!(body["steering_bytes"],bytes(&input.context[3]));
            }
        }
    }
    #[test]
    fn scratch_replaces_the_prior_view_and_preserves_window_accounting() {
        let mut view=crate::scratch::Projection::default();
        for (rev,text) in [(1,"original"),(2,"revised")] {
            assert!(view.update(false,&json!({"entries":[{"id":2,"revision":rev,"pad_revision":rev,
                "title":"Root cause","body":text,"created_turn":11,"turn":35}]})).is_ok());
        }
        assert!(view.update(true,&json!({"entries":[{"id":18,"revision":3,"title":"Broker","summary":"SSH route"}],"total":50})).is_ok());
        let message=|content:&str|Entry::Message{message:Message{role:Role::User,content:content.into()}};
        let result=|id:&str|Entry::ToolResult{id:id.into(),output:json!({"output":"retained",
            "reference":{"retrieve_response":{"store_root":"/a","artifact_id":"12345678-1234-4234-8234-123456789abc",
            "relative_path":"response","offset":0,"max_bytes":4096}}})};
        let mut input=Input{origin:Some(protocol::interfaces::turn::InputOrigin{initial_entries:1,invocation:36}),
            context:vec![message("prompt"),result("old"),result("new"),message("steer")],tools:vec![]};
        let window=crate::working_context::apply(&mut input.context,1,4,true);
        let sections=view.insert(&mut input.context,1);
        let measured=body_with_scratch(&input,&window,&sections);
        assert_eq!(measured["references_bytes"],bytes(&input.context[3]));
        assert_eq!(measured["full_results_bytes"],bytes(&input.context[4]));
        assert_eq!(measured["steering_bytes"],bytes(&input.context[5]));
        assert_eq!(measured["goal_scratch"],json!({"items":1,"total":50,"bytes":bytes(&input.context[1])}));
        assert_eq!(measured["run_scratch"],json!({"items":1,"total":1,"bytes":bytes(&input.context[2])}));
        assert_eq!(measured["total_bytes"],bytes(&input.context[1..].to_vec())+bytes(&input.tools));
        let content=serde_json::to_string(&input.context[2]).unwrap();
        assert!(content.contains("revised") && !content.contains("original"));
        assert!(view.update(false,&json!({"entries":[]})).is_ok());
        assert_eq!(view.insert(&mut vec![],0).len(),1);
    }
    #[test]
    fn prepared_sections_are_disjoint_and_never_contain_content() {
        let message = |content:&str| Entry::Message {message:Message {role:Role::User,content:content.into()}};
        let input=Input {origin:None,context:vec![message("original secret"),message("added secret"),
            Entry::Continuation{continuation:json!({"opaque":"secret"})},
            Entry::ToolResult{id:"c".into(),output:json!({"result":"secret"})}],tools:vec![]};
        let settings:Settings=serde_json::from_value(json!({"model":"fixture","instructions":"secret", "reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"})).unwrap();
        let stats=measure(&input,&settings,1,2,"turn-2");
        let sum:usize=["initial_messages","added_messages","provider_continuations","tool_results"].iter().map(|s|stats[s]["bytes"].as_u64().unwrap() as usize).sum();
        assert_eq!(stats["context_bytes"],sum+5); // array brackets and three commas
        for section in ["initial_messages","added_messages","provider_continuations","tool_results"] {assert_eq!(stats[section]["items"],1);}
        assert_eq!(stats["turn"],2);
        assert!(!stats.to_string().contains("secret"));
    }
}
