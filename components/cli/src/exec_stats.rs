//! Latest selected activity's observed shell use; no State/evidence reads.
mod shell;
mod view;
pub mod store;

use protocol::{TraceId, output::{Kind, Record}};
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
pub struct ExecStats {
    trace: Option<TraceId>,
    reattached: bool,
    seen: HashSet<(String, String)>,
    submissions: u64,
    missing: u64,
    parse_errors: u64,
    profile: shell::Profile,
}
impl ExecStats {
    pub fn select(&mut self, trace: TraceId, reattached: bool) {
        if self.trace == Some(trace) { return; }
        *self = Self { trace: Some(trace), reattached, ..Default::default() };
    }

    pub fn record(&mut self, record: &Record) {
        if self.trace != Some(record.trace_id) || record.component != "mrc-tool-exec"
            || record.kind != Kind::Data || record.surface != "shell.execution" { return; }
        let Some(value) = record.values.get("") else { return; };
        if value["event"] != "launch_attempted" { return; }
        // Scope identity to its producer instance, not script text or delivery time.
        let Some(request) = value["request_id"].as_str().filter(|s| !s.is_empty()) else {
            self.missing += 1;
            return;
        };
        if !self.seen.insert((record.instance_id.clone(), request.into())) { return; }
        self.submissions += 1;
        let Some(command) = value["command"].as_str() else {
            self.missing += 1;
            return;
        };
        let Some(profile) = shell::profile(command) else {
            self.parse_errors += 1;
            return;
        };
        for (name, count) in profile.commands {
            *self.profile.commands.entry(name).or_default() += count;
        }
        self.profile.unresolved += profile.unresolved;
        self.profile.functions += profile.functions;
        self.profile.heredocs += profile.heredocs;
    }

    pub fn snapshot(&self) -> protocol::interfaces::cli::ExecSnapshot {
        use protocol::interfaces::cli::{ExecSnapshot, ExecCounts};
        ExecSnapshot { trace_id:self.trace, reattached:self.reattached, observation_complete:false,
            counts:ExecCounts { submissions:self.submissions, missing:self.missing, parse_errors:self.parse_errors,
                unresolved:self.profile.unresolved, functions:self.profile.functions, heredocs:self.profile.heredocs,
                commands:self.profile.commands.clone() } }
    }
    pub fn render(&self, theme: &presentation::theme::Theme, columns: usize, active: bool) -> presentation::content::Content {
        view::render(self, theme, columns, active)
    }
}

fn ranked(counts: &BTreeMap<String, u64>) -> Vec<(&str, u64)> {
    let mut rows: Vec<_> = counts.iter().map(|(name, count)| (name.as_str(), *count)).collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn trace() -> TraceId { crate::client::trace() }
    fn record(trace: TraceId, request: &str, command: &str) -> Record {
        serde_json::from_value(json!({"protocol":"mrc-output","version":2,"trace_id":trace,
            "timestamp_ms":1,"target_id":"cli.progress","component":"mrc-tool-exec","instance_id":"exec-1",
            "kind":"data","surface":"shell.execution","values":{"":{"event":"launch_attempted",
            "request_id":request,"command":command,"cwd":"/tmp","shell":"/bin/sh"}}})).unwrap()
    }
    #[test]
    fn counts_only_selected_shell_launches_and_deduplicates() {
        let id = trace(); let mut stats = ExecStats::default(); stats.select(id, false);
        let r = record(id, "one", "git status; git diff | head -80");
        stats.record(&r); stats.record(&r);
        stats.record(&record(trace(), "other", "cargo test"));
        let mut wrong = record(id, "wrong", "cargo test"); wrong.component = "mrc-execute".into(); stats.record(&wrong);
        wrong.component = "mrc-tool-exec".into(); wrong.values.get_mut("").unwrap()["event"] = json!("completed"); stats.record(&wrong);
        assert_eq!(stats.submissions, 1);
        assert_eq!(ranked(&stats.profile.commands), [("git", 2), ("head", 1)]);
        stats.record(&record(id, "two", "git diff"));
        stats.select(id, true); // Same-run recovery must preserve the aggregate.
        assert_eq!(stats.submissions, 2);
        stats.select(trace(), false);
        assert_eq!(stats.submissions, 0); assert!(stats.profile.commands.is_empty());
        stats.record(&r); assert_eq!(stats.submissions, 0);
    }
    #[test]
    fn repeated_text_is_counted_and_failures_are_visible() {
        let id = trace(); let mut stats = ExecStats::default(); stats.select(id, false);
        stats.record(&record(id, "a", "git status")); stats.record(&record(id, "b", "git status"));
        stats.record(&record(id, "c", "echo 'broken"));
        let mut missing = record(id, "d", "hidden"); missing.values.get_mut("").unwrap().as_object_mut().unwrap().remove("command"); stats.record(&missing);
        assert_eq!(stats.profile.commands["git"], 2); assert_eq!(stats.parse_errors, 1); assert_eq!(stats.missing, 1);
    }
    #[test]
    fn ranking_ties_are_alphabetical() {
        let counts = BTreeMap::from([("git".into(), 2), ("cargo".into(), 2), ("sed".into(), 1)]);
        assert_eq!(ranked(&counts), [("cargo", 2), ("git", 2), ("sed", 1)]);
    }
}
