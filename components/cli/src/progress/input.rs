//! Component measurements interpreted for the transcript, never reconstructed
//! from human messages or accumulated best-effort progress events.
use super::{Entry, Fields, SectionSize, Sizes};
use serde_json::Value;
use presentation::model::Role;

fn section(value: &Value) -> Option<SectionSize> {
    Some(SectionSize {
        items: value["items"].as_u64()?,
        bytes: value["bytes"].as_u64()?,
    })
}

pub(super) fn context(value: &Value) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut coverage = Fields::default();
    if let (Some(after), Some(through)) = (
        value["history"]["after_ordinal"].as_u64(),
        value["history"]["through_ordinal"].as_u64(),
    ) {
        coverage = Fields::from("History coverage after ")
            .value(after)
            .description(" through ")
            .value(through);
    }
    if let Some(excluded) = value["history"]["excluded_interactions"]
        .as_u64()
        .filter(|n| *n > 0)
    {
        if !coverage.plain().is_empty() {
            coverage = coverage.separator(" · ");
        }
        coverage = coverage.value(excluded).description(if excluded == 1 {
            " interaction excluded"
        } else {
            " interactions excluded"
        });
    }
    if !coverage.plain().is_empty() {
        entries.push(Entry::Status(coverage));
    }
    // Unknown units are not presented as bytes; available coverage remains useful.
    if value["unit"] != "serialized_utf8_bytes" {
        return entries;
    }
    let mut sizes = Sizes::from_lines(Vec::new());
    let mut composition = Vec::new();
    if let Some(bytes) = value["instructions"]["bytes"].as_u64() {
        let mut line = Fields::default().push(Role::Label, "Instructions ").bytes(bytes);
        if let Some(policies) = value["instructions"]["policy_count"].as_u64() {
            line = line
                .separator(" / ")
                .value(policies)
                .description(if policies == 1 {
                    " policy"
                } else {
                    " policies"
                });
        }
        composition.push(line);
        for (key,label) in [("runtime","  Runtime instructions "),("policies","  Policies "),
            ("goal","  Goal instructions "),("locations","  Goal locations ")] {
            if let Some(bytes)=value["instructions"]["parts"][key].as_u64() {
                composition.push(Fields::from(label).bytes(bytes));
            }
        }
    }
    if let Some(paths) = value["goal_paths"]["entries"].as_array().filter(|p| !p.is_empty()) {
        composition.push(Fields::from("Goal paths ").value(paths.len()));
        for entry in paths {
            let Some(path) = entry["path"].as_str() else { continue; };
            let mut line = Fields::from(if entry["working_directory"] == true { "Working directory " } else { "Path " }).path(path);
            if let Some(description) = entry["description"].as_str().filter(|s| !s.is_empty()) {
                line = line.separator(" · ").description(description);
            }
            composition.push(line);
        }
    }
    let windows = &value["windows"];
    if let (Some(recent), Some(notes)) = (
        windows["recent"]["bytes"].as_u64(), windows["notes"]["bytes"].as_u64(),
    ) && let Some(total) = recent.checked_add(notes) {
        composition.push(Fields::default().push(Role::Label, "Interaction history window ").bytes(total));
    }
    for (key, label) in [("recent", "Recent interactions"), ("notes", "Older interaction notes")] {
        let w = &windows[key];
        if let (Some(items), Some(limit), Some(bytes)) = (w["items"].as_u64(), w["limit"].as_u64(), w["bytes"].as_u64()) {
            composition.push(Fields::from(format!("  {label} {items}/{limit} ")).bytes(bytes));
            if key=="recent" && let Some(n)=windows["interaction_facts_bytes"].as_u64() {
                composition.push(Fields::from("    Interaction facts ").bytes(n));
            }
        }
    }
    if let Some(bytes) = value["prompt"]["bytes"].as_u64() {
        composition.push(Fields::from("Current user prompt ").bytes(bytes));
    }
    for line in composition {
        sizes.push(line);
    }
    if !sizes.is_empty() {
        if let Some(total) = value["total_bytes"].as_u64() {
            sizes.caption(Fields::from("initial total ").bytes(total));
        }
        entries.push(Entry::Sizes(sizes));
    }
    entries
}

