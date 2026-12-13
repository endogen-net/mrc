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
    if value["unit"] == "serialized_utf8_bytes" && value["body"].is_object() {
        return run_body(value);
    }
    let mut entries = Vec::new();
    let known_unit = value["unit"] == "serialized_utf8_bytes";
    let mut sizes = if known_unit {
        value["context_bytes"].as_u64().map(|_| {
            let window = &value["tool_result_window"];
            let full = section(&window["full"]);
            let mut sizes = Sizes::model_input(if full.is_some() {
                None
            } else {
                section(&value["tool_results"])
            });
            if let Some(full) = full {
                let mut line = Fields::from("Tool-result window ").value(full.items);
                if let Some(limit) = window["limit"].as_u64() {
                    line = line.separator(" / ").value(limit);
                }
                sizes.push(line.separator(" · ").bytes(full.bytes));
                let distribution = &window["full_result_sizes"];
                let mut line = Fields::from("Result sizes · median ");
                if full.items > 0
                    && let (Some(median), Some(max)) = (
                        distribution["median_bytes"].as_u64(),
                        distribution["max_bytes"].as_u64(),
                    )
                {
                    line = line
                        .bytes(median)
                        .separator(" · ")
                        .description("largest ")
                        .bytes(max);
                } else {
                    line = line
                        .metadata("—")
                        .separator(" · ")
                        .description("largest ")
                        .metadata("—");
                }
                sizes.push(line);
                if let Some(referenced) = section(&window["referenced"]).filter(|s| s.items > 0) {
                    sizes.push(
                        Fields::from("Older tool results referenced ")
                            .quantity(referenced.items)
                            .separator(" / ")
                            .bytes(referenced.bytes),
                    );
                }
                if let Some(count) = window["unavailable_items"].as_u64().filter(|n| *n > 0) {
                    sizes.push(
                        Fields::from("Older bodies kept without usable retrieval ").quantity(count),
                    );
                }
                if let Some(count) = window["fresh_overflow_items"].as_u64().filter(|n| *n > 0) {
                    sizes.push(
                        Fields::from("Fresh results beyond window ")
                            .quantity(count)
                            .metadata(" · shown at least once"),
                    );
                }
            }
            sizes
        })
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

fn run_body(value: &Value) -> Vec<Entry> {
    let body = &value["body"];
    let Some(total) = body["total_bytes"].as_u64() else { return vec![]; };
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
            let (Some(bytes), Some(items), Some(total)) =
                (s["bytes"].as_u64(), s["items"].as_u64(), s["total"].as_u64()) else { return vec![]; };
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

    let mut results = Vec::new();
    for (key, label) in [("full_results_bytes", "Full tool results"),
                         ("references_bytes", "Older tool-result references"),
                         ("unavailable_bytes", "Missing Artifact references")] {
        if let Some(n) = measure(key) && (key != "unavailable_bytes" || n > 0) {
            results.push((label, n));
        }
    }
    if !results.is_empty() {
        parts.push(Group("Tool results", results));
    }
    if let (Some(calls), Some(args)) = (measure("calls_bytes"), measure("arguments_bytes")) {
        let mut rows = vec![("Tool calls", calls), ("Tool arguments", args)];
        if let Some(bytes) = measure("call_references_bytes") {
            rows.push(("Older tool-call references", bytes));
        }
        parts.push(Group("Tool calls and arguments", rows));
    }
    for (key, label) in [
        ("assistant_messages_bytes", "Assistant messages"),
        ("summaries_bytes", "Reasoning summaries"),
        ("encrypted_bytes", "Encrypted reasoning"),
        ("reasoning_fields_bytes", "Input item metadata and framing"),
        ("continuations_bytes", "Provider continuations"), ("framing_bytes", "Run framing"),
    ] {
        if let Some(n) = measure(key) {
            parts.push(Item(label, n));
        }
    }
    let Some(mut sizes) = Sizes::grouped("Run body", total, parts) else { return vec![]; };

    let window = &value["tool_result_window"];
    if let (Some(full), Some(limit)) = (window["full"]["items"].as_u64(), window["limit"].as_u64()) {
        let median = window["full_result_sizes"]["median_bytes"].as_u64().filter(|_| full > 0);
        sizes.stat(&format!("Tool-result window {full}/{limit} median"), match median {
            Some(median) => Fields::default().bytes(median),
            None => Fields::default().metadata("—"),
        });
    }
    let mut windows = Vec::new();
    if let (Some(used), Some(limit)) = (window["full"]["bytes"].as_u64(), window["budget_bytes"].as_u64()) {
        windows.push(("  Tool-result window", Fields::default().bytes(used).separator(" / ").bytes(limit)));
    }
    let calls = &value["tool_call_window"];
    if let (Some(used), Some(limit)) = (calls["full"]["bytes"].as_u64(), calls["budget_bytes"].as_u64()) {
        windows.push(("  Tool-call window", Fields::default().bytes(used).separator(" / ").bytes(limit)));
    }
    let interactions = &value["tool_interaction_window"];
    if let (Some(recent), Some(limit), Some(all)) =
        (interactions["recent"].as_u64(), interactions["limit"].as_u64(), interactions["available"].as_u64())
    {
        windows.push(("  Tool-interaction window", Fields::default().value(recent).separator("/").value(limit)
            .separator(" · ").value(all).description(" in Run")));
    }
    for (key, label, unit) in [
        ("assistant_messages", "  Assistant-message window", " Turns"),
        ("reasoning_summaries", "  Reasoning-summary window", " items"),
        ("encrypted_reasoning", "  Encrypted-reasoning window", " items"),
    ] {
        let w = &value["windows"][key];
        if let (Some(recent), Some(limit), Some(all)) =
            (w["recent"].as_u64(), w["limit"].as_u64(), w["available"].as_u64())
        {
            windows.push((label, Fields::default().value(recent).separator("/").value(limit)
                .description(unit).separator(" · ").value(all).description(" in Run")));
        }
    }
    if !windows.is_empty() {
        sizes.heading("Windows");
        for (label, value) in windows {
            sizes.stat(label, value);
        }
    }
    for (counter, title) in [
        (&calls["fresh_overflow_items"], "+ Fresh calls beyond budget"),
        (&interactions["fresh_overflow_items"], "+ Fresh beyond interaction window"),
        (&interactions["recalled_items"], "+ Recalled beyond interaction window"),
    ] {
        if let Some(n) = counter.as_u64().filter(|n| *n > 0) {
            sizes.stat(title, Fields::default().quantity(n));
        }
    }
    if let Some(n)=value["windows"]["recalled_turns"].as_u64().filter(|n| *n>0) {
        sizes.stat("Recalled Turns",Fields::default().value(n));
    }
    let replay=&value["provider_continuation_window"];
    if let (Some(recent),Some(limit),Some(older),Some(restored))=
        (replay["recent"].as_u64(),replay["limit"].as_u64(),replay["older_available"].as_u64(),replay["restored"].as_u64()){
        sizes.stat(&format!("Provider continuation window {recent}/{limit}"), Fields::default().metadata(&format!("{older} earlier · {restored} recalled")));
    }
    if replay["byte_limited"] == true {
        if let Some(target)=replay["byte_target"].as_u64() {
            sizes.stat("+ Replay byte target",Fields::default().bytes(target));
        }
    }
    for (key,title) in [("unavailable_items",if window["budget_bytes"].is_number() {"+ Missing Artifact references"} else {"+ Older bodies kept"}),("fresh_overflow_items","+ Fresh beyond window")] {
        if let Some(count) = window[key].as_u64().filter(|n| *n>0) {
            sizes.stat(title,Fields::default().quantity(count));
        }
    }
    vec![Entry::Sizes(sizes)]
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
    fn native_run_fields_are_disjoint_and_zero_populations_are_visible() {
        let v=json!({"turn":1,"unit":"serialized_utf8_bytes","body":{"total_bytes":10,"tools_bytes":2,
            "calls_bytes":1,"arguments_bytes":1,"assistant_messages_bytes":2,"summaries_bytes":0,
            "encrypted_bytes":3,"reasoning_fields_bytes":1},
            "windows":{"reasoning_summaries":{"recent":0,"limit":32,"available":0}},
            "tool_result_window":{"budget_bytes":98304,"full":{"bytes":0,"items":0}}});
        let [Entry::Sizes(sizes)]=&run(&v,&mut None)[..] else {panic!("native breakdown")};
        let lines=sizes.lines().join("\n");
        assert!(lines.contains("Tool arguments") && lines.contains("Encrypted reasoning"));
        assert!(lines.contains("Windows\n  Tool-result window 0 B / 96.0 KiB"));
        assert!(lines.contains("Reasoning-summary window 0/32 items · 0 in Run"));
        assert!(!lines.contains("Provider continuations") && !lines.contains("Run framing"));
    }
    #[test]
    fn run_groups_keep_measurement_order_and_one_unmeasured_windows_caption() {
        let mut v = json!({
            "turn":37, "unit":"serialized_utf8_bytes",
            "body":{
                "total_bytes":920, "tools_bytes":100, "steering_bytes":10,
                "goal_scratch":{"items":3,"total":7,"bytes":40},
                "run_scratch":{"items":4,"total":4,"bytes":150,
                    "parts":{"working_notes":110,"progress_and_prospect":40}},
                "full_results_bytes":300,"references_bytes":100,"unavailable_bytes":10,
                "calls_bytes":10,"arguments_bytes":30,"call_references_bytes":20,"assistant_messages_bytes":50,
                "summaries_bytes":30,"encrypted_bytes":60,"reasoning_fields_bytes":10
            },
            "tool_result_window":{"budget_bytes":98304,"full":{"bytes":300,"items":2}},
            "tool_call_window":{"budget_bytes":65536,"full":{"bytes":40,"items":2}},
            "tool_interaction_window":{"limit":128,"recent":128,"available":137},
            "windows":{
                "assistant_messages":{"recent":2,"limit":32,"available":2},
                "reasoning_summaries":{"recent":3,"limit":3,"available":7},
                "encrypted_reasoning":{"recent":4,"limit":32,"available":4}
            }
        });
        let [Entry::Sizes(sizes)] = &run(&v, &mut None)[..] else { panic!("Run stats") };
        assert_eq!(sizes.lines(), [
            "Run body 920 B", "Tool definitions 100 B", "Steering 10 B",
            "Goal Scratch index 3/7 40 B", "Run Scratch 4/4 150 B",
            "  Working notes 110 B", "  Progress and Prospect 40 B",
            "Tool results 410 B", "  Full tool results 300 B", "  Older tool-result references 100 B",
            "  Missing Artifact references 10 B",
            "Tool calls and arguments 60 B", "  Tool calls 10 B", "  Tool arguments 30 B",
            "  Older tool-call references 20 B",
            "Assistant messages 50 B", "Reasoning summaries 30 B", "Encrypted reasoning 60 B",
            "Input item metadata and framing 10 B",
            "Windows", "  Tool-result window 300 B / 96.0 KiB",
            "  Tool-call window 40 B / 64.0 KiB", "  Tool-interaction window 128/128 · 137 in Run",
            "  Assistant-message window 2/32 Turns · 2 in Run",
            "  Reasoning-summary window 3/3 items · 7 in Run",
            "  Encrypted-reasoning window 4/32 items · 4 in Run",
        ]);
        let options = presentation::Options::default();
        let output = sizes.render("[run 37]", &options, 8, 80).plain();
        assert!(output.contains("│ Windows\n│   Tool-result window"), "{output}");
        assert!(sizes.fields().0.contains(&(Role::Label, "Tool results".into())));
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
    fn complete_run_breakdown_repeats_all_parts_and_keeps_statistics_separate() {
        let mut value=json!({"turn":2,"unit":"serialized_utf8_bytes",
            "body":{"total_bytes":1000,"tools_bytes":100,"steering_bytes":100,
                "full_results_bytes":500,"references_bytes":100,"continuations_bytes":150,"framing_bytes":50},
            "provider_continuation_window":{"limit":32,"recent":3,"older_available":8,"restored":1},
            "tool_result_window":{"limit":32,"full":{"items":12},
                "full_result_sizes":{"median_bytes":40,"max_bytes":100},
                "unavailable_items":2,"fresh_overflow_items":1}});
        for _ in 0..2 {
            let entries=run(&value,&mut None);
            let [Entry::Sizes(sizes)] = &entries[..] else {panic!("breakdown");};
            assert_eq!(sizes.lines(),["Run body 1000 B","Tool definitions 100 B","Steering 100 B",
                "Tool results 600 B","  Full tool results 500 B","  Older tool-result references 100 B","Provider continuations 150 B",
                "Run framing 50 B","Tool-result window 12/32 median 40 B",
                "Provider continuation window 3/32 8 earlier · 1 recalled",
                "+ Older bodies kept 2","+ Fresh beyond window 1"]);
        }
        value["body"]["total_bytes"]=json!(999);
        assert!(run(&value,&mut None).is_empty());
    }
    #[test]
    fn scratch_rows_count_the_entries_and_reconcile_the_run_body() {
        let value=json!({"turn":1,"unit":"serialized_utf8_bytes","body":{"total_bytes":85,"tools_bytes":8,
            "steering_bytes":1,"full_results_bytes":2,"references_bytes":3,"continuations_bytes":4,"framing_bytes":7,
            "goal_scratch":{"items":2,"total":80,"bytes":28},"run_scratch":{"items":1,"total":1,"bytes":32}}});
        let entries=run(&value,&mut None);
        let [Entry::Sizes(sizes)]=entries.as_slice() else {panic!("scratch Run breakdown missing")};
        let lines=sizes.lines().join("\n");
        assert!(lines.contains("Run body 85 B"));
        assert!(lines.contains("Goal Scratch index 2/80 28 B"));
        assert!(lines.contains("Run Scratch 1/1 32 B"));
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
    #[test]
    fn result_window_displays_actual_full_and_reference_sizes_without_double_counting() {
        let value = json!({"turn":40,"unit":"serialized_utf8_bytes","context_bytes":409600,
            "tool_results":{"items":39,"bytes":102400},
            "tool_result_window":{"limit":32,"full":{"items":32,"bytes":98304},"full_result_sizes":{"median_bytes":1024,"max_bytes":24576},
                "referenced":{"items":7,"bytes":4096},"unavailable_items":0,"fresh_overflow_items":0}});
        let entries = run(&value, &mut None);
        let [Entry::Sizes(sizes)] = &entries[..] else {
            panic!("sizes")
        };
        let text = sizes.fields().plain();
        assert!(!text.contains("context entries"));
        assert!(text.contains("Tool-result window 32 / 32 · 96.0 KiB"));
        assert!(text.contains("Older tool results referenced 7 / 4.0 KiB"));
        assert!(!text.contains("39 /"));
        assert!(text.contains("Result sizes · median 1.0 KiB · largest 24.0 KiB"));
    }
    #[test]
    fn window_occupancy_preserves_empty_partial_and_overflow_counts() {
        for count in [0, 12, 35] {
            let mut value = json!({"turn":1,"unit":"serialized_utf8_bytes","context_bytes":100,
                "tool_result_window":{"limit":32,"full":{"items":count,"bytes":0},
                "referenced":{"items":0,"bytes":0}}});
            let entries = run(&value, &mut None);
            let [Entry::Sizes(sizes)] = &entries[..] else {
                panic!("sizes")
            };
            let text = sizes.fields().plain();
            assert!(text.contains(&format!("Tool-result window {count} / 32 · 0 B")));
            assert!(text.contains("Result sizes · median — · largest —"));
            value["tool_result_window"]["full_result_sizes"] =
                json!({"median_bytes":0,"max_bytes":0});
            let entries = run(&value, &mut None);
            let [Entry::Sizes(sizes)] = &entries[..] else {
                panic!("sizes")
            };
            let text = sizes.fields().plain();
            if count > 0 {
                assert!(text.contains("Result sizes · median 0 B · largest 0 B"));
            } else {
                assert!(text.contains("Result sizes · median — · largest —"));
            }
        }
    }
}
