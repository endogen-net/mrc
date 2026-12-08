//! Latest display snapshots only. Measurement and assembly stay with their emitters.
use protocol::{
    TraceId,
    output::{Kind, Record},
};
use serde_json::Value;
use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
#[derive(Default)]
pub struct Stats {
    trace: Option<TraceId>,
    sources: BTreeMap<String, (i64, Value)>,
}
impl Stats {
    pub fn select(&mut self, trace: TraceId) {
        self.trace = Some(trace);
        self.sources.clear();
    }
    pub fn record(&mut self, record: &Record) {
        if record.kind != Kind::Data || self.trace != Some(record.trace_id) {
            return;
        }
        let surface = match record.component.as_str() {
            "mrc-context" => "context.stats",
            "mrc-run" => "run.stats",
            "mrc-turn" => "turn.stats",
            _ => return,
        };
        if record.surface != surface {
            return;
        }
        let Some(value) = record.values.get("").filter(|v| v.is_object()) else {
            return;
        };
        if let Some((time, previous)) = self.sources.get(&record.component) {
            if record.timestamp_ms < *time {
                return;
            }
            // A late initial snapshot must not erase usage for the same request.
            if record.component == "mrc-turn"
                && previous["request_id"] == value["request_id"]
                && ((!previous["usage"].is_null() && value["usage"].is_null())
                    || (previous.get("response_status").is_some()
                        && value.get("response_status").is_none()))
            {
                return;
            }
            if record.component == "mrc-run" && previous["turn"].as_u64() > value["turn"].as_u64() {
                return;
            }
        }
        self.sources.insert(
            record.component.clone(),
            (record.timestamp_ms, value.clone()),
        );
    }
    pub fn snapshot(&self, view: protocol::interfaces::cli::Measurement) -> protocol::interfaces::cli::MeasurementSnapshot {
        use protocol::interfaces::cli::{Measurement, MeasurementSnapshot};
        let (component, surface, section) = match view {
            Measurement::Context => ("mrc-context", "context.stats", None),
            Measurement::History => ("mrc-context", "context.stats", Some("history")),
            Measurement::Consolidation => ("mrc-context", "context.stats", Some("consolidation")),
            Measurement::Run => ("mrc-run", "run.stats", None),
            Measurement::Turn => ("mrc-turn", "turn.stats", None),
        };
        let observed = self.sources.get(component);
        MeasurementSnapshot { trace_id:self.trace, view, component:component.into(), surface:surface.into(),
            timestamp_ms:observed.map(|(time, _)| *time),
            value:observed.and_then(|(_, value)| match section { Some(key)=>value.get(key), None=>Some(value) }).cloned(),
            observation_complete:false }
    }
    /// Local views of owner-produced snapshots; never a fresh State query.
    pub fn render_view(&self,view:protocol::interfaces::cli::Measurement,columns:usize)->Option<String>{
        use protocol::interfaces::cli::Measurement;
        match view {Measurement::Context=>Some(self.render_width(columns)),Measurement::History=>Some(self.render_prepared("history",columns)),
            Measurement::Consolidation=>Some(self.render_prepared("consolidation",columns)),_=>None}
    }

