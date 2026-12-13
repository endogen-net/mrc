//! Bounded tool dispatch previews and authoritative shell outcomes.
use super::{Entry, Fields};
use serde_json::Value;
pub(super) fn call(value: &Value) -> Vec<Entry> {
    let Some(name) = value["name"].as_str() else {
        return vec![];
    };
    let operation=name.strip_prefix("wizard_").or_else(||name.strip_prefix("mrc_")).unwrap_or(name);
    let reference_key=match operation {
        "artifact_retrieve"=>Some("artifact_id"),
        "state_interaction_calls"|"state_interaction_get"|"state_interaction_inspect"|"state_interaction_read"=>Some("interaction_id"),
        _=>None,
    };
    let line = match value["event"].as_str() {
        Some("dispatched") => {
            let mut line = Fields::from("Dispatch ").value(name);
            if let Some(key)=reference_key && let Some(id)=value["arguments"][key].as_str() {
                line=line.separator(" · ").value(&id.chars().take(128).collect::<String>());
            }
            // Only explicitly understood fields; never a generic argument dump.
            if operation == "git_apply" {
                if let Some(mode @ ("check" | "apply")) = value["arguments"]["mode"].as_str() {
                    line = line.separator(" · ").value(mode);
                }
                if let Some(path) = value["arguments"]["patch_path"].as_str() {
                    line = line.separator(" · ").path(path);
                }
            }
            if matches!(
                name,
                "read" | "read_tail" | "file_info" | "list_dir" | "search_text" | "find_files" | "edit" | "write"
                    | "code_outline" | "code_read_item" | "code_find_declarations"
            ) && let Some(path) = value["arguments"]["path"].as_str()
            {
                line = line.separator(" · ").path(path);
            }

            // Multi-path search/navigation tools use the same path role, with a bounded preview.
            if matches!(name, "search_text" | "code_find_declarations")
                && value["arguments"]["path"].as_str().is_none()
                && let Some(paths) = value["arguments"]["paths"].as_array()
            {
                for path in paths.iter().take(3).filter_map(Value::as_str) {
                    line = line.separator(" · ").path(path);
                }
                if paths.len() > 3 {
                    line = line.separator(" · ").description(&format!("+{} paths", paths.len() - 3));
                }
            }

            if operation.starts_with("goal_scratch_") || operation.starts_with("run_scratch_") || operation=="run_progress_update" {
                let arguments=&value["arguments"];
                for field in ["id","revision","expected_revision","pad_revision","turn"] {
                    if let Some(n)=arguments[field].as_u64() {
                        line=line.separator(" · ").description(field).description(" ").value(n);
                    }
                }
                for field in ["title","summary","body","query","progress","prospect"] {
                    if let Some(text)=arguments[field].as_str() {
                        if operation=="run_progress_update" {
                            line=line.separator(" · ").description(field);
                            if text.is_empty(){line=line.description(" cleared");continue;}
                            line=line.description(" ");
                        } else {
                            if text.is_empty(){continue;}
                            line=line.separator(" · ");
                        }
                        let mut chars=text.chars();
                        let mut preview:String=chars.by_ref().take(120).map(|c|if c.is_whitespace() || c.is_control(){' '}else{c}).collect();
                        if chars.next().is_some(){preview.push('…');}
                        line=line.description(&preview);
                    }
                }
            }
            if operation == "compare" {
                for key in ["left","right"] {
                    let operand = &value["arguments"][key];
                    if let (Some(pad),Some(id))=(operand["scratch"]["pad"].as_str(),operand["scratch"]["id"].as_u64()) {
                        if matches!(pad,"run"|"goal") {
                            line=line.separator(" · ").description(pad).description(" #").value(id);
                            if let Some(rev)=operand["scratch"]["revision"].as_u64(){line=line.description(" rev ").value(rev);}
                        }
                    } else if operand.get("artifact").is_some() {line=line.separator(" · ").description("Artifact range");}
                    else if operand.get("text").is_some() {line=line.separator(" · ").description("text");}
                }
            }
            // Preview complete shell commands only. Interactive keystrokes and
            // literal input stay out of dispatch previews.
            if name=="terminal_write" && value["arguments"]["command"].is_string() {
                return exec_dispatch(line, &value["arguments"]);
            }
            if name == "exec" {
                return exec_dispatch(line, &value["arguments"]);
            }
            line
        }
        Some("completed") => {
            let Some(status) = value["status"].as_str() else {
                return vec![];
            };
            let uncertain = value["effects_uncertain"].as_bool() == Some(true);
            let unsettled = value["process_settled"].as_bool() == Some(false);
            if status == "completed" && !uncertain && !unsettled {
                if reference_key.is_some(){return vec![Entry::Status(Fields::from("Reference tool replied · ").value(name))];}
                return vec![];
            }
            let mut line = Fields::from("Tool ")
                .value(name)
                .separator(" · ")
                .description(status);
            if unsettled {
                line = line.separator(" · ").description("process not settled");
            }
            if uncertain {
                line = line.separator(" · ").description("effects uncertain");
            }
            line
        }
        _ => return vec![],
    };
    vec![if value["event"] == "dispatched" {
        Entry::Status(line)
    } else {
        Entry::Problem(line)
    }]
}
// A text preview, not a shell parser or a claim about which branches execute.
// Bound before rendering; terminal sanitation/wrapping stays in the shared renderer.
fn exec_dispatch(mut line: Fields, arguments: &Value) -> Vec<Entry> {
    let mut rows = Vec::new();
    if let Some(command) = arguments["command"].as_str() {
        const PREVIEW_CHARS: usize = 120;
        let mut chars = command.chars().peekable();
        let mut preview = String::new();
        for _ in 0..PREVIEW_CHARS {
            let Some(ch) = chars.next() else {
                break;
            };
            if ch == '\n' || ch == '\r' {
                break;
            }
            preview.push(ch);
        }
        let shortened = chars.peek().is_some();
        if shortened {
            preview.push('…');
        }
        let lines = command.lines().count();
        if lines > 1 || shortened {
            line = line.separator(" · ").description("shell script · ")
                .value(lines).description(if lines == 1 { " line · " } else { " lines · " })
                .bytes(command.len() as u64);
            rows.push(line);
            rows.push(Fields::from("Preview: ").value(preview));
        } else {
            rows.push(line.separator(" · ").value(preview));
        }
    } else {
        rows.push(line);
    }
    // This is the supplied cwd, not a directory guessed from an embedded cd.
    if let Some(cwd) = arguments["cwd"].as_str() {
        rows.push(Fields::from("Working directory ").path(cwd));
    }
    vec![Entry::Status(Fields::joined(&rows))]
}

