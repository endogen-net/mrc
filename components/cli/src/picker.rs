//! mrc-bubblepicker is only a target picker. It returns an ID from the supplied candidates;
//! it never reads Goal storage or performs a switch.
use protocol::interfaces::goal::Goal;
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn native(phase:&str,error:&std::io::Error){let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(None,None,Some("pick_goal".into()));let mut facts=mrc_reporting::io_facts(error);facts.insert("phase".into(),serde_json::json!(phase));facts.insert("executable".into(),serde_json::json!("mrc-bubblepicker"));let _=context.error("picker_boundary_failed","Interactive picker boundary failed",facts,None,false);}

fn label(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
fn from_goals(goals:&[Goal])->Vec<protocol::interfaces::cli::PickerCandidate>{
    goals.iter().filter(|g|g.active).map(|g|protocol::interfaces::cli::PickerCandidate{id:g.id.clone(),label:g.definition.name.clone()}).collect()
}
pub fn environments(registry: &mrc_entry_config::collection::Collection) -> Vec<protocol::interfaces::cli::PickerCandidate> {
    registry.runtimes.keys().map(|name| protocol::interfaces::cli::PickerCandidate {
        id: name.clone(), label: name.clone(),
    }).collect()
}
#[cfg(test)]
fn candidates(goals:&[Goal])->Result<String,String>{candidate_rows(&from_goals(goals))}
fn candidate_rows(goals: &[protocol::interfaces::cli::PickerCandidate]) -> Result<String, String> {
    if goals.is_empty(){return Ok(String::new());}
    protocol::interfaces::cli::validate_candidates(goals).map_err(|e|e.to_string())?;
    let mut rows = String::new();
    for goal in goals {
        let name = &goal.label;
        let node = name.rsplit('/').next().unwrap_or(name);
        rows.push_str(&format!("{}\t{}\t{}\n", goal.id, label(name), label(node)));
    }
    Ok(rows)
}
#[cfg(test)]
fn selection(output:&str,goals:&[Goal])->Result<String,String>{candidate_selection(output,&from_goals(goals))}
fn candidate_selection(output: &str, goals: &[protocol::interfaces::cli::PickerCandidate]) -> Result<String, String> {
    let id = output.strip_suffix('\n').unwrap_or(output);
    goals.iter().find(|goal| goal.id == id)
        .map(|goal| goal.id.clone())
        .ok_or_else(|| "Invalid picker selection.".into())
}

async fn cancel_picker(child: &mut tokio::process::Child) -> Result<Option<String>, String> {
    // Let mrc-bubblepicker leave its alternate screen and restore termios. SIGKILL
    // cannot run its terminal cleanup. Bound cleanup, not interactive use.
    if let Some(id) = child.id() {
        match nix::sys::signal::kill(nix::unistd::Pid::from_raw(id as i32), nix::sys::signal::Signal::SIGTERM) {
            Ok(()) | Err(nix::errno::Errno::ESRCH) => {},
            Err(error) => {native("signal",&std::io::Error::from_raw_os_error(error as i32));return Err(format!("Could not stop mrc-bubblepicker: {error}"));},
        }
    }
    match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
        Ok(result) => {
            result.map_err(|error| {native("wait",&error);format!("Could not wait for mrc-bubblepicker cleanup: {error}")})?;
            Ok(None)
        },
        Err(_) => {
            child.kill().await.map_err(|error| {native("kill",&error);format!("Could not kill mrc-bubblepicker: {error}")})?;
            child.wait().await.map_err(|error| {native("reap",&error);format!("Could not reap mrc-bubblepicker: {error}")})?;
            Err("mrc-bubblepicker did not stop; forced termination may have prevented terminal cleanup.".into())
        },
    }
}
pub async fn pick(
    goals: &[Goal],
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<Option<String>, String> {
    pick_candidates(&from_goals(goals),cancel).await
}
pub async fn pick_candidates(goals:&[protocol::interfaces::cli::PickerCandidate],cancel:&tokio_util::sync::CancellationToken)->Result<Option<String>,String>{
    pick_group(goals,cancel,"mrc-goals").await
}
async fn pick_group(goals:&[protocol::interfaces::cli::PickerCandidate],cancel:&tokio_util::sync::CancellationToken,group:&str)->Result<Option<String>,String>{
    if goals.is_empty() || cancel.is_cancelled() { return Ok(None); }
    let rows = candidate_rows(goals)?;
    let executable = crate::runtime::executable("mrc-bubblepicker")
        .map_err(|error| {
            error.observation();
            format!("Could not resolve mrc-bubblepicker: {}", error.code)
        })?;
    let mut command = tokio::process::Command::new(executable);
    command
        .args(["--group", group])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|error| {native("spawn",&error);format!("Could not start mrc-bubblepicker: {error}")})?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = child.stdout.take().expect("piped stdout");
    // Concurrent I/O avoids pipe-capacity deadlocks. Cancellation may close stdin
    // early; the exit status, rather than broken pipe, determines cancellation.
    let io = async {
        tokio::join!(
            async {
                let result = stdin.write_all(rows.as_bytes()).await;
                drop(stdin);
                result
            },
            async {
                let mut bytes = Vec::new();
                (&mut stdout)
                    .take(4097)
                    .read_to_end(&mut bytes)
                    .await
                    .map(|_| bytes)
            }
        )
    };
    let (written, read) = tokio::select! {
        result=io=>result,
        _=cancel.cancelled()=>return cancel_picker(&mut child).await,
    };
    let status = tokio::select! {
        result=child.wait()=>result.map_err(|error|{native("wait",&error);format!("Could not wait for mrc-bubblepicker: {error}")})?,
        _=cancel.cancelled()=>return cancel_picker(&mut child).await,
    };
    if matches!(status.code(), Some(1)) {
        return Ok(None);
    }
    if !status.success() {
        return Err(format!("mrc-bubblepicker failed: {status}"));
    }
    written.map_err(|error| {native("write_stdin",&error);format!("Could not send goals to mrc-bubblepicker: {error}")})?;
    let bytes = read.map_err(|error| {native("read_stdout",&error);format!("Could not read mrc-bubblepicker selection: {error}")})?;
    if bytes.len() > 4096 {
        return Err("Invalid picker selection.".into());
    }
    let output = std::str::from_utf8(&bytes).map_err(|_| "Invalid picker selection.")?;
    candidate_selection(output, goals).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn goals() -> Vec<Goal> {
        serde_json::from_value(serde_json::json!([
        {"id":"one","revision":1,"name":"same\n\u{1b}[31m","instructions":"","locations":[],"scope_id":"one","runtime_ref":"test"},
        {"id":"two","revision":1,"name":"same\n\u{1b}[31m","instructions":"","locations":[],"scope_id":"two","runtime_ref":"test"}
    ])).unwrap()
    }
    #[test]
    fn environment_menu_supplies_all_registered_names_to_bubblepicker() {
        let registry = serde_json::from_value(serde_json::json!({
            "default": "ordinary", "environments": {
                "ordinary": {"config":"/cfg/ordinary", "launcher":"/bin/mrc-cli"},
                "wizard": {"config":"/cfg/wizard", "launcher":"/bin/mrc-wizard"}
            }
        })).unwrap();
        let items = environments(&registry);
        assert_eq!(candidate_rows(&items).unwrap(), "ordinary\tordinary\tordinary\nwizard\twizard\twizard\n");
        for name in ["ordinary", "wizard"] {
            assert_eq!(candidate_selection(name, &items).unwrap(), name);
        }
    }
    #[test]
    fn stable_ids_are_sent_and_duplicate_labels_keep_identity() {
        let goals = goals();
        assert_eq!(candidates(&goals).unwrap(), "one\tsame  [31m\tsame  [31m\ntwo\tsame  [31m\tsame  [31m\n");
        assert_eq!(selection("two\n", &goals).unwrap(), "two");
        let reordered = vec![goals[1].clone(), goals[0].clone()];
        assert_eq!(selection("two\n", &reordered).unwrap(), "two");
        for value in ["unknown\n", "two\tforged\n", "", "one\ntwo\n", "two\r\n"] {
            assert!(selection(value, &goals).is_err());
        }
    }
    #[test]
    fn invalid_identifiers_and_duplicate_candidates_are_rejected() {
        for id in ["", "bad\nid", "bad\tid", "bad\u{1b}id", "two"] {
            let mut goals = goals();
            goals[0].id = id.into();
            assert!(candidates(&goals).is_err());
        }
    }
    #[test]
    fn full_internal_names_are_labels_and_selection_remains_by_id() {
        let mut goals = goals();
        goals[0].definition.name = "/projects/mrc/development".into();
        goals[1].definition.name = "/projects/other/development".into();
        assert_eq!(candidates(&goals).unwrap(), "one\t/projects/mrc/development\tdevelopment\ntwo\t/projects/other/development\tdevelopment\n");
        assert_eq!(selection("two\n", &goals).unwrap(), "two");
        assert!(selection("development\n", &goals).is_err());
        assert!(selection("/projects/mrc/development\n", &goals).is_err());
    }
    #[test]
    fn path_node_is_the_shortcut_selector() {
        let mut goals = goals();
        goals[0].definition.name = "/operations/remote-general".into();
        goals[1].definition.name = "/projects/日本語".into();
        assert_eq!(candidates(&goals).unwrap(),
            "one\t/operations/remote-general\tremote-general\ntwo\t/projects/日本語\t日本語\n");
    }
    #[test]
    fn inactive_goals_are_not_sent_to_bubblepicker_or_accepted_as_selection() {
        let mut goals=goals();goals[0].active=false;
        assert_eq!(candidates(&goals).unwrap(),candidates(&goals[1..]).unwrap());
        assert!(selection("one\n",&goals).is_err());
        assert_eq!(selection("two\n",&goals).unwrap(),"two");
        goals[1].active=false;assert!(candidates(&goals).unwrap().is_empty());
    }
    #[tokio::test]
    async fn empty_or_cancelled_picker_does_not_spawn() {
        let cancel = tokio_util::sync::CancellationToken::new();
        assert_eq!(pick(&[], &cancel).await.unwrap(), None);
        cancel.cancel();
        assert_eq!(pick(&goals(), &cancel).await.unwrap(), None);
    }
}