    fn render_prepared(&self, view: &str, columns: usize) -> String {
        let width = columns.saturating_sub(1).clamp(1, 80);
        let mut out = String::new();
        paragraph(&mut out, &format!("Prepared {view} statistics"), width);
        if let Some(id) = self.trace {
            paragraph(&mut out, &format!("Activity: {id}"), width);
        }
        let Some((_, value)) = self.sources.get("mrc-context") else {
            paragraph(&mut out, "unavailable (no Context measurement received)", width);
            return out;
        };
        let mut rows = Vec::new();
        if view == "history" {
            section(&mut rows, "History", &value["history"], "items", "items");
            row(
                &mut rows,
                "Source interactions",
                count(&value["history"]["source_interactions"]),
                "not the prepared item count",
            );
            line(
                &mut rows,
                "Excluded interactions",
                count(&value["history"]["excluded_interactions"]),
            );
            row(
                &mut rows,
                "History ordinals",
                format!(
                    "{} / {}",
                    count(&value["history"]["after_ordinal"]),
                    count(&value["history"]["through_ordinal"])
                ),
                "after (exclusive) / through (inclusive)",
            );
        }
        section(
            &mut rows,
            "Consolidation",
            &value["consolidation"],
            "items",
            "items",
        );
        if value["consolidation"]["items"].as_u64() == Some(0) {
            row(
                &mut rows,
                "Included revision",
                "none".into(),
                "no consolidation in this preparation",
            );
        } else {
            line(
                &mut rows,
                "Included revision",
                count(&value["consolidation"]["revision"]),
            );
            line(
                &mut rows,
                "Covered through ordinal",
                count(&value["consolidation"]["through_ordinal"]),
            );
        }
        table(&mut out, &rows, width);
        paragraph(
            &mut out,
            "Snapshot at preparation, not live State totals. Bytes are serialized JSON, not tokens.",
            width,
        );
        paragraph(
            &mut out,
            "History excludes consolidation, the new prompt and messages added during this Run.",
            width,
        );
        paragraph(
            &mut out,
            "Later consolidation publications apply to future preparations, not this snapshot.",
            width,
        );
        out
    }

    pub fn render(&self) -> String {
        self.render_width(80)
    }

    /// Static scrollback text. Reserve a column to avoid right-edge autowrap.
    pub fn render_width(&self, columns: usize) -> String {
        let width = columns.saturating_sub(1).max(1);
        let mut out = String::new();
        let Some(trace) = self.trace else {
            paragraph(
                &mut out,
                "No activity selected; context statistics unavailable.",
                width,
            );
            return out;
        };
        paragraph(&mut out, "Context statistics", width);
        paragraph(&mut out, &trace.to_string(), width);
        paragraph(
            &mut out,
            "Latest snapshots; bytes and tokens are separate.",
            width,
        );
        paragraph(
            &mut out,
            "Totals across sources overlap; do not add them.",
            width,
        );
        for component in ["context", "run", "turn"] {
            out.push('\n');
            paragraph(&mut out, component, width);
            match self.sources.get(&format!("mrc-{component}")) {
                Some((_, value)) => {
                    let mut rows = Vec::new();
                    summary(&mut rows, component, value);
                    table(&mut out, &rows, width);
                }
                None => paragraph(&mut out, "unavailable (no measurement received)", width),
            }
        }
        out
    }
}

/// Word wrapping in display cells, splitting long IDs only when necessary.
/// Keep label indentation on continuation lines and never split a grapheme.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    // Expand controls before measuring, rather than letting the terminal move
    // the cursor (or letting Console's escaping invalidate the measured width).
    let text: String = text
        .chars()
        .flat_map(|c| {
            if c.is_control() && c != '\n' {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect();
    for source in text.split('\n') {
        let indent = source
            .chars()
            .take_while(|c| *c == ' ')
            .count()
            .min(width.saturating_sub(2));
        let prefix = " ".repeat(indent);
        let mut line = prefix.clone();
        let mut used = indent;
        for word in source.split_whitespace() {
            let word_width = UnicodeWidthStr::width(word);
            if used > indent {
                if used + 1 + word_width <= width {
                    line.push(' ');
                    used += 1;
                } else {
                    lines.push(line);
                    line = prefix.clone();
                    used = indent;
                }
            }
            for grapheme in word.graphemes(true) {
                let cells = UnicodeWidthStr::width(grapheme);
                if used + cells > width && used > indent {
                    lines.push(line);
                    line = prefix.clone();
                    used = indent;
                }
                line.push_str(grapheme);
                used += cells;
            }
        }
        lines.push(line);
    }
    lines
}

fn paragraph(out: &mut String, text: &str, width: usize) {
    for line in wrap(text, width) {
        out.push_str(&line);
        out.push('\n');
    }
}

struct Row {
    label: String,
    value: String,
    details: String,
}

fn table(out: &mut String, rows: &[Row], width: usize) {
    // Stay compact on wide terminals; the caller already reserves an autowrap margin.
    let width = width.min(80);
    // Below this size two columns leave too little room for meaningful words.
    if width < 24 {
        let rule = "─".repeat(width);
        out.push_str(&format!("{rule}\n"));
        for row in rows {
            paragraph(out, &row.label, width);
            paragraph(out, &row.value, width);
            if !row.details.is_empty() {
                paragraph(out, &row.details, width);
            }
            out.push_str(&format!("{rule}\n"));
        }
        return;
    }
    // Only the internal divider has padding: no outer bars or wasted margins.
    let left = ((width - 3) * 11 / 20).min(32);
    let right = width - left - 3;
    let rule = |junction| {
        format!(
            "{}{junction}{}\n",
            "─".repeat(left + 1),
            "─".repeat(right + 1)
        )
    };
    cells(out, "Metric", "Value / details", left, right);
    out.push_str(&rule('┼'));
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            out.push_str(&format!("{} │\n", " ".repeat(left)));
        }
        let value = if row.details.is_empty() {
            row.value.clone()
        } else {
            format!("{}\n{}", row.value, row.details)
        };
        cells(out, &row.label, &value, left, right);
    }
}

