//! Presentation of engine-owned execution facts. No timing guesses or history counting.
mod fields;
mod input;
mod sizes;
mod settlement;
mod tools;
mod shell_output;
pub use fields::Fields;
pub(crate) use input::run_body;
pub use settlement::settlement;
pub use sizes::{SectionSize, Sizes};

use mrc_wire_session::run;
use mrc_wire_provider::turn;
use protocol::output::{Kind, Record};

/// Display the actual emitter, not the subject of the event. Only the standard
/// component prefix is omitted; no inferred component names or aliases.
pub fn component_label(component: &str) -> String {
    format!("[{}]", component.strip_prefix("mrc-").unwrap_or(component))
}

/// Label numbering uses the explicitly supplied model-invocation identity, not an event count.
pub fn diagnostic_component(record: &Record) -> String {
    let Some(value) = record.values.get("") else { return record.component.clone(); };
    let number = match (record.component.as_str(), record.surface.as_str()) {
        ("mrc-run", "run.stats") => value["turn"].as_u64(),
        ("mrc-run", "run.control.applied") => value["invocation"].as_u64(),
        ("mrc-run", "progress") => value["event_data"]["turn"].as_u64(),
        ("mrc-turn", "provider.dispatch") => value["invocation"].as_u64(),
        _ => None,
    };
    match number.filter(|n| *n > 0) {
        Some(number) => format!("{} {number}", record.component),
        None => record.component.clone(),
    }
}

/// Concise socket-error hint, not a trace/evidence dump. Detailed records stay
/// with their owner; uncertainty is kept even when the human message is long.
pub fn problem(value: &serde_json::Value) -> Fields {
    let message = value["message"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| value["code"].as_str())
        .unwrap_or("Component reported a problem");
    let compact = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut hint: String = compact.chars().take(240).collect();
    if compact.chars().count() > 240 {
        hint.push('…');
    }
    let mut fields = Fields::from(hint);
    // Generic report messages must not hide the producer's specific error code.
    // Do not infer a provider diagnosis from a higher-level failure code.
    if let Some(code) = value["code"].as_str().filter(|code| !code.is_empty()) {
        if code != message {
            let code: String = code.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(256).collect();
            fields = fields.separator(" · ").value(code);
        }
    }
    if value["effects_uncertain"] == true || value["settlement"] == "uncertain" {
        fields = fields.separator(" · ").description("effects uncertain");
    }
    if let Some(id) = value["report_id"].as_str().filter(|id| protocol::report::uuid(id).is_ok()) {
        fields = fields.separator(" · ").description("report ").value(id);
    }
    fields
}

#[derive(Default)]
pub struct Progress {
    shell_output: shell_output::View,
    started: bool,
    prompt_shown: bool,
    // Run-scoped observations, reset with the existing Progress lifecycle.
    tool_catalog: Option<(u64, Option<u64>)>,
    usage_requests: std::collections::HashSet<String>,
}
#[derive(Debug, PartialEq)]
pub enum Entry {
    ProviderWait(String),
    Status(Fields),
    Confirmation(Fields),
    Problem(Fields),
    /// A settled nonzero command exit, not a tool rejection or runtime failure.
    CommandResult(Fields),
    Sizes(Sizes),
    Turn(Option<u64>),
    User(String),
    Steering(String),
}