pub(super) fn run(value: &Value, catalog: &mut Option<(u64, Option<u64>)>) -> Vec<Entry> {
    let Some(_invocation) = value["turn"].as_u64().filter(|n| *n > 0) else {
        return vec![];
    };
    if value["body"].is_object() {
        return run_body(value).map(Entry::Sizes).into_iter().collect();
    }
    // Older catalog reports only contain measurements for separate sections.
    let mut entries = Vec::new();
    let known_unit = value["unit"] == "serialized_utf8_bytes";
    let mut sizes = if known_unit {
        value["context_bytes"].as_u64().map(|_| Sizes::model_input(section(&value["tool_results"])))
    } else {
        None
    };
    if let Some(sizes) = &mut sizes
        && let Some(section) = section(&value["provider_continuations"]).filter(|s| s.items > 0)
    {
        sizes.push(
            Fields::from("Provider continuations ")
                .quantity(section.items)
                .separator(" / ")
                .bytes(section.bytes),
        );
    }
    if let Some(definitions) = value["tools"]["definitions"].as_u64() {
        let bytes = known_unit
            .then(|| value["tools"]["bytes"].as_u64())
            .flatten();
        let current = (definitions, bytes);
        if catalog.as_ref() != Some(&current) {
            *catalog = Some(current);
            let mut line = Fields::from("Tool definitions ").value(definitions);
            if let Some(bytes) = bytes {
                line = line.separator(" / ").bytes(bytes);
            }
            if let Some(sizes) = &mut sizes {
                sizes.prepend(line);
            } else {
                entries.push(Entry::Status(line));
            }
        }
    }
    if let Some(sizes) = &mut sizes
        && let Some(added) = section(&value["added_messages"]).filter(|s| s.items > 0)
    {
        sizes.prepend(
            Fields::from("Steering ")
                .value(added.items)
                .separator(" / ")
                .bytes(added.bytes),
        );
    }
    if let Some(sizes) = sizes.filter(|s| !s.is_empty()) {
        entries.push(Entry::Sizes(sizes));
    }
    entries
}

