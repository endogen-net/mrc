//! Measure the concrete values placed in the provider request by Turn.
use mrc_wire_provider::turn::{self, Entry, Input};
use serde_json::{Value, json};

fn bytes(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).expect("prepared input serializes").len()
}

pub(crate) fn body_with_scratch(input: &Input, window: &crate::working_context::Window,
    call_window: &crate::working_context::Calls, sections: &[crate::scratch::Section]) -> Value {
    let start = input.origin.expect("Run supplies input origin").initial_entries + sections.len();
    let mut steering = 0;
    let mut call_references = 0;
    let (mut calls, mut arguments, mut messages) = (0, 0, 0);
    let (mut summaries, mut encrypted, mut reasoning_fields) = (0, 0, 0);
    let (mut full, mut references, mut missing) = (0, 0, 0);
    for (index, entry) in input.context.iter().enumerate().skip(start) {
        match entry {
            Entry::Message { message } => steering += bytes(message),
            Entry::ToolResult { id, output } => {
                let size = bytes(&turn::provider_result(id, output));
                if window.is_reference(index - sections.len()) { references += size; }
                else if window.is_missing(index - sections.len()) { missing += size; }
                else { full += size; }
            }
            Entry::Continuation { continuation } => {
                for item in continuation["output"].as_array().into_iter().flatten() {
                    let size = bytes(item);
                    match item["type"].as_str() {
                        Some("message") => messages += size,
                        Some("function_call") if item["call_id"].as_str().is_some_and(|id| call_window.is_reference(id)) => {
                            call_references += size;
                        }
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
                        _ => unreachable!("validated provider output item"),
                    }
                }
            }
        }
    }
    let tools = if input.tools.is_empty() { 0 } else { bytes(&turn::provider_tools(&input.tools)) };
    let total = tools + steering + calls + arguments + call_references + full + references + missing + messages
        + summaries + encrypted + reasoning_fields + sections.iter().map(|s|s.bytes).sum::<usize>();
    let mut body = json!({"total_bytes":total,"tools_bytes":tools,"steering_bytes":steering,
        "calls_bytes":calls,"arguments_bytes":arguments,"call_references_bytes":call_references,
        "full_results_bytes":full,
        "references_bytes":references,"unavailable_bytes":missing,"assistant_messages_bytes":messages,
        "summaries_bytes":summaries,"encrypted_bytes":encrypted,"reasoning_fields_bytes":reasoning_fields});
    for section in sections {
        body[section.name]=json!({"items":section.items,"total":section.total,"bytes":section.bytes});
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn run_bytes_match_projected_provider_items_with_escaping() {
        let items=json!([{"type":"reasoning","summary":[{"text":"résumé"}],"encrypted_content":"opaque"},
            {"type":"function_call","arguments":"{\"q\":1}","name":"read","call_id":"c"},
            {"type":"message","role":"assistant","content":[]}]);
        let result=json!({"text":"first line\nsecond"});
        let mut input=Input{origin:Some(turn::InputOrigin{initial_entries:0,invocation:2}),tools:vec![],
            context:vec![Entry::Continuation{continuation:json!({"output":items})},
                         Entry::ToolResult{id:"c".into(),output:result.clone()}]};
        let window=crate::working_context::apply(&mut input.context,96*1024,1,0);
        let body=body_with_scratch(&input,&window,&Default::default(),&[]);
        let expected=items.as_array().unwrap().iter().map(bytes).sum::<usize>() + bytes(&turn::provider_result("c",&result));
        assert_eq!(body["total_bytes"],expected);
        assert_eq!(body["arguments_bytes"],bytes(&items[1]["arguments"]));
        assert_eq!(body["summaries_bytes"],bytes(&items[0]["summary"]));
        assert_eq!(body["encrypted_bytes"],bytes(&items[0]["encrypted_content"]));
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
        let window = crate::working_context::apply(&mut input.context, 98304, 0, 0);
        let sections = pad.insert(&mut input.context, 0);
        let mut body = body_with_scratch(&input, &window, &Default::default(), &sections);
        pad.complete_stats(&mut body);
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