impl Progress {
    pub fn attached(&mut self, prompt_shown: bool) {
        self.started = true;
        self.prompt_shown = prompt_shown;
    }
    pub fn diagnostic_component(&mut self, record: &Record) -> String {
        self.shell_output.component(record)
    }
    pub fn record(&mut self, record: &Record) -> Vec<Entry> {
        let Some(value) = record.values.get("") else {
            return vec![];
        };
        let status = match (
            record.component.as_str(),
            record.kind,
            record.surface.as_str(),
        ) {
            ("mrc-submit", Kind::Data, "selection.resolved") => {
                let Ok(selection) = serde_json::from_value::<
                    mrc_wire_session::submit::ResolvedSelection,
                >(value.clone()) else {
                    return vec![];
                };
                let mut line = Fields::from("Runtime ");
                line = match selection.runtime {
                    mrc_wire_session::submit::ResolvedRuntime::Profile { name, .. } => {
                        line.value(name)
                    }
                    mrc_wire_session::submit::ResolvedRuntime::Snapshot {} => {
                        line.description("supplied snapshot")
                    }
                };
                if let Some(path) = selection.workdir {
                    line = line
                        .separator(" · ")
                        .description("tool workdir ")
                        .path(&path);
                }
                if let Some(limit) = selection.max_model_invocations.filter(|limit| *limit > 0) {
                    line = line
                        .separator(" · ")
                        .description("model-invocation limit ")
                        .value(limit);
                }
                line
            }
            ("mrc-context", Kind::Data, "context.prepared") => return input::context(value),
            ("mrc-run", Kind::Lifecycle, "interaction.admitted") => {
                let Ok(admitted) =
                    serde_json::from_value::<run::InteractionAdmitted>(value.clone())
                else {
                    return vec![];
                };
                if self.started {
                    return vec![];
                }
                self.started = true;
                return vec![Entry::Turn(admitted.turn_number.filter(|n| *n > 0))];
            }
            ("mrc-run", Kind::Data, "progress") => {
                let event = &value["event_data"];
                if event["event"]=="paused" || event["event"]=="resumed" {
                    let Some(turn)=event["turn"].as_u64() else{return vec![];};
                    let body=if event["event"]=="resumed"{format!("Run resumed at turn {turn}")}
                        else if let Some(number)=event["next_tool"].as_u64(){format!("Run paused before tool {number}. Use /resume to continue.")}
                        else{format!("Run paused before model turn {turn}. Use /resume to continue.")};
                    Fields::from(body)
                } else {
                if event["event"] != "tool_batch" {
                    return vec![];
                }
                let (Some(invocation), Some(count)) =
                    (event["turn"].as_u64(), event["tool_calls"].as_u64())
                else {
                    return vec![];
                };
                if invocation == 0 || count <= 1 {
                    return vec![];
                }
                Fields::from("Invocation ")
                    .value(invocation)
                    .description(" returned ")
                    .value(count)
                    .description(" tool calls")
                    .separator(" · ")
                    .description("executing sequentially")
                }
            }
            ("mrc-run", Kind::Data, "run.stats") => {
                return input::run(value, &mut self.tool_catalog);
            }
            ("mrc-execute", Kind::Data, "tool.call") => return tools::call(value),
            ("mrc-tool-tmux", Kind::Data, "terminal.opened") => {
                let Some(command)=value["attach"].as_str() else { return vec![]; };
                Fields::from("Observe on executor · ").value(command)
            }
            ("mrc-tool-exec", Kind::Data, "shell.execution") => return tools::shell(value),
            ("mrc-tool-exec", Kind::Data, "shell.output") => return self.shell_output.record(record, value),
            ("mrc-run", Kind::Data, "run.control.applied") => {
                let Ok(applied) = serde_json::from_value::<run::ControlApplied>(value.clone())
                else {
                    return vec![];
                };
                if applied.invocation == 0 {
                    return vec![];
                }
                // Only Turn's outgoing request establishes observed request settings.
                // A Run confirmation must not suppress the next Turn's changed settings.
                let fields = match applied.change {
                    run::RuntimeChange::ReasoningEffort { previous, effort } => {
                        Fields::from("Reasoning effort changed: ")
                            .value(crate::reasoning::name(&previous))
                            .separator(" → ")
                            .value(crate::reasoning::name(&effort))
                            .separator(" · ")
                            .description("model invocation ")
                            .value(applied.invocation)
                    }
                };
                return vec![Entry::Confirmation(fields)];
            }
            ("mrc-run", Kind::Data, "conversation.steering") => {
                let Ok(input) = serde_json::from_value::<run::ConversationInput>(value.clone())
                else {
                    return vec![];
                };
                return input
                    .messages
                    .into_iter()
                    .filter(|m| matches!(m.role, turn::Role::User) && !m.content.is_empty())
                    .map(|m| Entry::Steering(m.content))
                    .collect();
            }
            ("mrc-run", Kind::Data, "conversation.input") => {
                let Ok(input) = serde_json::from_value::<run::ConversationInput>(value.clone())
                else {
                    return vec![];
                };
                if self.prompt_shown {
                    return vec![];
                }
                let messages: Vec<_> = input
                    .messages
                    .into_iter()
                    .filter(|m| matches!(m.role, turn::Role::User) && !m.content.is_empty())
                    .map(|m| Entry::User(m.content))
                    .collect();
                if !messages.is_empty() {
                    self.prompt_shown = true;
                }
                return messages;
            }
            ("mrc-turn", Kind::Data, "provider.dispatch") => {
                let Ok(dispatch) = serde_json::from_value::<turn::Dispatch>(value.clone()) else {
                    return vec![];
                };
                let mut sizes = if let Some(turn::RequestBodyParts::Fields { fields, object_syntax_bytes }) = &dispatch.body_parts {
                    // Preserve Turn's field measurements. Group only for display and
                    // include future settings without maintaining an option list.
                    if fields.values().try_fold(*object_syntax_bytes, |n, v| n.checked_add(*v))
                        != Some(dispatch.request_bytes) { return vec![]; }
                    let mut remaining = dispatch.request_bytes;
                    let mut rows = Vec::new();
                    for (key, label) in [("instructions", "request.instructions"),
                                         ("input", "request.input"), ("tools", "request.tools")] {
                        if let Some(&n) = fields.get(key) {
                            rows.push((label, n as i128));
                            remaining -= n;
                        }
                    }
                    rows.push(("Request settings and framing", remaining as i128));
                    Sizes::breakdown("Request body", dispatch.request_bytes as u64, rows)
                } else if let Some(turn::RequestBodyParts::Legacy{initial_bytes,run_bytes,settings_framing_bytes,..}) = &dispatch.body_parts {
                    if initial_bytes.checked_add(*run_bytes)
                        .and_then(|n| n.checked_add(*settings_framing_bytes)) != Some(dispatch.request_bytes) {
                        return vec![];
                    }
                    let mut rows = vec![("Initial",*initial_bytes as i128),
                        ("Run",*run_bytes as i128)];
                    rows.push(("Settings/framing",*settings_framing_bytes as i128));
                    Sizes::breakdown("Request body",dispatch.request_bytes as u64,rows)
                } else {
                    let mut sizes = Sizes::breakdown("Request body",dispatch.request_bytes as u64,
                        vec![("Unattributed",dispatch.request_bytes as i128)]);
                    sizes.stat("+ Breakdown",Fields::default().metadata("unavailable"));
                    sizes
                };
                sizes.stat("Format", Fields::default().value(dispatch.output_format.as_deref().unwrap_or("provider default")));
                if dispatch.attempt > 1 {
                    sizes.stat("+ Retry attempt",Fields::default().value(dispatch.attempt));
                }
                sizes.footer(Fields::default().value(dispatch.model).separator(" · ")
                    .description("reasoning ").value(dispatch.reasoning_effort.as_deref().unwrap_or("provider default")));
                return vec![Entry::Sizes(sizes)];
            }
            ("mrc-turn", Kind::Data, "provider.http") => {
                let Some(status) = value["status"].as_u64() else {
                    return vec![];
                };
                if (200..300).contains(&status) {
                    return vec![];
                } else {
                    Fields::from("Provider returned HTTP ").value(status)
                }
            }
            ("mrc-turn", Kind::Data, "provider.retry") => {
                let (Some(attempt), Some(delay)) = (
                    value["attempt"].as_u64(),
                    value["delay_seconds"].as_u64(),
                ) else {
                    return vec![];
                };
                if attempt == 0 { return vec![]; }
                let mut marker = format!("<provider retry: waiting {} · attempt {attempt}",
                    settlement::duration(delay));
                if let Some(reason) = value["reason"].as_str() {
                    let reason: String = reason.split_whitespace().collect::<Vec<_>>()
                        .join(" ").chars().take(160).collect();
                    if !reason.is_empty() { marker.push_str(&format!(" · {reason}")); }
                }
                marker.push('>');
                return vec![Entry::ProviderWait(marker)];
            }
            ("mrc-turn", Kind::Data, "turn.stats") => {
                let Some(report) = response_stats(value) else { return vec![]; };
                if let Some(request) = value["request_id"].as_str()
                    && !self.usage_requests.insert(request.to_owned())
                {
                    return vec![];
                }
                report
            }
            _ => return vec![],
        };
        vec![Entry::Status(status)]
    }
}

