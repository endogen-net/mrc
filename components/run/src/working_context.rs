//! One live, append-only provider input between compactions. The canonical
//! conversation has its own cursor in Recording and is never drained here.
use crate::{core_contract::Entry as Recorded, scratch::{Projection, Section}};
use mrc_wire_provider::turn::{self, Effort, Entry, Message, Role};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct Live {
    pub entries: Vec<Entry>,
    pub initial: usize,
    pub restored: Option<usize>,
    pub sections: Vec<Section>,
    consumed: usize,
    scratch: Projection,
    first_effort: Option<Effort>,
    current_effort: Option<Effort>,
}

impl Live {
    /// Consume only the newly recorded suffix. A completed Turn always
    /// precedes its results, then any newly admitted steering.
    pub fn prepare(&mut self, history: &mut [Recorded<Value>], initial: usize,
        scratch: &Projection, effort: &Effort) -> Effort {
        if self.consumed == 0 { self.initial = initial; }
        let mut boundary = None;
        for (index, record) in history.iter_mut().enumerate().skip(self.consumed) {
            let item = match record {
                Recorded::Message(message) => Entry::Message { message: message.clone() },
                Recorded::ToolResult { id, output } => {
                    let mut output = output.clone();
                    if index >= initial { model_result(&mut output); }
                    Entry::ToolResult { id: id.clone(), output }
                }
                Recorded::Turn(value) if index < initial => Entry::Continuation {
                    continuation: turn::historical_continuation(value),
                },
                Recorded::Turn(value) => {
                    // Recording already checkpointed the readable response.
                    // Keep the only live encrypted copy with the active input.
                    let readable = turn::readable_provider_data(value);
                    let mut continuation = std::mem::replace(value, readable);
                    if turn::trim_before_compaction(&mut continuation) {
                        self.entries.clear();
                        self.initial = 0;
                        self.restored = None;
                        self.sections.clear();
                        self.scratch = Projection::default();
                        boundary = Some(index);
                    }
                    Entry::Continuation { continuation }
                }
            };
            self.entries.push(item);
        }
        self.consumed = history.len();
        if let Some(end) = boundary {
            self.restore_messages(&history[..end], initial);
        }
        scratch.append_changes(&self.scratch, &mut self.entries, &mut self.sections);
        self.scratch = scratch.clone();

        // The top-level setting is part of the prefix. Subsequent changes
        // travel in order and the provider reissues them at compaction.
        let first = self.first_effort.get_or_insert_with(|| effort.clone());
        if self.current_effort.as_ref().is_some_and(|prior| prior != effort) {
            self.entries.push(Entry::Continuation { continuation: turn::effort_update(effort) });
        }
        self.current_effort = Some(effort.clone());
        first.clone()
    }

    fn restore_messages(&mut self, history: &[Recorded<Value>], initial: usize) {
        // Quote the original bounded messages and earlier steering once, with
        // roles intact inside the quotation. Never create a new user event,
        // restore a tool exchange, or quote a previous restoration.
        let messages: Vec<_> = history.iter().enumerate().filter_map(|(i, entry)| match entry {
            Recorded::Message(m) if i < initial || matches!(m.role, Role::User) => Some(m),
            _ => None,
        }).collect();
        if messages.is_empty() { return; }
        let content = format!(
            "Earlier context for reference (original messages and steering, already received)\n{}",
            serde_json::to_string(&messages).expect("recorded messages")
        );
        // Keep fresh steering after the quoted material, and tool outputs
        // adjacent to the new calls supplied after the compaction item.
        let index = self.entries.iter().position(|e| matches!(e, Entry::Message { .. }))
            .unwrap_or(self.entries.len());
        self.entries.insert(index, Entry::Message { message: Message { role: Role::Assistant, content } });
        self.restored = Some(index);
    }
}