pub(crate) fn run_body(value: &Value) -> Option<Sizes> {
    if value["unit"] != "serialized_utf8_bytes" { return None; }
    let body = &value["body"];
    let total = body["total_bytes"].as_u64()?;
    use super::sizes::Part::{Group, Item};

    let measure = |key: &str| body[key].as_u64().map(i128::from);
    let mut parts = Vec::new();
    for (key, title) in [("tools_bytes", "Tool definitions"), ("steering_bytes", "Steering")] {
        if let Some(n) = measure(key) {
            parts.push(Item(title, n));
        }
    }

    let mut scratch_rows = Vec::new();
    for (key, label) in [("goal_scratch", "Goal Scratch index"), ("run_scratch", "Run Scratch")] {
        if let Some(s) = body.get(key) {
            let (bytes, items, total) = (s["bytes"].as_u64()?, s["items"].as_u64()?, s["total"].as_u64()?);
            scratch_rows.push((format!("{label} {items}/{total}"), bytes, s.get("parts")));
        }
    }
    for (label, bytes, detail) in &scratch_rows {
        // Older producers supply only the total. Never infer a split from the entry count.
        if let Some(d) = detail
            && let (Some(notes), Some(progress)) = (d["working_notes"].as_u64(), d["progress_and_prospect"].as_u64())
            && notes.checked_add(progress) == Some(*bytes)
        {
            parts.push(Group(label, vec![
                ("Working notes", i128::from(notes)),
                ("Progress and Prospect", i128::from(progress)),
            ]));
        } else {
            parts.push(Item(label, i128::from(*bytes)));
        }
    }

    if let Some(bytes) = measure("tool_result_bytes") {
        parts.push(Item("Tool results", bytes));
    }
    if let (Some(calls), Some(args)) = (measure("calls_bytes"), measure("arguments_bytes")) {
        parts.push(Group("Tool calls and arguments", vec![("Tool calls", calls), ("Tool arguments", args)]));
    }
    for (key, label) in [
        ("assistant_messages_bytes", "Assistant messages"),
        ("summaries_bytes", "Reasoning summaries"),
        ("encrypted_bytes", "Encrypted reasoning"),
        ("provider_compaction_bytes", "Provider compaction"),
        ("restored_context_bytes", "Restored context"),
        ("configuration_update_bytes", "Configuration updates"),
        ("reasoning_fields_bytes", "Input item metadata and framing"),
    ] {
        if let Some(n) = measure(key) {
            parts.push(Item(label, n));
        }
    }
    let mut sizes = Sizes::grouped("Run body", total, parts)?;

    if let Some(threshold) = value["compact_threshold"].as_u64() {
        sizes.stat("Compaction threshold", Fields::default()
            .value(super::token_count(threshold)).unit(" tokens"));
    }
    Some(sizes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_are_context_detail_and_not_run_bytes() {
        let w=serde_json::json!({"recent":{"items":1,"limit":16,"bytes":353},"notes":{"items":0,"limit":128,"bytes":0}});
        let entries=super::context(&serde_json::json!({"unit":"serialized_utf8_bytes","total_bytes":1024,"history":{"bytes":353,"items":2},"windows":w}));
        let [super::Entry::Sizes(sizes)]=entries.as_slice() else {panic!("missing context window rows")};
        let lines=sizes.lines().join("\n");
        assert!(lines.contains("Recent interactions 1/16") && lines.contains("353 B") && lines.contains("Older interaction notes 0/128"));
        let rendered = sizes.render("[context]", &presentation::Options::default(), 9, 100).plain();
        assert!(rendered.starts_with("[context: initial total 1.0 KiB]\n"), "{rendered}");
        assert!(!rendered.contains("│ History "));
    }
    #[test]
    fn context_without_total_keeps_plain_heading() {
        let entries = context(&json!({"unit":"serialized_utf8_bytes","prompt":{"bytes":50}}));
        let [Entry::Sizes(sizes)] = entries.as_slice() else { panic!("prompt row"); };
        let rendered = sizes.render("[context]", &presentation::Options::default(), 9, 100).plain();
        assert!(rendered.starts_with("[context] "), "{rendered}");
        assert!(!rendered.contains("initial total"));
    }
    use super::*;
    use serde_json::json;
    #[test]
    fn run_reports_compaction_bytes_and_the_token_threshold_separately() {
        let mut v = json!({
            "turn":37, "unit":"serialized_utf8_bytes", "compact_threshold":100000,
            "body":{
                "total_bytes":920, "tools_bytes":100, "steering_bytes":10,
                "goal_scratch":{"items":3,"total":7,"bytes":40},
                "run_scratch":{"items":4,"total":4,"bytes":150,
                    "parts":{"working_notes":110,"progress_and_prospect":40}},
                "tool_result_bytes":300, "calls_bytes":10, "arguments_bytes":30,
                "assistant_messages_bytes":50, "summaries_bytes":30, "encrypted_bytes":60,
                "provider_compaction_bytes":100, "restored_context_bytes":20, "configuration_update_bytes":10,
                "reasoning_fields_bytes":10
            }
        });
        let [Entry::Sizes(sizes)] = &run(&v, &mut None)[..] else { panic!("Run stats") };
        assert_eq!(sizes.lines(), [
            "Run body 920 B", "Tool definitions 100 B", "Steering 10 B",
            "Goal Scratch index 3/7 40 B", "Run Scratch 4/4 150 B",
            "  Working notes 110 B", "  Progress and Prospect 40 B",
            "Tool results 300 B", "Tool calls and arguments 40 B",
            "  Tool calls 10 B", "  Tool arguments 30 B",
            "Assistant messages 50 B", "Reasoning summaries 30 B", "Encrypted reasoning 60 B",
            "Provider compaction 100 B", "Restored context 20 B", "Configuration updates 10 B",
            "Input item metadata and framing 10 B", "Compaction threshold 100,000 tokens",
        ]);
        let options = presentation::Options::default();
        for width in [24, 40, 60, 80] {
            let text = sizes.render("[run 37]", &options, 8, width).plain();
            assert!(text.lines().all(|l| unicode_width::UnicodeWidthStr::width(l) <= width), "{text}");
        }
        // A stale breakdown does not invalidate the producer's confirmed parent total.
        v["body"]["run_scratch"]["parts"]["working_notes"] = json!(50);
        let [Entry::Sizes(old)] = &run(&v, &mut None)[..] else { panic!("parent total") };
        assert!(old.fields().plain().contains("Run Scratch 4/4 150 B"));
        assert!(!old.fields().plain().contains("Working notes"));
    }
    #[test]
    fn zero_measurements_remain_visible_and_the_total_must_balance() {
        let mut v = json!({"turn":1,"unit":"serialized_utf8_bytes","compact_threshold":100000,
            "body":{"total_bytes":800,"tools_bytes":800,"steering_bytes":0,
                "tool_result_bytes":0,"calls_bytes":0,"arguments_bytes":0,
                "provider_compaction_bytes":0,"restored_context_bytes":0,
                "configuration_update_bytes":0}});
        let [Entry::Sizes(sizes)] = &run(&v, &mut None)[..] else { panic!("first Turn") };
        let report = sizes.fields().plain();
        assert!(report.contains("Provider compaction 0 B"));
        assert!(report.contains("Tool results 0 B"));
        assert!(!report.contains("window") && !report.contains("references"));
        v["body"]["total_bytes"] = json!(799);
        assert!(run(&v, &mut None).is_empty());
    }
    #[test]
    fn goal_locations_render_as_semantic_context_fields() {
        let entries = context(&json!({"unit":"serialized_utf8_bytes","goal_paths":{"entries":[
            {"id":"a","path":"/example/project","working_directory":true,"description":"Development"},
            {"id":"b","path":"web:/var/www/mrc","working_directory":false}
        ]}}));
        let [Entry::Sizes(sizes)] = &entries[..] else { panic!("path composition"); };
        assert_eq!(sizes.lines(), ["Goal paths 2","Working directory /example/project · Development","Path web:/var/www/mrc"]);
        assert!(sizes.fields().0.iter().any(|(role,_)| *role == presentation::model::Role::Path));
    }

    #[test]
    fn context_shows_history_subtotal_and_includes_string_quotes_only_in_instructions() {
        let value = json!({"unit":"serialized_utf8_bytes","total_bytes":1000,"budget_bytes":2000,
            "instructions":{"bytes":100,"policy_count":3,"policies_utf8_bytes":9999,
                "parts":{"runtime":40,"policies":30,"goal":20,"locations":8,"string_quotes":2}},
            "history":{"bytes":500,"items":24,"source_interactions":12,"excluded_interactions":1,"after_ordinal":4,"through_ordinal":16},
            "windows":{"interaction_facts_bytes":70,"recent":{"bytes":420,"items":7,"limit":16},"notes":{"bytes":80,"items":2,"limit":64}},
            "prompt":{"bytes":200,"items":1}});
        let entries = context(&value);
        let [Entry::Status(coverage), Entry::Sizes(sizes)] = &entries[..] else {
            panic!("context summary")
        };
        assert!(coverage.plain().contains("1 interaction excluded"));
        assert_eq!(
            sizes.lines(),
            [
                "Instructions 100 B / 3 policies",
                "  Runtime instructions 40 B",
                "  Policies 30 B",
                "  Goal instructions 20 B",
                "  Goal locations 8 B",
                "Interaction history window 500 B",
                "  Recent interactions 7/16 420 B",
                "    Interaction facts 70 B",
                "  Older interaction notes 2/64 80 B",
                "Current user prompt 200 B"
            ]
        );
        assert!(!sizes.fields().plain().contains("9999"));
        let rendered = sizes.render("[context]", &presentation::Options::default(), 9, 100).plain();
        assert!(rendered.starts_with("[context: initial total 1000 B]\n"), "{rendered}");
        assert!(!rendered.contains("│ History "));
    }
    #[test]
    fn missing_fields_and_unknown_units_are_not_invented() {
        assert!(context(&json!({"unit":"tokens","total_bytes":4,"budget_bytes":8})).is_empty());
        let entries =
            context(&json!({"unit":"serialized_utf8_bytes","total_bytes":4,"budget_bytes":8}));
        assert!(entries.is_empty());
    }
    #[test]
    fn catalog_measurements_are_shown_initially_and_on_change_not_per_invocation() {
        let mut catalog = None;
        let mut value = json!({"turn":1,"unit":"serialized_utf8_bytes","context_bytes":1024,
            "tools":{"definitions":16,"bytes":512},"provider_continuations":{"items":2,"bytes":128}});
        let first = run(&value, &mut catalog);
        assert!(matches!(&first[..], [Entry::Sizes(_)]));
        let [Entry::Sizes(sizes)] = &first[..] else {
            unreachable!()
        };
        assert!(
            sizes
                .lines()
                .iter()
                .any(|s| s.contains("Tool definitions 16 / 512 B"))
        );
        assert!(
            sizes
                .lines()
                .iter()
                .any(|s| s.contains("Provider continuations 2 / 128 B"))
        );
        value["turn"] = json!(2);
        let [Entry::Sizes(sizes)] = &run(&value, &mut catalog)[..] else {
            panic!("no repeated catalog")
        };
        assert!(!sizes.fields().plain().contains("definitions"));
        value["tools"]["bytes"] = json!(513);
        assert!(matches!(&run(&value, &mut catalog)[..], [Entry::Sizes(_)]));
        assert!(matches!(&run(&value, &mut None)[..], [Entry::Sizes(_)]));
    }
}
