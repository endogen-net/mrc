//! Transcript presentation of provisional text. Rapid deltas share a block;
//! final products, never deltas, establish completion.
use crate::failure::Failure;
use presentation::{content::Content, style::Style, model::EntryId};
use protocol::{TraceId, validation::Validate};
use mrc_wire_session::run;
use mrc_wire_provider::turn::{TextChannel,TextPhase};
use std::collections::{BTreeMap,HashMap};

/// Presentation boundaries remain separate from answer bytes. A consumer may
/// decode answer JSON without feeding labels or reasoning into its parser.
pub enum Part {
    Begin { entry: EntryId, trace: TraceId, channel: TextChannel, phase: Option<TextPhase>, label: &'static str },
    Resume { entry: EntryId, trace: TraceId },
    Text(String),
    End,
    Notice(String),
    DiscardDraft { trace: TraceId, notice: &'static str },
    Settle(Vec<EntryId>),
}
impl Part {
    pub fn plain(&self)->String {
        match self {
            Self::Begin {label,..}=>{let visible=match *label {"assistant (streaming)"|"assistant (final)"=>"assistant",other=>other};format!("\n[{visible}]\n")},
            Self::Text(text)|Self::Notice(text)=>text.clone(),
            Self::End=>"\n".into(),
            Self::DiscardDraft { notice, .. } => format!("\n[{notice}]\n"),
            Self::Settle(_) | Self::Resume { .. } => String::new(),
        }
    }
}
// Run numbers every text channel together. A gap cannot be attributed to
// a particular channel, so later answer bytes must wait for the product.
#[derive(Default)]
struct StreamCursor {
    last: u64,
    missing: bool,
}
#[derive(Default)]
pub struct Text {
    presentation:crate::presentation::Presentation,
    defer_answer:bool,
    skipped_answer_prefix:bool,
    current:Option<(TraceId,usize,TextChannel,Option<TextPhase>,u64,u64)>,
    pending:Vec<Part>,
    entries:HashMap<(TraceId,usize,u8,u8,u64,u64),EntryId>,
    next_entry:u64,
    answers:HashMap<TraceId,BTreeMap<usize,(EntryId,String)>>,
    sequences:HashMap<(TraceId,String),StreamCursor>,
}
impl Text {
    pub fn configure_presentation(&mut self, options: presentation::Options) { self.presentation.configure(options); }
    /// A reattached structured stream may start in the middle of a document.
    /// Keep reasoning/commentary live, but wait for authoritative answer text.
    pub fn defer_answer(&mut self, defer:bool) { self.defer_answer=defer; self.skipped_answer_prefix=false; }
    pub fn admit_output_format(&mut self,format:Option<mrc_wire_provider::turn::OutputFormat>,stream_from_start:bool) {
        self.set_output_format(format);
        self.defer_answer=!stream_from_start || self.skipped_answer_prefix;
    }
    pub fn set_output_format(&mut self,format:Option<mrc_wire_provider::turn::OutputFormat>) {
        self.set_schema(match format {Some(mrc_wire_provider::turn::OutputFormat::JsonSchema{schema,..})=>Some(schema),_=>None});
    }
    pub fn set_schema(&mut self, schema: Option<serde_json::Value>) {
        if self.presentation.set_schema(schema) && !self.answers.is_empty() {
            // A new format resets the presenters. Wait for a full product.
            if matches!(self.current, Some((_, _, TextChannel::Answer, phase, _, _))
                if phase != Some(TextPhase::Commentary)) {
                self.pending.clear();
                self.current = None;
            }
            self.answers.clear();
            self.skipped_answer_prefix = true;
            self.defer_answer = true;
        }
    }
    pub fn record(&mut self,trace:TraceId,value:&serde_json::Value)->Result<String,Failure> { self.record_styled(trace,value).map(|c|c.plain()) }
    pub fn flush(&mut self)->String { self.flush_styled().plain() }
    pub fn close(&mut self)->String { self.close_styled().plain() }
    pub fn finish(&mut self,trace:TraceId,texts:&[String],complete:bool)->String { self.finish_styled(trace,texts,complete).plain() }
    pub fn stop(&mut self)->String { self.stop_styled().plain() }
    pub fn interrupted(&mut self,trace:TraceId)->String { self.interrupted_styled(trace).plain() }
    pub fn record_styled(&mut self,trace:TraceId,value:&serde_json::Value)->Result<Content,Failure> {
        let parts=self.record_parts(trace,value)?;
        Ok(self.presentation.render(parts))
    }
    pub fn record_parts(&mut self,trace:TraceId,value:&serde_json::Value)->Result<Vec<Part>,Failure> {
        let frame:run::StreamFrame=serde_json::from_value(value.clone()).map_err(|_|invalid())?;
        frame.validate().map_err(|_|invalid())?;
        if frame.trace_id!=trace {return Err(invalid());}
        let run::StreamData::Delta(update)=frame.result else{return Err(invalid())};
        let cursor = self.sequences.entry((trace, update.run_id)).or_default();
        if update.sequence <= cursor.last {
            return Ok(Vec::new());
        }
        cursor.missing |= update.sequence - cursor.last > 1;
        cursor.last = update.sequence;
        let missing = cursor.missing;
        // Hold the trusted prefix in its presenter. Ignore later draft answer
        // bytes until the product can supply a verified continuation.
        let mut out = Vec::new();
        let delta=update.delta;
        if (self.defer_answer || missing) && delta.channel==TextChannel::Answer && delta.phase!=Some(TextPhase::Commentary) {
            if self.defer_answer {
                self.skipped_answer_prefix=true;
            }
            return Ok(out);
        }
        let key=(trace,update.turn,delta.channel,delta.phase,delta.output_index,delta.part_index);
        let identity=(trace,update.turn,delta.channel as u8,delta.phase.map_or(0,|p|p as u8 + 1),delta.output_index,delta.part_index);
        let entry=*self.entries.entry(identity).or_insert_with(|| { self.next_entry+=1; EntryId(self.next_entry) });
        if self.current.as_ref()!=Some(&key) {
            out.extend(self.close_parts());
            let label=match (delta.channel, delta.phase) {
                (TextChannel::Answer, Some(TextPhase::Commentary))=>"assistant (commentary)",
                (TextChannel::Answer, _)=>"assistant (streaming)",
                (TextChannel::ReasoningSummary, _)=>"reasoning summary",
            };
            self.pending.push(Part::Begin{entry,trace,channel:delta.channel,phase:delta.phase,label});self.current=Some(key);
        }
        if delta.channel == TextChannel::Answer && delta.phase != Some(TextPhase::Commentary) {
            let draft = self.answers.entry(trace).or_default().entry(update.turn)
                .or_insert_with(|| (entry, String::new()));
            draft.0 = entry;
            draft.1.push_str(&delta.text);
        }
        self.pending.push(Part::Text(delta.text));Ok(out)
    }
    /// Called at a short presentation interval, not for each arriving delta.
    pub fn flush_parts(&mut self)->Vec<Part> {std::mem::take(&mut self.pending)}
    pub fn flush_styled(&mut self)->Content {let parts=self.flush_parts();self.presentation.render(parts)}
    /// A cosmetic close/suspension does not finish an answer. Only a native
    /// Run transition past its Turn, or authoritative recovery, releases usage.
    pub fn has_pending_answer(&self,trace:TraceId,completed_through:usize)->bool {
        self.answers.get(&trace).is_some_and(|answers|
            answers.keys().any(|turn| *turn>completed_through))
    }
    pub fn close_parts(&mut self)->Vec<Part> {
        let mut out=self.flush_parts();if self.current.take().is_some(){out.push(Part::End);}out
    }
    pub fn close_styled(&mut self)->Content {let parts=self.close_parts();self.presentation.render(parts)}
    pub fn finish_styled(&mut self,trace:TraceId,texts:&[String],complete:bool)->Content {
        let parts=self.finish_parts(trace,texts,complete);
        let (notices,parts):(Vec<_>,Vec<_>)=parts.into_iter().partition(|part|matches!(part,Part::Notice(_)));
        let mut out=self.presentation.render(parts);
        out.extend(&self.presentation.finish(trace));
        out.extend(&self.presentation.render(notices));out
    }
    pub fn finish_parts(&mut self,trace:TraceId,texts:&[String],complete:bool)->Vec<Part> {
        let mut out = self.flush_parts();
        let streamed = self.answers.remove(&trace).unwrap_or_default();
        let final_texts: Vec<_> = texts.iter().filter(|text| !text.is_empty()).collect();
        let mut consumed = 0;
        if let Some((&turn, (entry, prefix))) = streamed.last_key_value() {
            let index = streamed.len() - 1;
            // Each earlier turn must match in full before the last received
            // turn can be continued. Compare original bytes before formatting.
            let earlier_match = streamed.values().take(index).zip(&final_texts)
                .all(|((_, draft), product)| draft == *product);
            if earlier_match && let Some(suffix) = final_texts.get(index)
                .and_then(|product| product.strip_prefix(prefix.as_str()))
            {
                consumed = index + 1;
                if !suffix.is_empty() {
                    let same_block = self.current.as_ref().is_some_and(|(id, t, channel, phase, _, _)|
                        *id == trace && *t == turn && *channel == TextChannel::Answer
                            && *phase != Some(TextPhase::Commentary));
                    if !same_block {
                        out.extend(self.close_parts());
                    }
                    out.push(Part::Resume { entry: *entry, trace });
                    out.push(Part::Text(suffix.to_owned()));
                    out.push(Part::End);
                    self.current = None;
                }
            }
        }
        out.extend(self.close_parts());
        if consumed < final_texts.len() {
            if consumed == 0 && !streamed.is_empty() {
                out.push(Part::DiscardDraft {
                    trace,
                    notice: "Live answer differs. The returned answer follows.",
                });
            }
            out.push(self.settle(trace));
            let label=if complete {"assistant (final)"}else{"assistant (partial)"};
            for text in final_texts.into_iter().skip(consumed) {
                self.next_entry+=1;
                let entry=EntryId(self.next_entry);
                self.entries.insert((trace,usize::MAX,0,0,entry.0,0),entry);
                out.push(Part::Begin{entry,trace,channel:TextChannel::Answer,phase:None,label});
                out.push(Part::Text(text.clone()));out.push(Part::End);
            }
        }
        out.push(self.settle(trace));
        if !complete {out.push(Part::Notice(format!("[{trace}] no completed answer confirmed for this interaction\n")));}
        self.sequences.retain(|(id,_),_|*id!=trace);out
    }
    fn settle(&mut self,trace:TraceId)->Part {
        let mut entries=Vec::new();
        self.entries.retain(|key,id| { if key.0==trace { entries.push(*id); false } else { true } });
        entries.sort(); Part::Settle(entries)
    }
    pub fn settle_parts(&mut self,trace:TraceId)->Vec<Part> {
        let mut parts=self.close_parts(); parts.push(self.settle(trace)); parts
    }
    /// End a live attachment without discarding schema sections held for order.
    pub fn stop_styled(&mut self)->Content {
        let mut out=self.close_styled();
        let mut traces=self.entries.keys().map(|key|key.0).chain(self.answers.keys().copied()).chain(self.sequences.keys().map(|(trace,_)|*trace)).collect::<Vec<_>>();
        traces.sort_by_key(|id|id.to_string());traces.dedup();
        for trace in traces {out.extend(&self.interrupted_styled(trace));}out
    }
    pub fn interrupted_styled(&mut self,trace:TraceId)->Content {
        let parts=self.settle_parts(trace);
        let mut out=self.presentation.render(parts);
        out.extend(&self.presentation.finish(trace));
        if self.answers.remove(&trace).is_some(){out.extend(&Content::text(&format!("[{trace}] streamed answer is partial / unconfirmed\n"), Style::default()));}
        self.sequences.retain(|(id,_),_|*id!=trace);out
    }
}
fn invalid()->Failure {Failure::new("dependency_error",true)}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn trace()->TraceId {"11111111-1111-4111-8111-111111111111".parse().unwrap()}
    fn frame(sequence:u64,text:&str,channel:&str)->serde_json::Value {json!({
        "protocol":"mrc-component","version":1,"trace_id":trace(),
        "result":{"type":"text_delta","run_id":"11111111111111111111111111111111","turn":1,
            "sequence":sequence,"timestamp_ms":0,"delta":{"channel":channel,"output_index":0,"part_index":0,"text":text}}})}
    #[test]
    fn answer_usage_protection_survives_cosmetic_close() {
        let mut text=Text::default();let id=trace();
        assert!(!text.has_pending_answer(id,0));
        text.record(id,&frame(1,"Yes","answer")).unwrap();
        text.close_styled();
        assert!(text.has_pending_answer(id,0));
        assert!(!text.has_pending_answer(id,1));
        text.finish(id,&["Yes, complete.".into()],true);
        assert!(!text.has_pending_answer(id,0));
    }
    #[test]
    fn deferred_answer_keeps_reasoning_and_commentary_live() {
        let mut text=Text::default();
        text.set_schema(Some(json!({"type":"object","properties":{"summary":{"type":"string","title":"Summary"}}})));
        text.defer_answer(true);
        assert!(text.record(trace(),&frame(1,"missing-prefix suffix", "answer")).unwrap().is_empty());
        assert!(text.flush().is_empty());
        text.record(trace(),&frame(2,"Reasoning summary.","reasoning_summary")).unwrap();
        assert!(text.flush().contains("Reasoning summary."));
        let mut commentary=frame(3,"Checking files.","answer");
        commentary["result"]["delta"]["phase"]=json!("commentary");
        text.record(trace(),&commentary).unwrap();
        assert!(text.flush().contains("Checking files."));
        text.record(trace(),&frame(4,r#"suffix"}"#,"answer")).unwrap();
        let answer=text.finish(trace(),&[r#"{"summary":"Complete result"}"#.into()],true);
        assert!(answer.contains("Summary") && answer.contains("Complete result"));
        assert!(!answer.contains("suffix"));
        // A subsequent local submission explicitly restores ordinary streaming.
        text.defer_answer(false);
        text.record(trace(),&frame(1,r#"{"summary":"New result"}"#,"answer")).unwrap();
        assert!(text.close().contains("New result"));
    }
    #[test]
    fn adjacent_reasoning_parts_share_one_transcript_label() {
        let mut text = Text::default();
        let first = frame(1, "First thought.", "reasoning_summary");
        let mut second = frame(2, "Second thought.", "reasoning_summary");
        second["result"]["delta"]["part_index"] = serde_json::json!(1);
        // Change the protocol content-part identity, retaining the channel.
        let mut output = text.record(trace(), &first).unwrap();
        output.push_str(&text.flush());
        output.push_str(&text.record(trace(), &second).unwrap());
        output.push_str(&text.close());
        assert_eq!(output.matches("[reasoning summary]").count(), 1);
        assert!(output.contains("First thought."));
        assert!(output.contains("Second thought."));
        assert!(!output.contains(&trace().to_string()));
    }
    #[test]
    fn commentary_is_displayed_separately_and_not_reconciled_as_answer() {
        let mut text=Text::default();
        let mut commentary=frame(1,"Checking files.","answer");
        commentary["result"]["delta"]["phase"]=json!("commentary");
        text.record(trace(),&commentary).unwrap();
        assert!(text.flush().contains("assistant (commentary)]\nChecking files."));
        let mut answer=frame(2,r#"{"summary":"Done"}"#,"answer");
        answer["result"]["delta"]["phase"]=json!("final_answer");
        answer["result"]["delta"]["output_index"]=json!(1);
        text.record(trace(),&answer).unwrap();
        assert!(text.flush().contains(r#"{"summary":"Done"}"#));
        assert_eq!(text.finish(trace(),&[r#"{"summary":"Done"}"#.into()],true),"\n");
    }
    #[test]
    fn rapid_deltas_form_one_block_and_final_is_not_repeated() {
        let mut text=Text::default();
        assert!(text.record(trace(),&frame(1,"Test ","answer")).unwrap().is_empty());
        assert!(text.record(trace(),&frame(2,"received!","answer")).unwrap().is_empty());
        let displayed=text.flush();assert!(displayed.contains("Test received!"));
        assert_eq!(displayed.matches("assistant").count(),1);assert!(!displayed.contains("protocol"));
        assert_eq!(text.finish(trace(),&["Test received!".into()],true),"\n");
    }
    #[test]
    fn reasoning_is_separate_and_changed_final_remains_authoritative() {
        let mut text=Text::default();text.record(trace(),&frame(1,"Thinking","reasoning_summary")).unwrap();
        let previous=text.record(trace(),&frame(2,"Draft","answer")).unwrap();assert!(previous.contains("reasoning summary]\nThinking"));
        let final_text=text.finish(trace(),&["Correct answer".into()],true);assert!(final_text.contains("assistant]\nCorrect answer"));
    }
    #[test]
    fn interruption_preserves_draft_without_claiming_completion() {
        let mut text=Text::default();text.record(trace(),&frame(1,"Partial","answer")).unwrap();
        let displayed=text.interrupted(trace());assert!(displayed.contains("Partial"));assert!(displayed.contains("partial / unconfirmed"));
        let mut invalid=frame(1,"wrong","answer");invalid["version"]=json!(999);
        assert!(text.record(trace(),&invalid).is_err());
    }
    #[test]
    fn streamed_and_reconciled_answers_hide_root_history_note() {
        let mut text=Text::default();
        text.set_schema(Some(json!({"properties":{"history_note":{"type":"string"},"answer":{"type":"string"}}})));
        let mut output=text.record(trace(),&frame(1,r#"{"history_note":"private "#,"answer")).unwrap();
        output+=&text.record(trace(),&frame(2,r#"note","answer":"visible"}"#,"answer")).unwrap();
        output+=&text.finish(trace(),&[r#"{"history_note":"replacement note","answer":"corrected"}"#.into()],true);
        assert!(output.contains("visible") && output.contains("corrected"),"{output}");
        assert!(!output.contains("private") && !output.contains("note"),"{output}");
    }

    #[test]
    fn missing_or_late_admission_renders_only_authoritative_answer_fields() {
        use mrc_wire_provider::turn::OutputFormat;
        let schema=json!({"type":"object","properties":{"history_note":{"type":"string"},"answer":{"type":"string"}}});
        for late in [false,true] {
            let format=Some(OutputFormat::JsonSchema{name:"test".into(),schema:schema.clone(),strict:false});
            let mut text=Text::default();
            text.defer_answer(true);
            let answer=r#"{"history_note":"internal reference","answer":"Visible answer"}"#;
            let (head,tail)=answer.split_at(16);
            let mut out=text.record(trace(),&frame(1,head,"answer")).unwrap();
            if late {text.admit_output_format(format.clone(),true);}
            out+=&text.record(trace(),&frame(2,tail,"answer")).unwrap();
            out+=&text.flush();
            assert!(out.is_empty(),"{out}");
            text.set_output_format(format);
            out+=&text.finish(trace(),&[answer.into()],true);
            assert_eq!(out.matches("Visible answer").count(),1,"{out}");
            assert!(!out.contains("internal reference") && !out.contains("history_note"),"{out}");
        }
        let mut text=Text::default();
        text.defer_answer(true);
        text.admit_output_format(None,true);
        text.record(trace(),&frame(1,"Ordinary text","answer")).unwrap();
        assert!(text.flush().contains("Ordinary text"));
    }

    fn structured()->Text {
        let mut text=Text::default();
        text.set_schema(Some(json!({"properties":{
            "a":{"title":"First","type":"string"},
            "b":{"title":"Second","type":"string"}
        }})));text
    }
    #[test]
    fn structured_transcript_orders_and_streams_without_repeating_final() {
        let mut text=structured();
        text.record(trace(),&frame(1,r#"{"b":"ready","a":"par"#,"answer")).unwrap();
        let first=text.flush();
        assert!(first.contains("# First\npar"));
        assert!(!first.contains("Second"));
        text.record(trace(),&frame(2,r#"t"}"#,"answer")).unwrap();
        assert_eq!(text.flush(),"t\n\n# Second\nready\n");
        assert_eq!(text.finish(trace(),&[r#"{"b":"ready","a":"part"}"#.into()],true),"");
    }
    #[test]
    fn changed_product_after_gap_replaces_draft_and_keeps_commentary_live() {
        let mut text = structured();
        let prefix = frame(1, r#"{"a":"opening"#, "answer");
        text.record(trace(), &prefix).unwrap();
        assert!(text.flush().contains("opening"));
        // Frame 2 was lost. The first evidence of that can be a different channel.
        let mut commentary = frame(3, "Checking the result.", "answer");
        commentary["result"]["delta"]["phase"] = json!("commentary");
        let notice = text.record(trace(), &commentary).unwrap();
        assert!(!notice.contains("interrupted"));
        assert!(text.flush().contains("Checking the result."));
        for sequence in [2, 4, 6] {
            let suffix = frame(sequence, r#"b":"untrusted suffix"}"#, "answer");
            assert!(text.record(trace(), &suffix).unwrap().is_empty());
        }
        let final_answer = r#"{"a":"Complete recovered answer"}"#;
        let output = text.finish(trace(), &[final_answer.into()], true);
        assert_eq!(output.matches("Complete recovered answer").count(), 1);
        assert!(!output.contains("could not be parsed"));
        assert!(!output.contains("untrusted suffix"));
        assert!(text.stop().is_empty());
    }

    #[test]
    fn gap_at_each_boundary_recovers_the_same_structured_transcript() {
        let product = r#"{"b":"queued","a":"héllo \"Ash\" and **bold**"}"#;
        let mut baseline = structured();
        let expected = baseline.finish(trace(), &[product.into()], true);
        for (split, _) in product.char_indices().skip(1) {
            let mut text = structured();
            let mut output = text.record(trace(), &frame(1, &product[..split], "answer")).unwrap();
            output += &text.flush();
            output += &text.record(trace(), &frame(3, "untrusted", "answer")).unwrap();
            output += &text.flush();
            output += &text.finish(trace(), &[product.into()], true);
            assert_eq!(output, expected, "split at byte {split}");
        }
    }

    #[test]
    fn plain_gap_with_pending_prefix_prints_a_single_answer() {
        let mut text = Text::default();
        text.record(trace(), &frame(1, "ALPHA-", "answer")).unwrap();
        text.record(trace(), &frame(3, "CHARLIE", "answer")).unwrap();
        let output = text.finish(trace(), &["ALPHA-BRAVO-CHARLIE".into()], true);
        assert_eq!(output.trim(), "[assistant]\nALPHA-BRAVO-CHARLIE");
    }

    #[test]
    fn completed_turn_is_not_replayed_when_the_next_answer_loses_its_tail() {
        let mut text = Text::default();
        text.record(trace(), &frame(1, "First turn.", "answer")).unwrap();
        let mut second = frame(2, "Second", "answer");
        second["result"]["turn"] = json!(2);
        let mut output = text.record(trace(), &second).unwrap();
        output += &text.flush();
        output += &text.finish(trace(), &["First turn.".into(), "Second turn.".into()], true);
        assert_eq!(output.matches("First turn.").count(), 1);
        assert_eq!(output.matches("Second turn.").count(), 1);
    }

    #[test]
    fn commentary_between_gap_and_product_keeps_the_answer_parser() {
        let mut text = structured();
        text.record(trace(), &frame(1, r#"{"a":"opening"#, "answer")).unwrap();
        let mut output = text.flush();
        let mut commentary = frame(3, "Checking.", "answer");
        commentary["result"]["delta"]["phase"] = json!("commentary");
        output += &text.record(trace(), &commentary).unwrap();
        output += &text.flush();
        output += &text.finish(trace(), &[r#"{"a":"opening and closing"}"#.into()], true);
        for item in ["[assistant]", "# First", "opening", "Checking.", " and closing"] {
            assert_eq!(output.matches(item).count(), 1, "{output}");
        }
    }

    #[test]
    fn missing_first_frame_waits_quietly_and_resets_after_interruption() {
        let mut text = Text::default();
        for sequence in [3, 5] {
            assert!(text.record(trace(), &frame(sequence, "orphan suffix", "answer")).unwrap().is_empty());
        }
        assert!(text.flush().is_empty());
        assert!(text.stop().is_empty());
        text.record(trace(), &frame(1, "Next answer", "answer")).unwrap();
        text.record(trace(), &frame(1, "duplicate", "answer")).unwrap();
        assert_eq!(text.flush().trim(), "[assistant]\nNext answer");
        assert_eq!(text.finish(trace(), &["Next answer".into()], true).trim(), "");
    }

    #[test]
    fn missing_tail_continues_the_streamed_answer() {
        let mut text = structured();
        text.record(trace(), &frame(1, r#"{"a":"short"#, "answer")).unwrap();
        assert!(text.flush().contains("short"));
        let output = text.finish(trace(), &[r#"{"a":"short answer"}"#.into()], true);
        assert_eq!(output, " answer\n");
        assert!(!output.contains("could not be parsed"));
    }

    #[test]
    fn structured_missing_or_interrupted_fields_release_later_content() {
        let mut text=structured();
        text.record(trace(),&frame(1,r#"{"b":"partial"#,"answer")).unwrap();
        assert!(!text.flush().contains("partial"));
        let stopped=text.interrupted(trace());
        assert!(stopped.contains("# Second\npartial"));
        assert!(stopped.contains("partial / unconfirmed"));
        assert!(!stopped.contains("# First"));
        assert!(text.stop().is_empty());
    }
    #[test]
    fn structured_final_without_deltas_and_authoritative_reconciliation() {
        let mut text=structured();
        let output=text.finish(trace(),&[r#"{"b":"later","a":"first"}"#.into()],true);
        assert!(output.contains("# First\nfirst\n\n# Second\nlater"));
        let mut text=structured();
        text.record(trace(),&frame(1,r#"{"a":"draft"#,"answer")).unwrap();
        text.flush();
        let final_output=text.finish(trace(),&[r#"{"a":"authoritative"}"#.into()],true);
        assert!(final_output.contains("assistant"));
        assert!(final_output.contains("# First\nauthoritative"));
    }
    #[test]
    fn structured_reasoning_and_commentary_never_enter_json_decoder() {
        let mut text=structured();
        text.record(trace(),&frame(1,"thinking","reasoning_summary")).unwrap();
        assert!(text.flush().contains("thinking"));
        let mut commentary=frame(2,"tool commentary","answer");
        commentary["result"]["delta"]["phase"]=json!("commentary");
        text.record(trace(),&commentary).unwrap();
        assert!(text.flush().contains("tool commentary"));
        text.record(trace(),&frame(3,r#"{"a":"yes"}"#,"answer")).unwrap();
        let answer=text.flush();
        assert!(answer.contains("# First\nyes"));
        assert!(!answer.contains("could not be parsed"));
    }
    #[test]
    fn closing_prompt_for_a_command_does_not_finalize_json() {
        let mut text=structured();
        text.record(trace(),&frame(1,r#"{"a":"par"#,"answer")).unwrap();
        assert!(text.close().contains("# First\npar"));
        text.record(trace(),&frame(2,r#"t"}"#,"answer")).unwrap();
        let tail=text.flush();
        assert!(tail.contains("t\n"));
        assert!(!tail.contains("# First"));
        assert!(!tail.contains("could not be parsed"));
    }
    #[test]
    fn stop_releases_waiting_values_and_malformed_json_is_explicit() {
        let mut text=structured();
        text.record(trace(),&frame(1,r#"{"b":"received"#,"answer")).unwrap();
        text.flush();
        assert!(text.stop().contains("# Second\nreceived"));
        let mut text=structured();
        text.record(trace(),&frame(1,r#"{"b":"received",!"#,"answer")).unwrap();
        let output=text.flush();
        assert!(output.contains("# Second\nreceived"));
        assert!(output.contains("could not be parsed"));
    }

}

#[cfg(test)]
mod markdown_tests {
    use super::*;
    use presentation::style::Attribute;
    fn trace()->TraceId { "11111111-1111-4111-8111-111111111111".parse().unwrap() }
    fn frame(sequence:u64, text:&str)->serde_json::Value { serde_json::json!({
        "protocol":"mrc-component","version":1,"trace_id":trace(),
        "result":{"type":"text_delta","run_id":"11111111111111111111111111111111","turn":1,"sequence":sequence,"timestamp_ms":0,
        "delta":{"channel":"answer","output_index":0,"part_index":0,"text":text}}
    }) }
    #[test]
    fn code_fence_survives_a_visible_interruption() {
        let mut text = Text::default();
        text.record_styled(trace(),&frame(1,"```\nfirst\n")).unwrap();
        let first = text.close_styled(); assert!(first.plain().contains("first"));
        text.record_styled(trace(),&frame(2,"**literal**\n```\n**bold**\n")).unwrap();
        let second = text.flush_styled();
        assert!(second.plain().contains("**literal**"));
        let spans = second.lines.iter().flatten().collect::<Vec<_>>();
        assert!(spans.iter().any(|s|s.text.contains("literal") && !s.style.attributes.has(Attribute::Bold)));
        assert!(spans.iter().any(|s|s.text=="bold" && s.style.attributes.has(Attribute::Bold)));
        text.finish_styled(trace(), &["```\nfirst\n**literal**\n```\n**bold**\n".into()], true);
        assert!(text.entries.is_empty());
        assert!(text.stop_styled().is_empty());
    }
    #[test]
    fn an_authoritative_replacement_gets_a_fresh_markdown_parser() {
        let mut text = Text::default();
        text.record_styled(trace(),&frame(1,"```\ndraft\n")).unwrap(); text.flush_styled();
        let final_text = text.finish_styled(trace(), &["**Final**".into()], true);
        assert!(final_text.lines.iter().flatten().any(|s|s.text=="Final" && s.style.attributes.has(Attribute::Bold)));
        assert!(!final_text.plain().contains("**Final**"));
    }
    #[test]
    fn buffered_json_key_is_drained_before_other_channels() {
        let mut text = Text::default();
        let answer = r#"{"actions_taken":["Done"],"summary":"Ready"}"#;
        // These are protocol input bytes, not printed transcript strings.
        let mut output = text.record_styled(trace(), &frame(1, answer)).unwrap().plain();
        output.push_str(&text.flush_styled().plain());
        let mut reasoning = frame(2, "Separate reasoning.");
        reasoning["result"]["delta"]["channel"] = serde_json::json!("reasoning_summary");
        output.push_str(&text.record_styled(trace(), &reasoning).unwrap().plain());
        output.push_str(&text.flush_styled().plain());
        output.push_str(&text.finish_styled(trace(), &[answer.into()], true).plain());
        assert!(output.contains(answer), "{output}");
        assert!(output.find(answer).unwrap() < output.find("Separate reasoning.").unwrap(), "{output}");
        assert_eq!(output.matches(answer).count(), 1, "{output}");
    }

    #[test]
    fn json_order_is_preserved_at_every_chunk_boundary_and_native_output() {
        let answer = r#"{"actions_taken":["Done"],"summary":"Ready"}"#;
        for split in 0..=answer.len() {
            let mut text = Text::default();
            let mut output = String::new();
            for (index, chunk) in [ &answer[..split], &answer[split..] ].iter().enumerate() {
                if chunk.is_empty() { continue; }
                output.push_str(&text.record_styled(trace(), &frame(index as u64 + 1, chunk)).unwrap().plain());
                output.push_str(&text.flush_styled().plain());
            }
            // The same close path is used before command/status output.
            output.push_str(&text.close_styled().plain());
            output.push_str("Native notice.\n");
            output.push_str(&text.finish_styled(trace(), &[answer.into()], true).plain());
            assert!(output.contains(answer), "split {split}: {output}");
            assert!(output.find(answer).unwrap() < output.find("Native notice.").unwrap());
            assert_eq!(output.matches(answer).count(), 1);
        }
    }

}
