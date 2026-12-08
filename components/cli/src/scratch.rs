//! Read current working notes through their owners. A Run selects its own executor.
//! The Goal owner can be reached through the environment Gate even while idle.
use crate::{attachment, client, component, failure::Failure, input::safe, live::Commands, runtime};
use protocol::interfaces::cli::ScratchScope;
use serde_json::{Value, json};
use std::fmt::Write;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

pub struct Target {
    pub host: Option<PathBuf>,
    pub session: Option<String>,
    pub goal: String,
    pub gate: Result<PathBuf, Failure>,
}

fn invalid() -> Failure {
    Failure::new("dependency_response_invalid", false)
}

fn section(result: Result<Value, Failure>) -> Value {
    result.unwrap_or_else(|error| {
        error.observation();
        json!({"status":"unavailable","code":error.code,"causes":error.causes})
    })
}

impl Target {
    async fn run(&self) -> Result<Value, Failure> {
        let Some(session) = &self.session else { return Ok(json!({"status":"idle"})); };
        let host = self.host.as_ref().ok_or_else(|| Failure::new("control_transport_failed", false))?;
        let id = match attachment::discover(host, session).await? {
            attachment::Attachment::Idle | attachment::Attachment::Between { .. } =>
                return Ok(json!({"status":"idle"})),
            attachment::Attachment::Ambiguous { invocation_ids } =>
                return Ok(json!({"status":"ambiguous","invocation_ids":invocation_ids})),
            attachment::Attachment::Selected { activity, .. } => activity.invocation_id,
        };
        let commands = Commands::discover_host(host, id).await?;
        if commands.component() != "run" { return Err(invalid()); }
        let mut view = commands.query("scratch", json!({})).await?;
        view["invocation_id"] = json!(id);
        Ok(view)
    }

    async fn goal_page(&self, before: Option<i64>) -> Result<Value, Failure> {
        let gate = self.gate.as_ref().map_err(|error|
            Failure::new(&error.code, false).context("resource","gate.socket_path"))?;
        let mut input = json!({});
        if let Some(cursor) = before { input["before"] = json!(cursor); }
        let request = json!({"protocol":"mrc-component","version":1,"trace_id":client::trace(),
            "operation":"goal_scratch_list","input":input,"config":{
                "scratch":{"kind":"goal","goal_id":self.goal},
                "goal_scratch_gate":{"socket_path":gate,"adapter_binary":runtime::executable("mrc-runtime-invoke")?}
            }});
        let endpoint = runtime::endpoint("mrc-goal-scratch")?;
        let mut page = component::call_command_cancellable(&endpoint,"mrc-goal-scratch",request,
            (1_048_576,1_048_576),None,&CancellationToken::new()).await?;
        let entries = page["entries"].as_array().ok_or_else(invalid)?;
        let total = page["total"].as_u64().ok_or_else(invalid)?;
        if entries.len() > 16 || total < entries.len() as u64 ||
            entries.iter().any(|e| e["id"].as_i64().is_none() || !e["title"].is_string() || !e["summary"].is_string()) {
            return Err(invalid());
        }
        match page.get("next_cursor") {
            Some(Value::Null) => (),
            Some(n) if n.as_i64().is_some_and(|c| c>0 && before.is_none_or(|b| c<b)) && !entries.is_empty() => (),
            _ => return Err(invalid()),
        }
        page["status"] = json!("ready");
        Ok(page)
    }

    pub async fn page(&self, scope: ScratchScope, before: Option<i64>) -> Value {
        let mut view = json!({"goal_id":self.goal});
        match scope {
            ScratchScope::Run => view["run"] = section(self.run().await),
            ScratchScope::Goal => view["goal"] = section(self.goal_page(before).await),
            ScratchScope::Both => {
                let (run, goal) = tokio::join!(self.run(), self.goal_page(None));
                view["run"] = section(run);
                view["goal"] = section(goal);
            }
        }
        view
    }

