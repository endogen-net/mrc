//! Normalized public text delivery, separate from diagnostic observations.
use crate::contract::Failure;
pub use mrc_wire_provider::turn::{TextChannel, TextDelta, TextPhase};
use protocol::validation::Validate;
use serde_json::Value;

pub trait TextSink: Send {
    /// Failure stops further provider consumption. Updates never imply completion.
    fn emit(&mut self, delta: &TextDelta) -> Result<(), Failure>;
    /// Optional text delivery may stop at its byte budget without failing the
    /// required provider exchange. Protocol-invalid text remains an error.
    fn required_delivery(&self) -> bool { true }
}
pub struct Ignore;
impl TextSink for Ignore {
    fn emit(&mut self, _: &TextDelta) -> Result<(), Failure> { Ok(()) }
}

/// Normalize message metadata alongside deltas; only Turn knows provider events.
#[derive(Default)]
pub(crate) struct Decoder {
    phases: std::collections::BTreeMap<u64, TextPhase>,
    // Compare provider text before redaction: a credential may span deltas but
    // appear whole in a completed snapshot. Never publish these buffers directly.
    summaries: std::collections::BTreeMap<(u64, u64), zeroize::Zeroizing<String>>,
    summary_bytes: usize,
}
impl Decoder {
    pub(crate) fn updates(&mut self, event: &Value, summaries: bool) -> Result<Vec<TextDelta>, Failure> {
        if let Some(update) = self.delta(event, summaries)? {
            if update.channel == TextChannel::ReasoningSummary {
                self.remember_summary(&update)?;
            }
            return Ok(vec![update]);
        }
        let mut updates = Vec::new();
        if !summaries { return Ok(updates); }
        let bad = || Failure::uncertain("provider_event_invalid");
        match event["type"].as_str() {
            Some("response.reasoning_summary_text.done") => {
                self.complete_summary(event["output_index"].as_u64().ok_or_else(bad)?,
                    event["summary_index"].as_u64().ok_or_else(bad)?,
                    event["text"].as_str().ok_or_else(bad)?, &mut updates)?;
            }
            Some("response.reasoning_summary_part.done") if event["part"]["type"] == "summary_text" => {
                self.complete_summary(event["output_index"].as_u64().ok_or_else(bad)?,
                    event["summary_index"].as_u64().ok_or_else(bad)?,
                    event["part"]["text"].as_str().ok_or_else(bad)?, &mut updates)?;
            }
            Some("response.output_item.done") if event["item"]["type"] == "reasoning" => {
                self.complete_item(event["output_index"].as_u64().ok_or_else(bad)?, &event["item"], &mut updates)?;
            }
            Some("response.completed") => {
                if let Some(items) = event["response"]["output"].as_array() {
                    for (index, item) in items.iter().enumerate() {
                        self.complete_item(index as u64, item, &mut updates)?;
                    }
                }
            }
            _ => (), // Never use reasoning_text or encrypted/private content.
        }
        Ok(updates)
    }

    fn complete_item(&mut self, index: u64, item: &Value, updates: &mut Vec<TextDelta>) -> Result<(), Failure> {
        if item["type"] != "reasoning" { return Ok(()); }
        let bad = || Failure::uncertain("provider_event_invalid");
        let parts = item["summary"].as_array().ok_or_else(bad)?;
        for (part, value) in parts.iter().enumerate() {
            if value["type"] == "summary_text" {
                self.complete_summary(index, part as u64, value["text"].as_str().ok_or_else(bad)?, updates)?;
            }
        }
        Ok(())
    }

    fn complete_summary(&mut self, output_index: u64, part_index: u64, text: &str, updates: &mut Vec<TextDelta>) -> Result<(), Failure> {
        if output_index >= 10000 || part_index >= 10000 {
            return Err(Failure::uncertain("provider_event_invalid"));
        }
        let previous = self.summaries.get(&(output_index, part_index)).map(|s| s.as_str()).unwrap_or("");
        let suffix = text.strip_prefix(previous).ok_or_else(|| {
            let mut failure = Failure::uncertain("provider_conflicting_output");
            failure.facts = serde_json::json!({"boundary":"reasoning_summary","output_index":output_index,"summary_index":part_index,
                "comparison":"incoming_must_extend_previous","comparison_basis":"public text before credential redaction","previous":previous,"incoming":text,
                "common_prefix_bytes":previous.bytes().zip(text.bytes()).take_while(|(a,b)|a==b).count()}).as_object().unwrap().clone();
            failure
        })?;
        if suffix.is_empty() { return Ok(()); }
        let update = TextDelta { channel: TextChannel::ReasoningSummary, phase: None,
            output_index, part_index, text: suffix.into() };
        self.remember_summary(&update)?;
        updates.push(update);
        Ok(())
    }

