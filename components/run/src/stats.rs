//! Measure the concrete values placed in the provider request by Turn.
use mrc_wire_provider::turn::{self, Entry, Input};
use serde_json::{Value, json};

fn bytes(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).expect("prepared input serializes").len()
}

pub(crate) fn body(input: &Input, scratch: &crate::scratch::Projection,
    sections: &[crate::scratch::Section], restored: Option<usize>) -> Value {
    let start = input.origin.expect("Run supplies input origin").initial_entries;
    let (mut steering, mut restored_bytes, mut results) = (0, 0, 0);
    let (mut compacted, mut updates) = (0, 0);
    let mut scratch_positions = sections.iter().peekable();
    let (mut calls, mut arguments, mut messages) = (0, 0, 0);
    let (mut summaries, mut encrypted, mut reasoning_fields) = (0, 0, 0);
    for (index, entry) in input.context.iter().enumerate().skip(start) {
        if scratch_positions.next_if(|section| section.index == index).is_some() { continue; }
        match entry {
            Entry::Message { message } if Some(index) == restored => restored_bytes += bytes(message),
            Entry::Message { message } => steering += bytes(message),
            Entry::ToolResult { id, output } => results += bytes(&turn::provider_result(id, output)),
            Entry::Continuation { continuation } => {
                for item in continuation["output"].as_array().into_iter().flatten() {
                    let size = bytes(item);
                    match item["type"].as_str() {
                        Some("message") => messages += size,
                        Some("compaction") => compacted += size,
                        Some("configuration_update") => updates += size,
                        Some("function_call") => {
                            let arg = item.get("arguments").map_or(0, bytes);
                            calls += size - arg;
                            arguments += arg;
                        }
                        Some("reasoning") => {
                            let summary = item.get("summary").filter(|s|s.as_array().is_some_and(|a|!a.is_empty())).map_or(0, bytes);
                            let cipher = item.get("encrypted_content").filter(|v|v.is_string()).map_or(0, bytes);
                            summaries += summary;
                            encrypted += cipher;
                            reasoning_fields += size - summary - cipher;
                        }
                        _ => reasoning_fields += size,
                    }
                }
            }
        }
    }
    let tools = if input.tools.is_empty() { 0 } else { bytes(&turn::provider_tools(&input.tools)) };
    let total = tools + steering + restored_bytes + calls + arguments + results + messages
        + compacted + updates + summaries + encrypted + reasoning_fields
        + sections.iter().map(|s| s.bytes).sum::<usize>();
    let mut body = json!({"total_bytes":total,"tools_bytes":tools,"steering_bytes":steering,
        "calls_bytes":calls,"arguments_bytes":arguments,"tool_result_bytes":results,
        "provider_compaction_bytes":compacted,"configuration_update_bytes":updates,
        "restored_context_bytes":restored_bytes,"assistant_messages_bytes":messages,
        "summaries_bytes":summaries,"encrypted_bytes":encrypted,"reasoning_fields_bytes":reasoning_fields});
    scratch.complete_stats(&mut body, sections);
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn run_bytes_match_projected_provider_items_with_escaping() {
        let items=json!([{"type":"compaction","encrypted_content":"state"},
            {"type":"configuration_update","reasoning":{"effort":"high"}},{"type":"reasoning","summary":[{"text":"résumé"}],"encrypted_content":"opaque"},
            {"type":"function_call","arguments":"{\"q\":1}","name":"read","call_id":"c"},
            {"type":"message","role":"assistant","content":[]}]);
        let result=json!({"text":"first line\nsecond"});
        let input=Input{origin:Some(turn::InputOrigin{initial_entries:0,invocation:2}),tools:vec![],
            context:vec![Entry::Continuation{continuation:json!({"output":items})},
                         Entry::ToolResult{id:"c".into(),output:result.clone()}]};
        let body=body(&input,&Default::default(),&[],None);
        assert_eq!(body["provider_compaction_bytes"],bytes(&items[0]));
        assert_eq!(body["configuration_update_bytes"],bytes(&items[1]));
        let expected=items.as_array().unwrap().iter().map(bytes).sum::<usize>() + bytes(&turn::provider_result("c",&result));
        assert_eq!(body["total_bytes"],expected);
        assert_eq!(body["arguments_bytes"],bytes(&items[3]["arguments"]));
        assert_eq!(body["summaries_bytes"],bytes(&items[2]["summary"]));
        assert_eq!(body["encrypted_bytes"],bytes(&items[2]["encrypted_content"]));
    }
}

#[cfg(test)]
mod scratch_tests {
    use super::*;
    use crate::scratch::Projection;

    fn stats(pad: &Projection) -> (Value, Vec<Value>) {
        let mut input = Input {
            origin: Some(turn::InputOrigin { initial_entries: 0, invocation: 2 }),
            tools: vec![],
            context: vec![],
        };
        let mut sections = Vec::new();
        pad.append_changes(&Projection::default(), &mut input.context, &mut sections);
        let body = body(&input, pad, &sections, None);
        let messages: Vec<_> = input.context.iter().map(|entry| match entry {
            Entry::Message { message } => serde_json::to_value(message).unwrap(),
            _ => panic!("unexpected Scratch item"),
        }).collect();
        assert_eq!(body["total_bytes"], messages.iter().map(bytes).sum::<usize>());
        (body, messages)
    }

    #[test]
    fn scratch_parts_follow_the_actual_escaped_messages_and_retirements() {
        let mut pad = Projection::default();
        assert!(stats(&pad).0.get("run_scratch").is_none());
        let note = json!({"id":1,"title":"Progress","body":"é\n\"x\"","revision":2});
        let progress = json!({"id":2,"title":"P","revision":3,"kind":"progress",
            "progress":"A\\B","prospect":"line\n2"});
        pad.update(true, &json!({"entries":[{"id":4,"title":"goal","summary":"ok","revision":1}],"total":7})).unwrap();
        pad.update(false, &json!({"entries":[note]})).unwrap();
        let (body, messages) = stats(&pad);
        assert!(body["goal_scratch"].get("parts").is_none());
        let working = bytes(&messages[1]);
        assert_eq!(body["run_scratch"]["parts"], json!({"working_notes":working,"progress_and_prospect":0}));
        pad.update(false, &json!({"entries":[progress,note]})).unwrap();
        let (body, messages) = stats(&pad);
        let total = bytes(&messages[1]);
        let (_, payload) = messages[1]["content"].as_str().unwrap().split_once('\n').unwrap();
        let visible: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(visible[0]["progress"],progress["progress"]);
        assert_eq!(visible[1]["body"],note["body"]);
        assert_eq!(body["run_scratch"], json!({
            "items":2, "total":2, "bytes":total,
            "parts":{"working_notes":working, "progress_and_prospect":total-working}
        }));
        pad.update(false, &json!({"entries":[progress]})).unwrap();
        let (body, messages) = stats(&pad);
        assert_eq!(body["run_scratch"]["parts"], json!({"working_notes":0,"progress_and_prospect":bytes(&messages[1])}));
        pad.update(false, &json!({"entries":[]})).unwrap();
        let (body, messages) = stats(&pad);
        assert_eq!(messages.len(),1);
        assert_eq!(body["run_scratch"]["parts"], json!({"working_notes":0,"progress_and_prospect":0}));
    }
}