    pub async fn display(&self, name:&str, scope: ScratchScope, before: Option<i64>) -> String {
        let view = self.page(scope,before).await;
        let mut out = format!("Scratch · {}\n",safe(name));
        if let Some(run) = view.get("run") { render_section(&mut out,"Run",run,true); }
        if let Some(goal) = view.get("goal") {
            render_section(&mut out,"Goal",goal,true);
            let mut cursor = goal["next_cursor"].as_i64();
            while let Some(before) = cursor {
                let page = section(self.goal_page(Some(before)).await);
                render_section(&mut out,"Goal",&page,false);
                cursor = page["next_cursor"].as_i64();
            }
        }
        out
    }
}

fn text(field: &Value) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    if let Some(plain) = field.as_str() { return safe(plain); }
    field["utf8_base64"].as_str().and_then(|s| STANDARD.decode(s).ok())
        .and_then(|b|String::from_utf8(b).ok()).map(|s|safe(&s))
        .unwrap_or_else(||"[unreadable text]".to_owned())
}

fn render_section(out: &mut String, name: &str, part: &Value, heading: bool) {
    if heading {
        let _ = write!(out,"{name} Scratch");
        if let Some(id) = part["invocation_id"].as_str() { let _ = write!(out," · {}",safe(id)); }
        out.push('\n');
    }
    let status = part["status"].as_str().unwrap_or("unavailable");
    if status != "ready" {
        let message = match status {
            "idle" => "No active Run.",
            "ambiguous" => "Several Runs are active.",
            "unconfigured" => "Run Scratch is not configured for this Run.",
            "finishing" => "The Run is finishing its answer.",
            "starting" => "The Run is discovering its tools.",
            _ => "Read unavailable.",
        };
        let _ = write!(out,"  {message}");
        if let Some(code)=part["code"].as_str() { let _=write!(out," ({})",safe(code)); }
        out.push('\n');
        return;
    }
    let Some(entries) = part["entries"].as_array() else { return; };
    if entries.is_empty() && heading { out.push_str("  No current entries.\n"); }
    for entry in entries {
        let _ = write!(out,"  #{}  {}",entry["id"],text(&entry["title"]));
        if name=="Run" && let Some(created)=entry["created_turn"].as_i64() {
            let _ = write!(out," · Turn {created}");
            if let Some(changed)=entry["turn"].as_i64().filter(|n|*n!=created) {
                let _ = write!(out," · revised Turn {changed}");
            }
        }
        out.push('\n');
        if entry["kind"]=="progress" {
            for (key,label) in [("progress","Progress"),("prospect","Prospect")] {
                let value = text(&entry[key]);
                if !value.is_empty() { let _ = writeln!(out,"    {label}: {value}"); }
            }
        } else {
            for key in ["summary","body"] {
                if let Some(value) = entry.get(key) {
                    let value = text(value);
                    if !value.is_empty() { let _ = writeln!(out,"    {value}"); }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_escaped_notes_and_progress_render_in_full() {
        let body = "\u{1b}".repeat(16_000);
        let view = protocol::interfaces::scratch::fit_run_view(json!({
            "status":"ready","entries":[
                {"id":1,"title":"evidence","body":body},
                {"id":2,"title":"Progress","kind":"progress","progress":body,"prospect":"Next line\nwith detail"}
            ]}));
        assert!(view["entries"][0]["body"].is_object());
        let mut out = String::new();
        render_section(&mut out,"Run",&view,true);
        assert!(out.contains("Next line\nwith detail"));
        assert!(!out.contains('\u{1b}'));
        assert_eq!(out.matches(safe(&body).as_str()).count(),2);
    }
    #[tokio::test]
    async fn idle_goal_can_report_a_separate_owner_failure() {
        let target=Target {host:None,session:None,goal:"example".into(),gate:Err(Failure::new("not_found",false))};
        let both=target.page(ScratchScope::Both,None).await;
        assert_eq!(both["run"]["status"],"idle");
        assert_eq!(both["goal"]["status"],"unavailable");
        assert!(both["goal"].get("entries").is_none());
    }
    #[test]
    fn idle_and_empty_have_distinct_messages() {
        let mut out = String::new();
        render_section(&mut out,"Run",&json!({"status":"idle"}),true);
        render_section(&mut out,"Goal",&json!({"status":"ready","entries":[]}),true);
        assert!(out.contains("No active Run."));
        assert!(out.contains("No current entries."));
    }
}