// A response can contain compaction evidence even if it omits token usage.
fn response_stats(value: &serde_json::Value) -> Option<Fields> {
    let mut lines = Vec::new();
    let usage = &value["usage"];
    if let (Some(input), Some(output)) = (
        usage["input_tokens"].as_u64(),
        usage["output_tokens"].as_u64(),
    ) {
        lines.push(Fields::from("tokens: ")
            .value(token_count(input)).description(" input")
            .separator(" · ")
            .value(token_count(output)).description(" output"));
        let mut details = Fields::from("included: ");
        let cached = usage["input_tokens_details"]["cached_tokens"].as_u64();
        let reasoning = usage["output_tokens_details"]["reasoning_tokens"].as_u64();
        if let Some(n) = cached {
            details = details.value(token_count(n)).description(" cached input");
        }
        if let Some(n) = reasoning {
            if cached.is_some() { details = details.separator(" · "); }
            details = details.value(token_count(n)).description(" reasoning output");
        }
        if cached.is_some() || reasoning.is_some() { lines.push(details); }
    }

    for (label, detail) in provider_updates(value) {
        lines.push(Fields::from(label).separator(" · ").append(detail));
    }
    (!lines.is_empty()).then(|| Fields::joined(&lines))
}

pub(crate) fn provider_updates(value: &serde_json::Value) -> Vec<(&'static str, Fields)> {
    let mut updates = Vec::new();
    let compaction = &value["compaction"];
    if let (Some(count), Some(bytes)) = (
        compaction["items"].as_u64().filter(|n| *n > 0),
        compaction["bytes"].as_u64(),
    ) {
        let detail = Fields::default().value(count)
            .description(if count == 1 { " item" } else { " items" })
            .separator(" · ").bytes(bytes);
        updates.push(("Compaction returned", detail));
    }
    let removed = &value["reasoning_removed"];
    let mut detail = Fields::default();
    for (key, label) in [
        ("prefix_mismatch", "prefix mismatch"),
        ("turn_boundary", "Turn boundary"),
        ("end_user_mismatch", "end user mismatch"),
        ("model_mismatch", "model mismatch"),
        ("organization_mismatch", "organization mismatch"),
        ("other", "other"),
    ] {
        if let Some(n) = removed[key].as_u64().filter(|n| *n > 0) {
            if !detail.0.is_empty() { detail = detail.separator(" · "); }
            detail = detail.description(label).separator(" ").value(n);
        }
    }
    if !detail.0.is_empty() {
        updates.push(("Reasoning items removed", detail));
    }
    updates
}