fn cells(out: &mut String, label: &str, value: &str, left: usize, right: usize) {
    let labels = wrap(label, left);
    let values = wrap(value, right);
    for index in 0..labels.len().max(values.len()) {
        let label = labels.get(index).map(String::as_str).unwrap_or("");
        let value = values.get(index).map(String::as_str).unwrap_or("");
        // Align using terminal cells, not bytes or Unicode scalar counts.
        out.push_str(&" ".repeat(left.saturating_sub(UnicodeWidthStr::width(label))));
        out.push_str(label);
        out.push_str(" │ ");
        out.push_str(value);
        out.push('\n');
    }
}

fn number(value: u64) -> String {
    let text = value.to_string();
    let mut out = String::new();
    for (index, c) in text.chars().enumerate() {
        if index > 0 && (text.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
fn count(value: &Value) -> String {
    value
        .as_u64()
        .map(number)
        .unwrap_or_else(|| "unavailable".into())
}
fn size(value: &Value) -> String {
    match value.as_u64() {
        Some(n) if n >= 1048576 => format!("{:.1} MiB", n as f64 / 1048576.0),
        Some(n) if n >= 1024 => format!("{:.1} KiB", n as f64 / 1024.0),
        Some(n) => format!("{n} B"),
        None => "unavailable".into(),
    }
}
fn row(out: &mut Vec<Row>, label: &str, value: String, details: &str) {
    out.push(Row {
        label: label.into(),
        value,
        details: details.into(),
    });
}
fn line(out: &mut Vec<Row>, label: &str, value: String) {
    row(out, label, value, "");
}
fn section(out: &mut Vec<Row>, label: &str, value: &Value, count_key: &str, noun: &str) {
    row(
        out,
        label,
        size(&value["bytes"]),
        &format!("{} {noun}", count(&value[count_key])),
    );
}
fn summary(out: &mut Vec<Row>, component: &str, v: &Value) {
    match component {
        "context" => {
            line(
                out,
                "Assembled / budget",
                format!("{} / {}", size(&v["total_bytes"]), size(&v["budget_bytes"])),
            );
            line(out, "Instructions", size(&v["instructions"]["bytes"]));
            line(
                out,
                "  Goal instructions",
                size(&v["instructions"]["additional_instructions_utf8_bytes"]),
            );
            line(
                out,
                "  Supplied instructions",
                size(&v["instructions"]["supplied_utf8_bytes"]),
            );
            line(out, "  Goal locations", size(&v["instructions"]["locations_utf8_bytes"]));
            row(
                out,
                "  Policies",
                size(&v["instructions"]["policies_utf8_bytes"]),
                &format!("{} documents", count(&v["instructions"]["policy_count"])),
            );
            section(
                out,
                "Consolidation",
                &v["consolidation"],
                "items",
                "messages",
            );
            section(out, "History", &v["history"], "items", "messages");
            line(
                out,
                "  Coverage: after / through",
                format!(
                    "{} / {}",
                    count(&v["history"]["after_ordinal"]),
                    count(&v["history"]["through_ordinal"])
                ),
            );
            line(
                out,
                "  Source interactions",
                count(&v["history"]["source_interactions"]),
            );
            line(
                out,
                "  Excluded interactions",
                count(&v["history"]["excluded_interactions"]),
            );
            section(out, "New prompt", &v["prompt"], "items", "messages");
            row(
                out,
                "Source replies fetched",
                size(&v["source_bytes"]),
                "not model input",
            );
        }
        "run" => {
            line(out, "Latest turn", count(&v["turn"]));
            line(out, "Prepared conversation", size(&v["context_bytes"]));
            line(out, "Instructions", size(&v["instructions_bytes"]));
            section(
                out,
                "Initial messages",
                &v["initial_messages"],
                "items",
                "messages",
            );
            section(
                out,
                "Added messages",
                &v["added_messages"],
                "items",
                "messages",
            );
            for (key,label) in [("goal_scratch","Goal Scratch index"),("run_scratch","Run Scratch")] {
                if let Some(part)=v["body"].get(key) {
                    row(out,label,size(&part["bytes"]),&format!("{} / {} entries",count(&part["items"]),count(&part["total"])));
                }
            }
            section(out, "Tool definitions", &v["tools"], "definitions", "tools");
            section(out, "Tool results", &v["tool_results"], "items", "results");
            section(
                out,
                "Provider continuations",
                &v["provider_continuations"],
                "items",
                "items",
            );
        }
        "turn" => {
            line(
                out,
                "Latest request",
                v["request_id"].as_str().unwrap_or("unavailable").into(),
            );
            line(out, "Provider request", size(&v["request_bytes"]));
            line(out, "  Input", size(&v["input_bytes"]));
            line(out, "  Instructions", size(&v["instructions_bytes"]));
            line(out, "  Tool definitions", size(&v["tools_bytes"]));
            line(
                out,
                "Response",
                v["response_status"]
                    .as_str()
                    .unwrap_or("pending / unavailable")
                    .into(),
            );
            let usage = &v["usage"];
            if usage.is_object() {
                line(
                    out,
                    "Tokens: input / output",
                    format!(
                        "{} / {}",
                        count(&usage["input_tokens"]),
                        count(&usage["output_tokens"])
                    ),
                );
                line(
                    out,
                    "Tokens: cached / reasoning",
                    format!(
                        "{} / {}",
                        count(&usage["input_tokens_details"]["cached_tokens"]),
                        count(&usage["output_tokens_details"]["reasoning_tokens"])
                    ),
                );
                line(out, "Tokens: total", count(&usage["total_tokens"]));
            } else {
                line(out, "Token usage", "unavailable".into());
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn record(trace: TraceId, component: &str, surface: &str, value: Value) -> Record {
        Record {
            protocol: protocol::output::Protocol::Output,
            version: 2,
            trace_id: trace,
            timestamp_ms: 10,
            target_id: "cli.stats".into(),
            component: component.into(),
            instance_id: "fixture".into(),
            kind: Kind::Data,
            surface: surface.into(),
            values: BTreeMap::from([(String::new(), value)]),
        }
    }
    #[test]
    fn snapshots_are_scoped_grouped_and_missing_values_are_honest() {
        let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let mut stats = Stats::default();
        stats.select(trace);
        stats.record(&record(
            trace,
            "mrc-context",
            "context.stats",
            json!({"total_bytes":123}),
        ));
        stats.record(&record(
            trace,
            "mrc-run",
            "run.stats",
            json!({"turn":2,"request_id":"turn-2","tools":{"bytes":50}}),
        ));
        stats.record(&record(
            trace,
            "mrc-turn",
            "turn.stats",
            json!({"request_id":"turn-2","request_bytes":456,"usage":{"input_tokens":99}}),
        ));
        stats.record(&record(
            trace,
            "mrc-turn",
            "provider.response",
            json!({"secret":"must not retain"}),
        ));
        let mut old = record(
            trace,
            "mrc-context",
            "context.stats",
            json!({"total_bytes":0}),
        );
        old.timestamp_ms = 1;
        stats.record(&old);
        let rendered = stats.render();
        for text in [
            "\ncontext\n",
            "\nrun\n",
            "\nturn\n",
            "123 B",
            "456 B",
            "Tokens: input / output",
        ] {
            assert!(rendered.contains(text));
        }
        assert!(!rendered.contains("secret"));
        let other = "22222222-2222-4222-8222-222222222222".parse().unwrap();
        stats.select(other);
        stats.record(&old);
        assert!(stats.render().contains("unavailable"));
        assert!(!stats.render().contains("total_bytes"));
    }
    #[test]
    fn prepared_views_use_context_facts_not_run_or_publication_totals() {
        let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let mut stats = Stats::default();
        stats.select(trace);
        stats.record(&record(trace, "mrc-context", "context.stats", json!({
            "history":{"bytes":1536,"items":2,"source_interactions":3,
                "excluded_interactions":2,"after_ordinal":41,"through_ordinal":44},
            "consolidation":{"bytes":8192,"items":1,"revision":7,"through_ordinal":41},
            "content":"not for display"
        })));
        stats.record(&record(trace, "mrc-run", "run.stats", json!({
            "added_messages":{"bytes":999999,"items":999999}
        })));
        stats.record(&record(trace, "mrc-consolidate", "consolidation.published", json!({
            "revision":8,"through_ordinal":44
        })));
        let history = stats.render_view(protocol::interfaces::cli::Measurement::History, 81).unwrap();
        let flat = history.split_whitespace().collect::<Vec<_>>().join(" ");
        for expected in ["Prepared history statistics", "1.5 KiB", "2 items",
            "Source interactions", "Excluded interactions", "41 / 44", "8.0 KiB",
            "Included revision", "not live State totals", "not tokens"] {
            assert!(flat.contains(expected), "{history}");
        }
        let consolidation = stats.render_view(protocol::interfaces::cli::Measurement::Consolidation, 81).unwrap();
        assert!(consolidation.contains("Prepared consolidation statistics"));
        assert!(consolidation.contains("Included revision │ 7"), "{consolidation}");
        assert!(consolidation.contains("Covered through ordinal │ 41"), "{consolidation}");
        assert!(!consolidation.contains("Source interactions"));
        for text in [&history, &consolidation] {
            assert!(!text.contains("not for display"));
            assert!(!text.contains("999999"));
            assert!(text.contains(&trace.to_string()));
        }
        assert_eq!(stats.render_view(protocol::interfaces::cli::Measurement::History, 81).unwrap(), history);
        assert_eq!(stats.render_view(protocol::interfaces::cli::Measurement::Context, 81).unwrap(), stats.render_width(81));
        for columns in [0usize, 1, 10, 25, 47, 81, 120] {
            for command in [protocol::interfaces::cli::Measurement::History, protocol::interfaces::cli::Measurement::Consolidation] {
                let text = stats.render_view(command, columns).unwrap();
                assert!(text.lines().all(|line| UnicodeWidthStr::width(line) <= columns.saturating_sub(1).max(1)));
            }
        }
        stats.select("22222222-2222-4222-8222-222222222222".parse().unwrap());
        let text = stats.render_view(protocol::interfaces::cli::Measurement::History, 81).unwrap();
        assert!(text.contains("unavailable"));
        assert!(!text.contains("1.5 KiB"));
    }

    #[test]
    fn prepared_views_distinguish_zero_absent_and_unobserved_metadata() {
        let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let mut stats = Stats::default();
        assert!(stats.render_view(protocol::interfaces::cli::Measurement::History, 81).unwrap().contains("no Context measurement"));
        stats.select(trace);
        stats.record(&record(trace, "mrc-context", "context.stats", json!({
            "history":{"bytes":0,"items":0,"after_ordinal":0,"through_ordinal":0},
            "consolidation":{"bytes":0,"items":0,"revision":null,"through_ordinal":null}
        })));
        let text = stats.render_view(protocol::interfaces::cli::Measurement::History, 81).unwrap();
        assert!(text.contains("0 B"));
        assert!(text.contains("0 items"));
        assert!(text.contains("no consolidation in this preparation"));
        assert!(!text.contains("Included revision │ 0"));
        stats.record(&record(trace, "mrc-context", "context.stats", json!({
            "consolidation":{"bytes":10,"items":1}
        })));
        let text = stats.render_view(protocol::interfaces::cli::Measurement::Consolidation, 81).unwrap();
        assert!(text.contains("Included revision │ unavailable"), "{text}");
        assert!(!text.contains("no consolidation in this preparation"));
    }
    #[test]
    fn details_are_below_values_without_outer_borders() {
        let mut rows = Vec::new();
        section(
            &mut rows,
            "History",
            &json!({"bytes":2048,"items":3}),
            "items",
            "messages",
        );
        section(
            &mut rows,
            "Tool definitions",
            &json!({"bytes":16,"definitions":2}),
            "definitions",
            "tools",
        );
        let mut out = String::new();
        table(&mut out, &rows, 46);
        assert!(
            out.contains(
                "                History │ 2.0 KiB\n                        │ 3 messages\n"
            )
        );
        assert!(
            out.contains("       Tool definitions │ 16 B\n                        │ 2 tools\n")
        );
        assert!(
            out.lines()
                .all(|line| !line.starts_with('│') && (!line.ends_with('│') || line.trim() == "│"))
        );
        assert!(out.lines().all(|line| UnicodeWidthStr::width(line) <= 46));
    }
    #[test]
    fn continuous_divider_and_only_one_header_rule() {
        let mut out = String::new();
        let mut rows = Vec::new();
        row(&mut rows, "History", "2.0 KiB".into(), "3 messages");
        row(&mut rows, "Cost", "$0.0042".into(), "");
        table(&mut out, &rows, 46);
        let rule = format!("{}┼{}", "─".repeat(24), "─".repeat(21));
        let expected = [
            "                 Metric │ Value / details".to_owned(),
            rule.clone(),
            "                History │ 2.0 KiB".to_owned(),
            "                        │ 3 messages".to_owned(),
            "                        │".to_owned(),
            "                   Cost │ $0.0042".to_owned(),
        ].join("\n") + "\n";
        assert_eq!(out, expected);
        assert_eq!(out.lines().filter(|line| line.contains('─')).count(), 1);
        assert!(!out.contains(['┬', '┴', '-', '+', '|']));
        for line in out.lines() {
            assert_eq!(line.chars().position(|c| c == '│' || c == '┼'), Some(24));
        }

        out.clear();
        table(&mut out, &[], 46);
        assert_eq!(out.lines().count(), 2);
        assert_eq!(out.lines().last().unwrap(), rule);

        out.clear();
        table(&mut out, &rows, 12);
        assert_eq!(out.lines().next().unwrap(), "─".repeat(12));
        assert!(!out.contains('│'));
    }

    #[test]
    fn wrapped_metric_lines_are_right_aligned_by_display_width() {
        let mut out = String::new();
        cells(&mut out, "界e\u{301} history", "12 B\n3 messages", 7, 12);
        assert_eq!(out, "    界e\u{301} │ 12 B\nhistory │ 3 messages\n");
        for line in out.lines() {
            let (label, _) = line.split_once('│').unwrap();
            assert_eq!(UnicodeWidthStr::width(label), 8);
        }
    }

    #[test]
    fn tables_stop_growing_at_80_display_columns() {
        let mut rows = Vec::new();
        row(&mut rows, "History", "12.0 KiB".into(), "34 messages");
        let mut expected = String::new();
        table(&mut expected, &rows, 80);
        assert_eq!(UnicodeWidthStr::width(expected.lines().nth(1).unwrap()), 80);
        for width in [81, 120, 240, usize::MAX] {
            let mut out = String::new();
            table(&mut out, &rows, width);
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn full_report_fits_47_columns_and_other_terminal_widths() {
        let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let mut stats = Stats::default();
        stats.select(trace);
        for component in ["context", "run", "turn"] {
            stats.record(&record(
                trace,
                &format!("mrc-{component}"),
                &format!("{component}.stats"),
                json!({
                    "request_id": "long-request-id-0123456789012345678901234567890123456789",
                    "total_bytes": 24576, "budget_bytes": 131072,
                    "source_bytes": 43008, "history": {"bytes": 12288, "items": 34},
                    "usage": {"input_tokens": u64::MAX, "output_tokens": u64::MAX}
                }),
            ));
        }
        for columns in [0, 1, 2, 10, 24, 25, 30, 40, 47, 60, 80, 120] {
            let text = stats.render_width(columns);
            let budget = columns.saturating_sub(1).max(1);
            for line in text.lines() {
                assert!(
                    UnicodeWidthStr::width(line) <= budget,
                    "{columns} columns: {line:?}"
                );
            }
            assert!(!text.contains('\x1b'));
        }
        let text = stats.render_width(47);
        assert!(text.contains(
            "                History │ 12.0 KiB\n                        │ 34 messages\n"
        ));
        assert!(text.contains(
            " Source replies fetched │ 42.0 KiB\n                        │ not model input\n"
        ));
        let divider = text
            .lines()
            .find(|line| line.contains('┼'))
            .unwrap()
            .chars()
            .position(|c| c == '┼')
            .unwrap();
        for line in text.lines().filter(|line| line.contains('│')) {
            assert_eq!(line.chars().position(|c| c == '│'), Some(divider));
            assert!(!line.starts_with('│'));
            assert!(!line.ends_with('│') || line.trim() == "│");
        }
        // A resize changes the next rendering, not the snapshot itself.
        assert_ne!(text, stats.render_width(80));
        assert_eq!(text, stats.render_width(47));
        assert_eq!(stats.render_width(81), stats.render_width(240));
    }

    #[test]
    fn wrapping_preserves_ids_graphemes_indentation_and_expands_controls() {
        let id = "request-0123456789-abcdefghijklmnopqrstuvwxyz";
        let lines = wrap(id, 10);
        assert_eq!(lines.concat(), id);
        assert!(
            lines
                .iter()
                .all(|line| UnicodeWidthStr::width(line.as_str()) <= 10)
        );
        assert_eq!(
            wrap("  Coverage: after / through", 14),
            ["  Coverage:", "  after /", "  through"]
        );
        let unicode = "界e\u{301}👩‍💻界e\u{301}👩‍💻";
        let lines = wrap(unicode, 5);
        assert_eq!(lines.concat(), unicode);
        assert!(
            lines
                .iter()
                .all(|line| UnicodeWidthStr::width(line.as_str()) <= 5)
        );
        assert_eq!(lines.concat().graphemes(true).count(), 6);
        let mut out = String::new();
        cells(&mut out, "界e\u{301}", unicode, 10, 5);
        for line in out.lines() {
            let (label, _) = line.split_once('│').unwrap();
            assert_eq!(UnicodeWidthStr::width(label), 11);
            assert!(UnicodeWidthStr::width(line) <= 18);
        }
        assert_eq!(wrap("ab\tcd\x1b", 6).concat(), "ab\\tcd\\u{1b}");
    }

    #[test]
    fn missing_snapshots_and_selection_also_wrap() {
        let stats = Stats::default();
        assert!(
            stats
                .render_width(47)
                .lines()
                .all(|line| UnicodeWidthStr::width(line) <= 46)
        );
        let mut stats = stats;
        stats.select("11111111-1111-4111-8111-111111111111".parse().unwrap());
        let text = stats.render_width(30);
        assert!(text.lines().all(|line| UnicodeWidthStr::width(line) <= 29));
        assert_eq!(text.matches("no measurement").count(), 3);
    }

    #[test]
    fn late_initial_update_does_not_replace_reported_usage() {
        let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let mut stats = Stats::default();
        stats.select(trace);
        for usage in [json!({"input_tokens":5}), Value::Null] {
            stats.record(&record(
                trace,
                "mrc-turn",
                "turn.stats",
                json!({"request_id":"turn-1","usage":usage}),
            ));
        }
        assert!(stats.render().contains("5 / unavailable"));
    }
    #[test]
    fn provider_attribution_is_not_a_transcript_dump() {
        let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let mut stats = Stats::default();
        stats.select(trace);
        for n in 1..=100 {
            stats.record(&record(trace,"mrc-turn","turn.stats",json!({"request_bytes":109552,"usage":{
                "input_tokens":n,"output_tokens":12,"total_tokens":n+12,
                "input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0},
                "attribution":{"items":{"msg_secret":{"content":[{"input_tokens":65}]}}}
            }})));
        }
        let text = stats.render();
        assert!(text.contains("107.0 KiB"));
        assert!(text.contains("100 / 12"));
        for unwanted in ["attribution", "msg_secret", "content:", "input_tokens"] {
            assert!(!text.contains(unwanted));
        }
        assert!(text.lines().count() < 50);
    }
}