/// One UI-owned picker lifetime. The last result remains addressable until an
/// explicit new open replaces it. Candidate selection never attaches a Goal.
#[derive(Default)]
pub struct Interaction {
    snapshot:Option<protocol::interfaces::cli::PickerSnapshot>,
    active:Option<(tokio_util::sync::CancellationToken,tokio::task::JoinHandle<Result<Option<String>,String>>)>,
}
impl Drop for Interaction {fn drop(&mut self){if let Some((cancel,_))=&self.active{cancel.cancel();}}}
impl Interaction {
    pub fn active(&self)->bool{self.active.is_some()}
    pub fn open(&mut self,candidates:Vec<protocol::interfaces::cli::PickerCandidate>,output:&mut crate::terminal::Console)->Result<protocol::interfaces::cli::PickerSnapshot,crate::failure::Failure>{
        self.open_group(candidates,output,"mrc-goals")
    }
    pub fn open_group(&mut self,candidates:Vec<protocol::interfaces::cli::PickerCandidate>,output:&mut crate::terminal::Console,group:&'static str)->Result<protocol::interfaces::cli::PickerSnapshot,crate::failure::Failure>{
        use crate::{failure::Failure,terminal::PickerError};
        protocol::interfaces::cli::validate_candidates(&candidates).map_err(|e|Failure::new("input_invalid",false).native_error(&e))?;
        if self.active(){return Err(Failure::new("conflict",false));}
        output.suspend_for_picker().map_err(|error|match error {PickerError::Terminal(e)=>e,PickerError::Message(message)=>Failure::new("input_invalid",false).context("reason",message)})?;
        let cancel=tokio_util::sync::CancellationToken::new();let child_cancel=cancel.clone();
        self.active=Some((cancel,tokio::spawn(async move{pick_group(&candidates,&child_cancel,group).await})));
        let snapshot=protocol::interfaces::cli::PickerSnapshot{picker_id:crate::client::trace(),outcome:protocol::interfaces::cli::PickerState::Pending{dismissal_requested:false}};
        self.snapshot=Some(snapshot.clone());Ok(snapshot)
    }
    pub fn status(&self,id:protocol::TraceId)->Result<protocol::interfaces::cli::PickerSnapshot,crate::failure::Failure>{
        self.snapshot.as_ref().filter(|s|s.picker_id==id).cloned().ok_or_else(||crate::failure::Failure::new("not_found",false))
    }
    pub fn dismiss(&mut self,id:protocol::TraceId)->Result<protocol::interfaces::cli::PickerSnapshot,crate::failure::Failure>{
        self.status(id)?;
        if let Some((cancel,_))=&self.active {
            cancel.cancel();self.snapshot.as_mut().expect("active picker").outcome=protocol::interfaces::cli::PickerState::Pending{dismissal_requested:true};
        }
        self.status(id)
    }
    async fn finish(&mut self,output:&mut crate::terminal::Console)->Result<(),crate::failure::Failure>{
        use protocol::interfaces::cli::PickerState;
        let (_,task)=self.active.take().expect("active picker");
        let result=task.await;
        let outcome=match result {
            Ok(Ok(Some(id)))=>PickerState::Selected{id},Ok(Ok(None))=>PickerState::Dismissed{},
            other=>{crate::failure::Failure::new("dependency_error",false).context("picker_failure",format!("{other:?}")).observation();PickerState::Failed{code:protocol::message::ErrorCode::DependencyError}},
        };
        self.snapshot.as_mut().expect("picker snapshot").outcome=outcome;
        output.resume_after_picker()
    }
    pub async fn poll(&mut self,output:&mut crate::terminal::Console)->Result<(),crate::failure::Failure>{
        if self.active.as_ref().is_some_and(|(_,task)|task.is_finished()){self.finish(output).await?;}
        Ok(())
    }
    pub async fn close(&mut self,output:&mut crate::terminal::Console)->Result<(),crate::failure::Failure>{
        if let Some((cancel,_))=&self.active{cancel.cancel();self.finish(output).await?;}
        Ok(())
    }
}