/// Exact provider counts, grouped for readability without rounding or unit conversion.
fn token_count(value: u64) -> String {
    let digits = value.to_string();
    let mut result = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 { result.push(','); }
        result.push(digit);
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn problem_renders_real_projection_without_exposing_archive_facts() {
        use protocol::report::{Disposition, Level};
        use protocol::message::{ErrorOutcome, Settlement};
        let context = mrc_reporting::Reporter::with_writer("mrc-auth", "test", std::io::sink())
            .context(None, Some("request".into()), None);
        let cause = context.header(Level::Error, Disposition::Observation, "auth_native_failure",
            "Token request timed out", serde_json::json!({"native":"synthetic-secret"}).as_object().unwrap().clone()).unwrap();
        let mut report = context.header(Level::Error, Disposition::Terminal, "auth_failed",
            "Authentication could not complete: token request timed out", Default::default()).unwrap();
        report.outcome = Some(ErrorOutcome::Failed);
        report.settlement = Some(Settlement::Uncertain);
        report.causes = Some(vec![cause.report_id]);
        let hint = super::problem(&mrc_reporting::projection(&report)).plain();
        assert!(hint.contains("token request timed out"));
        assert!(hint.contains("auth_failed"));
        assert!(hint.contains(&report.report_id));
        assert!(hint.contains("effects uncertain"));
        assert!(!hint.contains("synthetic-secret"));
        let projected = mrc_reporting::projection(&report);
        assert!(projected.get("facts").is_none());
        assert!(projected.get("causes").is_none());
        report.settlement = None;
        assert!(!super::problem(&mrc_reporting::projection(&report)).plain().contains("effects uncertain"));
        assert!(!super::problem(&serde_json::json!({"report_id":"not-an-id\nprivate", "message":"Failed"})).plain().contains("private"));
    }
    #[test]
    fn problem_preserves_code_without_inventing_a_provider_diagnosis() {
        let hint = super::problem(&serde_json::json!({
            "message":"The requested operation did not complete",
            "code":"provider_stream_error", "effects_uncertain":true
        })).plain();
        assert!(hint.contains("provider_stream_error"));
        assert!(hint.contains("effects uncertain"));
        assert!(!hint.contains("overloaded"));
        let fallback = super::problem(&serde_json::json!({"code":"provider_failed"})).plain();
        assert_eq!(fallback.matches("provider_failed").count(), 1);
    }
    #[test]
    fn native_turn_groups_only_settings_and_outer_syntax_on_every_dispatch() {
        let mut p = Progress::default();
        let mut value = json!({
            "invocation":5,"attempt":1,"model":"fixture","output_format":"json_schema",
            "reasoning_effort":"low","request_bytes":700,
            "body_parts":{"fields":{
                "input":240,"tools":200,"instructions":100,"model":9,"text":40,
                "include":10,"stream":4,"store":5,"parallel_tool_calls":4,
                "reasoning":20,"future_option":8
            },"object_syntax_bytes":60}
        });
        let dispatch = |v:&Value| record("mrc-turn", Kind::Data, "provider.dispatch", v.clone());
        for _ in 0..2 {
            let [Entry::Sizes(sizes)] = &p.record(&dispatch(&value))[..] else { panic!("dispatch") };
            assert_eq!(sizes.lines(), [
                "Request body 700 B", "request.instructions 100 B", "request.input 240 B",
                "request.tools 200 B", "Request settings and framing 160 B",
                "Format json_schema", "fixture · reasoning low",
            ]);
        }
        value["body_parts"]["fields"].as_object_mut().unwrap().remove("tools");
        value["request_bytes"] = json!(500);
        value["attempt"] = json!(2);
        let [Entry::Sizes(sizes)] = &p.record(&dispatch(&value))[..] else { panic!("retry") };
        let text = sizes.fields().plain();
        assert!(!text.contains("request.tools"));
        assert!(text.contains("Request settings and framing 160 B\nFormat json_schema\n+ Retry attempt 2"));
        value["request_bytes"] = json!(499);
        assert!(p.record(&dispatch(&value)).is_empty());
    }
    #[test]
    fn final_request_accounting_and_labels_use_explicit_invocation() {
        let r = record("mrc-turn", Kind::Data, "provider.dispatch", json!({
            "invocation":44,"attempt":1,"model":"fixture","request_bytes":1536,
            "body_parts":{"initial_bytes":1024,"run_bytes":400,"settings_framing_bytes":112}
        }));
        assert_eq!(component_label(&diagnostic_component(&r)), "[turn 44]");
        let [Entry::Sizes(sizes)] = &Progress::default().record(&r)[..] else { panic!("sizes"); };
        let text = sizes.fields().plain();
        assert!(text.contains("Request body 1.5 KiB"));
        assert!(text.contains("Initial 1.0 KiB\nRun 0.4 KiB"));
        assert!(text.contains("Settings/framing 0.1 KiB"));
        assert!(!text.contains("Measured request body"));
        let r = record("mrc-run", Kind::Data, "run.stats", json!({"turn":44}));
        assert_eq!(component_label(&diagnostic_component(&r)), "[run 44]");
        let r = record("mrc-run", Kind::Data, "run.stats", json!({}));
        assert_eq!(component_label(&diagnostic_component(&r)), "[run]");
    }
    #[test]
    fn tool_batches_show_authoritative_count_only_for_multiple_calls() {
        let mut p = Progress::default();
        for (invocation, count, shown) in
            [(8, 4, true), (8, 1, false), (8, 0, false), (0, 4, false)]
        {
            let entries = p.record(&record(
                "mrc-run",
                Kind::Data,
                "progress",
                json!({"event_data":{"event":"tool_batch","turn":invocation,"tool_calls":count}}),
            ));
            if shown {
                let [Entry::Status(fields)] = &entries[..] else {
                    panic!("batch status")
                };
                assert_eq!(
                    fields.plain(),
                    "Invocation 8 returned 4 tool calls · executing sequentially"
                );
            } else {
                assert!(entries.is_empty());
            }
        }
    }

    #[test]
    fn routine_stages_and_dependency_products_are_quiet() {
        let mut p = Progress::default();
        for (component, kind, surface, value) in [
            (
                "mrc-submit",
                Kind::Lifecycle,
                "preparation.started",
                json!({}),
            ),
            (
                "mrc-submit",
                Kind::Lifecycle,
                "preparation.completed",
                json!({}),
            ),
            ("mrc-context", Kind::Lifecycle, "context.started", json!({})),
            (
                "mrc-run",
                Kind::Data,
                "progress",
                json!({"event_data":{"event":"tool_started","turn":1,"tool_index":1}}),
            ),
            (
                "mrc-run",
                Kind::Lifecycle,
                "model.preparing",
                json!({"invocation":1}),
            ),
            (
                "mrc-turn",
                Kind::Data,
                "provider.http",
                json!({"status":200}),
            ),
        ] {
            assert!(
                p.record(&record(component, kind, surface, value))
                    .is_empty()
            );
        }
        for component in [
            "mrc-goal",
            "mrc-setup",
            "mrc-policy",
            "mrc-state",
            "mrc-artifact",
            "mrc-auth",
            "mrc-queue",
            "mrc-runtime-gate",
        ] {
            assert!(
                p.record(&record(component, Kind::Result, "result", json!({})))
                    .is_empty()
            );
        }
    }
    #[test]
    fn context_does_not_present_model_or_reasoning_settings() {
        let r = record("mrc-context", Kind::Data, "context.prepared",
            json!({"unit":"serialized_utf8_bytes","prompt":{"bytes":80,"items":1},
                "model":"context-model-must-not-appear","reasoning_effort":"xhigh"}));
        let entries = Progress::default().record(&r);
        assert!(!entries.is_empty());
        for entry in entries {
            let text = match entry {
                Entry::Sizes(sizes) => sizes.fields().plain(),
                Entry::Status(fields) => fields.plain(),
                _ => panic!("context composition"),
            };
            assert!(!text.contains("context-model"));
            assert!(!text.contains("reasoning"));
            assert!(!text.contains("xhigh"));
        }
    }
    #[test]
    fn model_and_reasoning_are_shown_on_every_dispatch() {
        let r = record(
            "mrc-turn",
            Kind::Data,
            "provider.dispatch",
            json!({"attempt":1,"model":"model-a","reasoning_effort":"medium","output_format":"json_schema","request_bytes":1024}),
        );
        let mut p = Progress::default();
        let [Entry::Sizes(first)] = &p.record(&r)[..] else {
            panic!("first request")
        };
        assert!(first.fields().plain().contains("model-a"));
        assert!(!first.fields().plain().contains("attempt 1"));
        let mut repeated = r.clone();
        repeated.values.get_mut("").unwrap()["invocation"] = json!(2);
        let [Entry::Sizes(next)] = &p.record(&repeated)[..] else {
            panic!("next request")
        };
        assert_eq!(next.fields().plain(), "Request body 1.0 KiB\nUnattributed 1.0 KiB\n+ Breakdown unavailable\nFormat json_schema\nmodel-a · reasoning medium");
        p.record(&record("mrc-run",Kind::Data,"run.control.applied",json!({"submission_id":"00000000-0000-4000-8000-000000000001","invocation":2,"change":{"type":"reasoning_effort","previous":"medium","effort":"high"}})));
        let mut changed = r.clone();
        changed.values.get_mut("").unwrap()["reasoning_effort"] = json!("high");
        let [Entry::Sizes(next)] = &p.record(&changed)[..] else {
            panic!("applied setting")
        };
        assert!(next.fields().plain().contains("model-a · reasoning high"));
        changed.values.get_mut("").unwrap()["model"] = json!("model-b");
        let [Entry::Sizes(next)] = &p.record(&changed)[..] else {
            panic!("changed model")
        };
        assert!(next.fields().plain().contains("model-b"));
        let mut attached = Progress::default();
        attached.attached(true);
        let [Entry::Sizes(next)] = &attached.record(&changed)[..] else {
            panic!("first observed settings")
        };
        assert!(next.fields().plain().contains("model-b"));
    }
    #[test]
    fn usage_subsets_and_short_problem_hints_do_not_invent_totals() {
        let r = record(
            "mrc-turn",
            Kind::Data,
            "turn.stats",
            json!({"usage":{"input_tokens":1000,"output_tokens":100,"input_tokens_details":{"cached_tokens":900},"output_tokens_details":{"reasoning_tokens":50}}}),
        );
        let [Entry::Status(line)] = &Progress::default().record(&r)[..] else {
            panic!("usage")
        };
        assert_eq!(
            line.plain(),
            "tokens: 1,000 input · 100 output\nincluded: 900 cached input · 50 reasoning output"
        );
        let hint = problem(&json!({"message":"x".repeat(300),"effects_uncertain":true})).plain();
        assert!(hint.contains("… · effects uncertain"));
        assert!(!hint.contains(&"x".repeat(241)));
    }
    #[test]
    fn submit_selection_uses_owner_provenance_without_model_duplication() {
        let r = record(
            "mrc-submit",
            Kind::Data,
            "selection.resolved",
            json!({"runtime":{"source":"profile","name":"custom","revision":"abc"},"workdir":"/work","max_model_invocations":64}),
        );
        let [Entry::Status(line)] = &Progress::default().record(&r)[..] else {
            panic!("selection")
        };
        assert_eq!(
            line.plain(),
            "Runtime custom · tool workdir /work · model-invocation limit 64"
        );
        assert!(
            line.0
                .iter()
                .any(|(role, text)| *role == presentation::model::Role::Path && text == "/work")
        );
        let r = record(
            "mrc-submit",
            Kind::Data,
            "selection.resolved",
            json!({"runtime":{"source":"snapshot"},"workdir":null,"max_model_invocations":0}),
        );
        let [Entry::Status(line)] = &Progress::default().record(&r)[..] else {
            panic!("snapshot")
        };
        assert_eq!(line.plain(), "Runtime supplied snapshot");
    }
    #[test]
    fn component_labels_only_strip_the_standard_prefix() {
        for (component, label) in [
            ("mrc-submit", "[submit]"),
            ("mrc-context", "[context]"),
            ("mrc-run", "[run]"),
            ("mrc-turn", "[turn]"),
            ("mrc-execute", "[execute]"),
            ("mrc-cli", "[cli]"),
            ("custom-component", "[custom-component]"),
        ] {
            assert_eq!(super::component_label(component), label);
        }
    }

    use super::*;
    use serde_json::{Value, json};
    fn record(component: &str, kind: Kind, surface: &str, value: Value) -> Record {
        serde_json::from_value(json!({"protocol":"mrc-output","version":2,"trace_id":"12345678-1234-4234-8234-123456789abc","timestamp_ms":1,"target_id":"test","component":component,"instance_id":"test","kind":kind,"surface":surface,"values":{"":value}})).unwrap()
    }
    #[test]
    fn applied_control_is_a_typed_engine_fact_with_semantic_values() {
        let value = json!({"submission_id":"00000000-0000-4000-8000-000000000001","invocation":8,"change":{"type":"reasoning_effort","previous":"medium","effort":"high"}});
        let mut progress = Progress::default();
        let entries = progress.record(&record(
            "mrc-run",
            Kind::Data,
            "run.control.applied",
            value.clone(),
        ));
        let [Entry::Confirmation(fields)] = &entries[..] else {
            panic!("applied control")
        };
        assert_eq!(
            fields.plain(),
            "Reasoning effort changed: medium → high · model invocation 8"
        );
        assert!(
            fields
                .0
                .contains(&(presentation::model::Role::Value, "high".into()))
        );
        assert!(
            progress
                .record(&record(
                    "mrc-turn",
                    Kind::Data,
                    "run.control.applied",
                    value
                ))
                .is_empty()
        );
        assert!(
            progress
                .record(&record(
                    "mrc-run",
                    Kind::Data,
                    "run.control.applied",
                    json!({"effort":"high"})
                ))
                .is_empty()
        );
    }
    #[test]
    fn usage_updates_are_once_per_request_and_missing_usage_is_not_zero() {
        let mut progress = Progress::default();
        let event = |value| record("mrc-turn", Kind::Data, "turn.stats", value);
        assert!(progress.record(&event(json!({"request_id":"a"}))).is_empty());
        let usage = json!({"request_id":"a","usage":{"input_tokens":36458,"output_tokens":749,
            "input_tokens_details":{"cached_tokens":28000},"output_tokens_details":{"reasoning_tokens":512}}});
        let entries = progress.record(&event(usage.clone()));
        let [Entry::Status(fields)] = &entries[..] else { panic!("usage"); };
        assert_eq!(fields.plain(), "tokens: 36,458 input · 749 output\nincluded: 28,000 cached input · 512 reasoning output");
        assert!(progress.record(&event(usage)).is_empty());
        let entries = progress.record(&event(json!({"request_id":"b","usage":{"input_tokens":0,"output_tokens":0,
            "input_tokens_details":{"cached_tokens":0}}})));
        let [Entry::Status(fields)] = &entries[..] else { panic!("usage"); };
        assert_eq!(fields.plain(), "tokens: 0 input · 0 output\nincluded: 0 cached input");
    }
    #[test]
    fn response_stats_show_provider_compaction_and_removals_once_without_opaque_data() {
        let mut progress = Progress::default();
        let r = record("mrc-turn", Kind::Data, "turn.stats", json!({
            "request_id":"r1", "usage":{"input_tokens":12345,"output_tokens":5},
            "compaction":{"items":1,"bytes":4096,"encrypted_content":"opaque"},
            "reasoning_removed":{"prefix_mismatch":2,"turn_boundary":1,"other":0}
        }));
        let [Entry::Status(report)] = &progress.record(&r)[..] else { panic!("response stats") };
        assert_eq!(report.plain(),
            "tokens: 12,345 input · 5 output\nCompaction returned · 1 item · 4.0 KiB\nReasoning items removed · prefix mismatch 2 · Turn boundary 1");
        assert!(progress.record(&r).is_empty());

        let r = record("mrc-turn", Kind::Data, "turn.stats", json!({
            "request_id":"r2", "compaction":{"items":2,"bytes":541}
        }));
        let [Entry::Status(report)] = &progress.record(&r)[..] else { panic!("compaction") };
        assert_eq!(report.plain(), "Compaction returned · 2 items · 541 B");
    }
    #[test]
    fn usage_counts_are_exact_and_keep_value_roles() {
        let entries = Progress::default().record(&record(
            "mrc-turn",
            Kind::Data,
            "turn.stats",
            json!({"usage":{"input_tokens":144716,"output_tokens":749}}),
        ));
        let [Entry::Status(fields)] = &entries[..] else {
            panic!("usage")
        };
        assert_eq!(
            fields.plain(),
            "tokens: 144,716 input · 749 output"
        );
        assert!(
            fields
                .0
                .contains(&(presentation::model::Role::Value, "144,716".into()))
        );
        assert!(!fields.0.iter().any(|(role, _)| *role == presentation::model::Role::Unit));
    }
    #[test]
    fn steering_is_independent_of_prompt_dedup_and_preserves_messages() {
        let mut p = Progress::default();
        p.attached(true);
        let r = record(
            "mrc-run",
            Kind::Data,
            "conversation.steering",
            json!({"messages":[
                {"role":"user","content":"first\nsecond line"},
                {"role":"assistant","content":"not steering"},
                {"role":"user","content":""},
                {"role":"user","content":"again"}
            ]}),
        );
        let expected = vec![
            Entry::Steering("first\nsecond line".into()),
            Entry::Steering("again".into()),
        ];
        assert_eq!(p.record(&r), expected);
        // Separate incorporations may contain identical text; no content deduplication.
        assert_eq!(p.record(&r), expected);
        assert!(p.record(&input()).is_empty());
    }
    fn admission() -> Record {
        record(
            "mrc-run",
            Kind::Lifecycle,
            "interaction.admitted",
            json!({"turn_number":89}),
        )
    }
    fn input() -> Record {
        record(
            "mrc-run",
            Kind::Data,
            "conversation.input",
            json!({"messages":[{"role":"user","content":"engine prompt"},{"role":"assistant","content":"not user input"}]}),
        )
    }
    #[test]
    fn preparation_is_not_admission_and_never_echoes_input() {
        let mut p = Progress::default();
        let r = record(
            "mrc-submit",
            Kind::Lifecycle,
            "preparation.completed",
            json!({"operation":"run","turn_number":89}),
        );
        assert!(p.record(&r).is_empty());
        assert_eq!(p.record(&admission()), vec![Entry::Turn(Some(89))]);
        assert!(p.record(&admission()).is_empty());
        assert_eq!(
            p.record(&input()),
            vec![Entry::User("engine prompt".into())]
        );
        assert!(p.record(&input()).is_empty());
    }
    #[test]
    fn reattachment_recovery_deduplicates_only_recovered_input() {
        let mut p = Progress::default();
        p.attached(true);
        assert!(p.record(&admission()).is_empty());
        assert!(p.record(&input()).is_empty());
        let mut p = Progress::default();
        p.attached(false);
        assert!(p.record(&admission()).is_empty());
        assert_eq!(
            p.record(&input()),
            vec![Entry::User("engine prompt".into())]
        );
    }
    #[test]
    fn stateless_admission_does_not_invent_a_number() {
        let mut p = Progress::default();
        let mut r = admission();
        r.values.insert("".into(), json!({"turn_number":null}));
        assert_eq!(p.record(&r), vec![Entry::Turn(None)]);
    }
    #[test]
    fn context_measurements_are_bytes_with_history_boundaries() {
        let mut p = Progress::default();
        let entries=p.record(&record("mrc-context",Kind::Data,"context.prepared",json!({"unit":"serialized_utf8_bytes","total_bytes":123,"budget_bytes":456,"history":{"after_ordinal":5,"through_ordinal":8,"excluded_interactions":2}})));
        let [Entry::Status(line)] = &entries[..] else {
            panic!("history coverage without the initial-context total")
        };
        assert!(line.plain().contains("after 5 through 8"));
        assert!(line.plain().contains("2 interactions excluded"));
        assert!(!line.plain().contains("tokens"));
    }
    #[test]
    fn run_statistics_map_to_typed_measurements_without_counting_events() {
        let mut p = Progress::default();
        let r = record(
            "mrc-run",
            Kind::Data,
            "run.stats",
            json!({
                "turn":12,"context_bytes":2097152,"unit":"serialized_utf8_bytes",
                "tools":{"definitions":3},"tool_results":{"items":18,"bytes":1048576}
            }),
        );
        let entries = p.record(&r);
        assert!(matches!(&entries[..], [Entry::Sizes(_)]));
        let [Entry::Sizes(sizes)] = &p.record(&r)[..] else {
            panic!("unchanged count suppressed")
        };
        assert!(!sizes.fields().plain().contains("context entries"));
        assert!(sizes.lines()[0].contains("Retained tool results 18 / 1.0 MiB"));
        let mut r = r;
        r.values.get_mut("").unwrap()["tool_results"] = json!({"items":18});
        assert!(p.record(&r).is_empty());
        r.values.get_mut("").unwrap()["unit"] = json!("tokens");
        assert!(p.record(&r).is_empty());
        r.component = "other".into();
        assert!(p.record(&r).is_empty());
    }

    #[test]
    fn dispatch_and_retry_use_effective_provider_facts() {
        let mut p = Progress::default();
        let dispatch = record(
            "mrc-turn",
            Kind::Data,
            "provider.dispatch",
            json!({"attempt":2,"model":"effective-model","reasoning_effort":"high","output_format":"json_schema","request_bytes":987}),
        );
        let entries = p.record(&dispatch);
        let [Entry::Sizes(line)] = &entries[..] else {
            panic!("status")
        };
        assert!(line.fields().plain().contains("effective-model"));
        assert!(line.fields().plain().contains("high"));
        assert!(line.fields().plain().contains("json_schema"));
        assert!(line.fields().plain().contains("987 B"));
        assert!(line.fields().plain().contains("attempt 2"));
        assert_eq!(
            p.record(&record(
                "mrc-turn",
                Kind::Data,
                "provider.retry",
                json!({"attempt":1,"delay_seconds":5})
            )),
            vec![Entry::ProviderWait("<provider retry: waiting 5s · attempt 1>".into())]
        );
    }
    #[test]
    fn provider_wait_markers_use_reported_duration_without_inventing_progress() {
        let mut p = Progress::default();
        for (attempt, delay, text) in [(1, 310, "5m 10s"), (10, 86401, "24h 0m 1s")] {
            assert_eq!(p.record(&record("mrc-turn", Kind::Data, "provider.retry",
                json!({"attempt":attempt,"delay_seconds":delay,"reason":"provider_stream_error"}))),
                vec![Entry::ProviderWait(format!("<provider retry: waiting {text} · attempt {attempt} · provider_stream_error>"))]);
        }
        for facts in [json!({}),json!({"attempt":0,"delay_seconds":10}),
            json!({"attempt":8}), json!({"attempt":"8","delay_seconds":10})] {
            assert!(p.record(&record("mrc-turn",Kind::Data,"provider.retry",facts)).is_empty());
        }
        assert!(p.record(&record("other", Kind::Data, "provider.retry",
            json!({"attempt":1,"delay_seconds":310}))).is_empty());
    }

    #[test]
    fn incomplete_or_unrelated_surfaces_do_not_invent_progress() {
        let mut p = Progress::default();
        for r in [
            record("mrc-context", Kind::Data, "context.prepared", json!({})),
            record("mrc-turn", Kind::Data, "provider.dispatch", json!({})),
            record(
                "other",
                Kind::Lifecycle,
                "interaction.admitted",
                json!({"turn_number":89}),
            ),
        ] {
            assert!(p.record(&r).is_empty());
        }
    }
}