    fn remember_summary(&mut self, update: &TextDelta) -> Result<(), Failure> {
        let bytes = self.summary_bytes.saturating_add(update.text.len());
        if bytes > crate::definitions::MAX_STREAM_BYTES {
            let mut failure = Failure::uncertain("response_limit");
            failure.facts = serde_json::json!({"boundary":"turn_reasoning_summary","observed_bytes":bytes,"limit_bytes":crate::definitions::MAX_STREAM_BYTES}).as_object().unwrap().clone();
            return Err(failure);
        }
        self.summary_bytes = bytes;
        self.summaries.entry((update.output_index, update.part_index)).or_default().push_str(&update.text);
        Ok(())
    }

    fn delta(&mut self, event: &Value, summaries: bool) -> Result<Option<TextDelta>, Failure> {
        if event["type"] == "response.output_item.added" && event["item"]["type"] == "message" {
            let phase = match event["item"]["phase"].as_str() {
                Some("commentary") => Some(TextPhase::Commentary),
                Some("final_answer") => Some(TextPhase::FinalAnswer),
                _ => None,
            };
            if let Some(phase) = phase {
                let index = event["output_index"].as_u64()
                    .filter(|index| *index < 10000)
                    .ok_or_else(|| Failure::uncertain("provider_event_invalid"))?;
                self.phases.insert(index, phase);
            }
        }
        let (channel, part) = match event["type"].as_str() {
            Some("response.refusal.delta") if event["output_index"].as_u64().and_then(|i|self.phases.get(&i))==Some(&TextPhase::Commentary)
                => (TextChannel::Answer, "content_index"),
            // Refusal text is delivered by the authoritative final product in plain text.
            Some("response.output_text.delta") => (TextChannel::Answer, "content_index"),
            Some("response.reasoning_summary_text.delta") if summaries => (TextChannel::ReasoningSummary, "summary_index"),
            _ => return Ok(None), // Never expose reasoning_text or encrypted/private content.
        };
        let bad = || Failure::uncertain("provider_event_invalid");
        let text = event["delta"].as_str().ok_or_else(bad)?;
        let update = TextDelta {
            channel,
            phase: if channel == TextChannel::Answer {
                event["output_index"].as_u64().and_then(|index| self.phases.get(&index).copied())
            } else { None },
            output_index: event["output_index"].as_u64().ok_or_else(bad)?,
            part_index: event[part].as_u64().ok_or_else(bad)?,
            text: text.into(),
        };
        if update.text.is_empty() { return Ok(None); }
        update.validate().map_err(|_| bad())?;
        Ok(Some(update))
    }
}