// Only the projected copy is compacted. Execute products, State evidence and
// the full Artifact protocol response retain the original exchange.
fn model_result(delivery: &mut Value) {
    let Some(reference) = delivery.get_mut("reference").and_then(Value::as_object_mut) else { return; };
    reference.remove("index_hints");
    reference.remove("exchange");
    if reference.get("retrieve_response").is_some_and(|v| !v.is_null()) {
        reference.remove("artifact_id");
    }
    // Only the capture receiver sets this field for an exec delivery.
    let Some(streams) = reference.remove("streams") else { return; };
    for name in ["stdout", "stderr"] {
        if let Some(locator) = streams.get(name) {
            reference.insert(format!("retrieve_{name}"), locator.clone());
        }
    }
    for name in ["stdout", "stderr"] {
        let Some(stream) = delivery.pointer_mut(&format!("/output/{name}")).and_then(Value::as_object_mut) else { continue; };
        if let Some(retained) = stream.get_mut("retained").and_then(Value::as_object_mut) {
            if retained.get("complete") == Some(&Value::Bool(true))
                && retained.get("write_error").is_none_or(Value::is_null) {
                stream.remove("retained");
            } else {
                retained.remove("path");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_delivery_keeps_real_stream_receipts_and_unrelated_product_fields() {
        let original = json!({"output":{"stdout":{"retained":{"complete":true,"path":"/tmp/gone"}},
            "stderr":{"retained":{"complete":false,"write_error":"disk","path":"/tmp/gone"}},
            "exchange":"tool data","process_settled":false},
            "reference":{"artifact_id":"duplicate","exchange":{"old":1},"index_hints":[{}],
            "streams":{"stdout":{"relative_path":"stdout.bin"}},"retrieve_response":{"relative_path":"protocol.stdout"}}});
        let mut output=original.clone();
        model_result(&mut output);
        assert_eq!(output["output"]["exchange"],"tool data");
        assert_eq!(output["output"]["stderr"]["retained"],json!({"complete":false,"write_error":"disk"}));
        assert!(!output.to_string().contains("/tmp/gone"));
        assert!(original.to_string().contains("/tmp/gone"));
        let expected=json!({"retrieve_response":{"relative_path":"protocol.stdout"},"retrieve_stdout":{"relative_path":"stdout.bin"}});
        assert_eq!(output["reference"],expected);
    }

    fn user(text: &str) -> Recorded<Value> {
        Recorded::Message(Message { role: Role::User, content: text.into() })
    }

    fn native(output: Value) -> Recorded<Value> {
        Recorded::Turn(json!({"version":1,"provider":"openai_responses","output":output}))
    }

    #[test]
    fn stable_prefix_then_latest_boundary_restores_only_current_working_data() {
        let mut history = vec![user("initial-task"), user("prior-steering")];
        let mut live = Live::default();
        let mut pad = Projection::default();
        pad.update(true, &json!({"entries":[{"id":2,"title":"goal-title","summary":"brief","revision":1}],"total":1})).unwrap();
        pad.update(false, &json!({"entries":[{"id":1,"title":"notes","body":"superseded","revision":1}]})).unwrap();
        assert_eq!(live.prepare(&mut history, 1, &pad, &Effort::Low), Effort::Low);
        let prefix = serde_json::to_value(&live.entries).unwrap();
        history.push(native(json!([
            {"type":"reasoning","encrypted_content":"old-cipher"},
            {"type":"function_call","call_id":"prev","name":"read","arguments":"{}"}
        ])));
        history.push(Recorded::ToolResult { id:"prev".into(), output:json!({"text":"old-result"}) });
        pad.update(false, &json!({"entries":[{"id":1,"title":"notes","body":"revised-note","revision":2}]})).unwrap();
        assert_eq!(live.prepare(&mut history, 1, &pad, &Effort::High), Effort::Low);
        let before = serde_json::to_value(&live.entries).unwrap();
        assert_eq!(&before.as_array().unwrap()[..4], prefix.as_array().unwrap().as_slice());
        assert_eq!(before.to_string().matches("goal-title").count(), 1);
        assert!(before.to_string().contains("revised-note"));
        assert!(before.to_string().contains("old-cipher"));
        assert_eq!(before[7]["continuation"]["output"][0]["reasoning"]["effort"], "high");

        history.push(native(json!([
            {"type":"reasoning","encrypted_content":"before-boundary"},
            {"type":"compaction","encrypted_content":"new-cipher"},
            {"type":"configuration_update","reasoning":{"effort":"high"}},
            {"type":"function_call","name":"read","call_id":"new","arguments":"{}"}
        ])));
        history.push(Recorded::ToolResult { id:"new".into(), output:json!({"text":"new-result"}) });
        history.push(user("fresh-steering"));
        live.prepare(&mut history, 1, &pad, &Effort::High);
        let after = serde_json::to_value(&live.entries).unwrap();
        assert_eq!(after[0]["continuation"]["output"][0]["encrypted_content"], "new-cipher");
        assert_eq!(after[0]["continuation"]["output"][1]["type"], "configuration_update");
        assert_eq!(after[0]["continuation"]["output"][2]["call_id"], "new");
        assert_eq!(after[1]["id"], "new");
        assert_eq!(after[3]["message"]["content"], "fresh-steering");
        for text in ["old-cipher","before-boundary","superseded","old-result"] {
            assert!(!after.to_string().contains(text));
        }
        for text in ["goal-title","revised-note","initial-task","prior-steering","fresh-steering","new-result"] {
            assert_eq!(after.to_string().matches(text).count(), 1);
        }
        assert_eq!(live.initial, 0);
        assert_eq!(live.restored, Some(2));
        let durable = serde_json::to_string(&crate::turn_endpoint::to_turn_context(&history)).unwrap();
        assert!(durable.contains("old-result"));
        assert!(!durable.contains("cipher"));
        assert!(!durable.contains("Earlier context for reference"));
        let input = turn::Input { origin:Some(turn::InputOrigin { initial_entries:0, invocation:3 }),
            context:live.entries.clone(), tools:vec![] };
        let stats = crate::stats::body(&input, &pad, &live.sections, live.restored);
        assert_eq!(stats["restored_context_bytes"], serde_json::to_vec(&after[2]["message"]).unwrap().len());
        assert_eq!(stats["steering_bytes"], serde_json::to_vec(&after[3]["message"]).unwrap().len());
        assert_eq!(stats["run_scratch"]["items"], 1);

        // A later retirement cannot rewrite a message that was already sent.
        pad.update(false, &json!({"entries":[]})).unwrap();
        live.prepare(&mut history, 1, &pad, &Effort::High);
        let retired = serde_json::to_value(&live.entries).unwrap();
        assert_eq!(retired.as_array().unwrap().len(), after.as_array().unwrap().len()+1);
        assert!(retired.as_array().unwrap().last().unwrap()["message"]["content"]
            .as_str().unwrap().contains("Retired IDs [1]"));
        history.push(native(json!([{"type":"compaction","encrypted_content":"last-cipher"},
            {"type":"configuration_update","reasoning":{"effort":"high"}}])));
        live.prepare(&mut history, 1, &pad, &Effort::High);
        let again = serde_json::to_string(&live.entries).unwrap();
        assert_eq!(again.matches("Earlier context for reference").count(), 1);
        assert_eq!(again.matches("fresh-steering").count(), 1);
        assert!(!again.contains("revised-note"));
        assert!(!again.contains("new-cipher"));
    }
}