pub(super) fn shell(value: &Value) -> Vec<Entry> {
    let mut successful = false;
    let mut command_result = false;
    let line = match value["event"].as_str() {
        Some("launch_failed") => Fields::from("Shell launch failed"),
        Some("completed") => {
            let Some(status) = value["status"].as_str() else {
                return vec![];
            };
            let exit = value["exit_code"].as_i64();
            let uncertain = value["effects_uncertain"].as_bool() == Some(true);
            let unsettled = value["process_settled"].as_bool() == Some(false);
            successful = status == "completed" && exit == Some(0) && !uncertain && !unsettled;
            command_result = status == "completed" && exit.is_some_and(|code| code != 0)
                && value["process_settled"].as_bool() == Some(true) && !uncertain;
            let elapsed = value["elapsed_ms"].as_u64()
                .filter(|_| value["process_settled"].as_bool() == Some(true));
            if successful && elapsed.is_none() {
                return vec![];
            }
            let mut line = Fields::from("Shell ").description(if successful { "finished" } else { status });
            if let Some(ms) = elapsed {
                line = line.separator(" · ").value(format!("{:.1}", ms as f64 / 1000.0)).unit("s");
            }
            if let Some(exit) = exit.filter(|_| !successful) {
                line = line.separator(" · ").description("exit ").value(exit);
            }
            if let Some(signal) = value["signal"].as_i64() {
                line = line.separator(" · ").description("signal ").value(signal);
            }
            if let Some(error) = value["error"].as_str() {
                line = line.separator(" · ").description(error);
            }
            if unsettled {
                line = line.separator(" · ").description("process not settled");
            }
            if uncertain {
                line = line.separator(" · ").description("effects uncertain");
            }
            line
        }
        _ => return vec![],
    };
    vec![if successful { Entry::Status(line) }
        else if command_result { Entry::CommandResult(line) }
        else { Entry::Problem(line) }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn dispatch_identifies_the_tool_without_dumping_arguments() {
        let entries = call(
            &json!({"event":"dispatched","name":"read","arguments":{"path":"src/main.rs","secret":"hidden"}}),
        );
        let [Entry::Status(line)] = &entries[..] else {
            panic!("dispatch")
        };
        assert_eq!(line.plain(), "Dispatch read · src/main.rs");
        assert!(
            line.0
                .iter()
                .any(|(role, text)| *role == presentation::model::Role::Path
                    && text == "src/main.rs")
        );
        let entries = call(
            &json!({"event":"dispatched","name":"exec","arguments":{"command":"secret command","cwd":"/tmp"}}),
        );
        let [Entry::Status(line)] = &entries[..] else {
            panic!("dispatch")
        };
        assert_eq!(line.plain(), "Dispatch exec · secret command\nWorking directory /tmp");
    }
    #[test]
    fn terminal_preview_distinguishes_commands_from_literal_input() {
        for (arguments, expected) in [
            (json!({"command":"make check"}), "Dispatch terminal_write · make check"),
            (json!({"text":"not a preview"}), "Dispatch terminal_write"),
            (json!({"key":"Enter"}), "Dispatch terminal_write"),
        ] {
            let entries=call(&json!({"event":"dispatched","name":"terminal_write","arguments":arguments}));
            let [Entry::Status(line)]=&entries[..] else { panic!("dispatch") };
            assert_eq!(line.plain(),expected);
        }
    }
    #[test]
    fn progress_preview_shows_only_supplied_fields() {
        let entries = call(&json!({"event":"dispatched","name":"run_progress_update",
            "arguments":{"progress":"Receiver\nchecked","prospect":""}}));
        let [Entry::Status(line)] = &entries[..] else { panic!("dispatch") };
        assert_eq!(line.plain(),"Dispatch run_progress_update · progress Receiver checked · prospect cleared");
        let entries = call(&json!({"event":"dispatched","name":"run_progress_update",
            "arguments":{"prospect":"Next"}}));
        let [Entry::Status(line)] = &entries[..] else { panic!("dispatch") };
        assert_eq!(line.plain(),"Dispatch run_progress_update · prospect Next");
    }
    #[test]
    fn git_patch_dispatch_identifies_the_requested_operation() {
        for mode in ["check", "apply"] {
            let entries = call(&json!({"event":"dispatched","name":"git_apply","arguments":{
                "mode":mode,"patch_path":"/tmp/update.patch","expected_sha256":"hidden"}}));
            let [Entry::Status(line)] = &entries[..] else { panic!("dispatch") };
            assert_eq!(line.plain(),format!("Dispatch git_apply · {mode} · /tmp/update.patch"));
        }
        let entries = call(&json!({"event":"dispatched","name":"git_apply",
            "arguments":{"mode":"invalid","secret":"hidden"}}));
        let [Entry::Status(line)] = &entries[..] else { panic!("dispatch") };
        assert_eq!(line.plain(),"Dispatch git_apply");
    }
    #[test]
    fn related_file_tools_identify_paths_consistently() {
        for name in ["read", "read_tail", "file_info", "list_dir", "find_files", "search_text",
            "edit", "write", "code_outline", "code_read_item"] {
            let entries=call(&json!({"event":"dispatched","name":name,
                "arguments":{"path":"src/main.rs","secret":"hidden"}}));
            let [Entry::Status(line)] = &entries[..] else {panic!("dispatch")};
            assert_eq!(line.plain(),format!("Dispatch {name} · src/main.rs"));
        }
        for name in ["search_text","code_find_declarations"] {
            let entries=call(&json!({"event":"dispatched","name":name,
                "arguments":{"paths":["a","b","c","d"],"secret":"hidden"}}));
            let [Entry::Status(line)] = &entries[..] else {panic!("dispatch")};
            assert_eq!(line.plain(),format!("Dispatch {name} · a · b · c · +1 paths"));
        }
        let entries=call(&json!({"event":"dispatched","name":"unknown",
            "arguments":{"path":"hidden"}}));
        let [Entry::Status(line)] = &entries[..] else {panic!("dispatch")};
        assert_eq!(line.plain(),"Dispatch unknown");
    }
    #[test]
    fn script_preview_is_bounded_unicode_safe_and_does_not_dump_later_lines() {
        for command in ["echo hi\necho hidden".to_owned(), "界".repeat(121)] {
            let entries = call(&json!({"event":"dispatched","name":"exec","arguments":{
                "command":command,"cwd":"/tmp","environment":{"secret":"hidden"}}}));
            let [Entry::Status(line)] = &entries[..] else { panic!("dispatch") };
            let text = line.plain();
            assert!(text.contains("shell script · "));
            assert!(text.contains("line · ") || text.contains("lines · "));
            assert!(text.contains('…'));
            assert!(!text.contains("hidden"));
            assert!(text.contains("Working directory /tmp"));
            let preview = text.lines().nth(1).unwrap().strip_prefix("Preview: ").unwrap();
            assert!(preview.chars().count() <= 121);
            let content = line.render("[execute]", &presentation::Options::default(), 9, 47);
            assert!(content.plain().contains("Preview:"));
        }
    }

    #[test]
    fn shell_timing_uses_owner_duration_only_after_settlement() {
        let base = json!({"event":"completed","status":"completed","exit_code":0,
            "process_settled":true,"effects_uncertain":false,"elapsed_ms":2400});
        let entries = shell(&base);
        let [Entry::Status(line)] = &entries[..] else { panic!("timed success") };
        assert_eq!(line.plain(), "Shell finished · 2.4s");
        for (status, error) in [("completed", Value::Null), ("limit", json!("timeout")), ("cancelled", json!("cancelled"))] {
            let mut value = base.clone();
            value["status"] = json!(status);
            value["error"] = error;
            value["exit_code"] = json!(101);
            let entries = shell(&value);
            let line = match &entries[..] {
                [Entry::CommandResult(line)] if status == "completed" => line,
                [Entry::Problem(line)] if status != "completed" => line,
                _ => panic!("command result versus execution problem"),
            };
            assert!(line.plain().contains("2.4s"));
            value["process_settled"] = json!(false);
            let entries = shell(&value);
            let [Entry::Problem(line)] = &entries[..] else { panic!("unsettled") };
            assert!(!line.plain().contains("2.4s"));
        }
    }

    #[test]
    fn completed_exchange_is_not_domain_success_and_uncertainty_stays_visible() {
        assert!(call(&json!({"event":"completed","name":"read","status":"completed","process_settled":true,"effects_uncertain":false})).is_empty());
        let entries = call(
            &json!({"event":"completed","name":"read","status":"failed","process_settled":false,"effects_uncertain":true}),
        );
        let [Entry::Problem(line)] = &entries[..] else {
            panic!("problem")
        };
        assert_eq!(
            line.plain(),
            "Tool read · failed · process not settled · effects uncertain"
        );
    }
    #[test]
    fn shell_is_quiet_for_normal_launch_and_exit_but_reports_exceptional_outcomes() {
        for value in [
            json!({"event":"launch_attempted","command":"hidden"}),
            json!({"event":"started"}),
            json!({"event":"completed","status":"completed","exit_code":0,"process_settled":true,"effects_uncertain":false}),
        ] {
            assert!(shell(&value).is_empty());
        }
        let entries = shell(
            &json!({"event":"completed","status":"completed","exit_code":7,"process_settled":true,"effects_uncertain":false}),
        );
        let [Entry::CommandResult(line)] = &entries[..] else {
            panic!("exit 7")
        };
        assert_eq!(line.plain(), "Shell completed · exit 7");
    }
    #[test]
    fn nonzero_result_requires_explicit_certain_settlement() {
        let base = json!({"event":"completed","status":"completed","exit_code":101,
            "process_settled":true,"effects_uncertain":false,"elapsed_ms":16500});
        let entries = shell(&base);
        let [Entry::CommandResult(line)] = &entries[..] else { panic!("ordinary exit") };
        assert_eq!(line.plain(), "Shell completed · 16.5s · exit 101");
        for field in ["process_settled", "effects_uncertain"] {
            let mut value = base.clone();
            value[field] = json!(field == "effects_uncertain");
            assert!(matches!(&shell(&value)[..], [Entry::Problem(_)]));
        }
        let mut value = base;
        value.as_object_mut().unwrap().remove("process_settled");
        assert!(matches!(&shell(&value)[..], [Entry::Problem(_)]));
        assert!(matches!(&shell(&json!({"event":"launch_failed"}))[..], [Entry::Problem(_)]));
    }
}