/// Hold only a possible bearer prefix at each text-part boundary, so a bearer
/// split over SSE events cannot escape the ordinary provider scrubber.
pub(crate) struct SafeText<'a, S: ?Sized> {
    sink: &'a mut S,
    bearer: &'a str,
    pending: std::collections::BTreeMap<(u8, u64, u64), TextDelta>,
}
impl<'a, S: TextSink + ?Sized> SafeText<'a, S> {
    pub(crate) fn new(sink: &'a mut S, bearer: &'a str) -> Self {
        Self { sink, bearer, pending: Default::default() }
    }
    pub(crate) fn required_delivery(&self) -> bool { self.sink.required_delivery() }
    pub(crate) fn emit(&mut self, mut update: TextDelta) -> Result<(), Failure> {
        let key = (match update.channel { TextChannel::Answer => 0, TextChannel::ReasoningSummary => 1 }, update.output_index, update.part_index);
        if let Some(previous) = self.pending.remove(&key) { update.text.insert_str(0, &previous.text); }
        if !self.bearer.is_empty() { update.text = update.text.replace(self.bearer, "[credential omitted]"); }
        let held = (1..self.bearer.len()).rev().find(|&n|
            self.bearer.is_char_boundary(n) && update.text.ends_with(&self.bearer[..n])).unwrap_or(0);
        let tail = update.text.split_off(update.text.len() - held);
        if !update.text.is_empty() { self.sink.emit(&update)?; }
        if !tail.is_empty() { update.text = tail; self.pending.insert(key, update); }
        Ok(())
    }
    /// Only explicit provider completion flushes any remaining harmless prefix.
    /// Failed/interrupted output remains provisional and does not flush it.
    pub(crate) fn finish(&mut self) -> Result<(), Failure> {
        for (_, delta) in std::mem::take(&mut self.pending) { self.sink.emit(&delta)?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[derive(Default)]
    struct Capture(Vec<TextDelta>);
    impl TextSink for Capture {
        fn emit(&mut self, delta: &TextDelta) -> Result<(), Failure> { self.0.push(delta.clone()); Ok(()) }
    }
    #[test]
    fn selects_only_public_text_and_preserves_part_identity() {
        let mut decoder = Decoder::default();
        let answer = json!({"type":"response.output_text.delta","output_index":2,"content_index":3,"delta":"Hi"});
        let summary = json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":1,"delta":"Public summary"});
        assert_eq!(decoder.delta(&answer, true).unwrap().unwrap().channel, TextChannel::Answer);
        let update = decoder.delta(&summary, true).unwrap().unwrap();
        assert_eq!(update.channel, TextChannel::ReasoningSummary); assert_eq!(update.part_index, 1);
        assert!(decoder.delta(&summary, false).unwrap().is_none());
        for kind in ["response.reasoning_text.delta", "response.function_call_arguments.delta", "response.output_item.done"] {
            assert!(decoder.delta(&json!({"type":kind,"delta":"private"}), true).unwrap().is_none());
        }
        for field in ["delta", "output_index", "content_index"] {
            let mut invalid = answer.clone(); invalid.as_object_mut().unwrap().remove(field);
            assert_eq!(decoder.delta(&invalid, true).unwrap_err().code, "provider_event_invalid");
        }
    }
    #[test]
    fn message_phases_follow_item_identity_not_text_content() {
        let mut decoder = Decoder::default();
        for (index, phase) in [(0, "commentary"), (1, "final_answer")] {
            assert!(decoder.delta(&json!({"type":"response.output_item.added",
                "output_index":index,"item":{"type":"message","phase":phase}}), true).unwrap().is_none());
        }
        for (index, phase) in [(0, TextPhase::Commentary), (1, TextPhase::FinalAnswer)] {
            let delta = decoder.delta(&json!({"type":"response.output_text.delta",
                "output_index":index,"content_index":0,"delta":"arbitrary text"}), true).unwrap().unwrap();
            assert_eq!(delta.phase, Some(phase));
        }
        let summary = decoder.delta(&json!({"type":"response.reasoning_summary_text.delta",
            "output_index":0,"summary_index":0,"delta":"summary"}), true).unwrap().unwrap();
        assert_eq!(summary.phase, None);
    }

    #[test]
    fn split_bearer_is_redacted_and_parts_are_independent() {
        let mut capture = Capture::default();
        let mut safe = SafeText::new(&mut capture, "secret-token");
        for (channel, text) in [(TextChannel::Answer, "hello sec"), (TextChannel::ReasoningSummary, "summary"), (TextChannel::Answer, "ret-token world")] {
            safe.emit(TextDelta { channel, phase: None, output_index:0, part_index:0, text:text.into() }).unwrap();
        }
        safe.finish().unwrap();
        assert_eq!(capture.0.iter().filter(|d| d.channel == TextChannel::Answer).map(|d| d.text.as_str()).collect::<String>(), "hello [credential omitted] world");
        assert_eq!(capture.0.iter().find(|d| d.channel == TextChannel::ReasoningSummary).unwrap().text, "summary");
    }

    #[test]
    fn completed_summaries_append_only_unseen_suffixes_per_part() {
        let mut decoder = Decoder::default();
        let heading = json!({"type":"response.reasoning_summary_text.delta","output_index":2,"summary_index":1,"delta":"**Heading**"});
        assert_eq!(decoder.updates(&heading, true).unwrap()[0].text, "**Heading**");
        let done = json!({"type":"response.reasoning_summary_text.done","output_index":2,"summary_index":1,"text":"**Heading**\nBody 界"});
        let updates = decoder.updates(&done, true).unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].text, "\nBody 界");
        assert_eq!((updates[0].output_index, updates[0].part_index), (2, 1));
        assert!(decoder.updates(&done, true).unwrap().is_empty());
        let other = json!({"type":"response.reasoning_summary_part.done","output_index":0,"summary_index":1,
            "part":{"type":"summary_text","text":"Independent"}});
        assert_eq!(decoder.updates(&other, true).unwrap()[0].text, "Independent");
        let other = json!({"type":"response.reasoning_summary_part.done","output_index":2,"summary_index":0,
            "part":{"type":"summary_text","text":"Another part"}});
        assert_eq!(decoder.updates(&other, true).unwrap()[0].text, "Another part");
    }

    #[test]
    fn conflicting_or_malformed_summary_completion_is_not_guessed() {
        for text in ["Different", "Head", ""] {
            let mut decoder = Decoder::default();
            decoder.updates(&json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"Heading"}), true).unwrap();
            let failure = decoder.updates(&json!({"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":text}), true).unwrap_err();
            assert_eq!(failure.code, "provider_conflicting_output");
            assert_eq!(failure.facts["summary_index"], 0);
        }
        for invalid in [
            json!({"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0}),
            json!({"type":"response.reasoning_summary_text.done","output_index":10000,"summary_index":0,"text":"x"}),
            json!({"type":"response.reasoning_summary_part.done","output_index":0,"summary_index":-1,"part":{"type":"summary_text","text":"x"}}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","summary":[{"type":"summary_text"}]}}),
        ] {
            assert_eq!(Decoder::default().updates(&invalid, true).unwrap_err().code, "provider_event_invalid");
        }
    }

    #[test]
    fn summary_tracking_is_bounded_without_counting_repeated_snapshots() {
        let mut decoder = Decoder::default();
        decoder.summary_bytes = crate::definitions::MAX_STREAM_BYTES - 1;
        let done = json!({"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":"x"});
        assert_eq!(decoder.updates(&done, true).unwrap()[0].text, "x");
        assert!(decoder.updates(&done, true).unwrap().is_empty());
        let longer = json!({"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":"xy"});
        let failure = decoder.updates(&longer, true).unwrap_err();
        assert_eq!(failure.code, "response_limit");
        assert_eq!(failure.facts["boundary"], "turn_reasoning_summary");
    }
}
