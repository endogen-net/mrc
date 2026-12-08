//! Real CLI reopening and Host protocol reconciliation, without model calls.
#![cfg(unix)]
mod common;
use mrc_cli::{
    attachment::{self, Attachment},
    client,
};
use protocol::{
    TraceId,
    interfaces::{
        broker,
        host::{self, ActivityInfo, ActivityState, Command, Reply},
    },
};
use std::{
    collections::BTreeMap,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
    process::Child,
    task::JoinSet,
};

fn id(n: usize) -> TraceId {
    format!("00000000-0000-4000-8000-{n:012x}").parse().unwrap()
}
fn activity(n: usize, live: bool) -> ActivityInfo {
    ActivityInfo {
        live_source: None,
        mailbox_retirement: None,
        invocation_id: id(n),
        session_id: Some("session-goal".into()),
        state: if live {
            ActivityState::Running
        } else {
            ActivityState::Exited
        },
        result: (!live).then_some(host::ExitStatus {
            exit_code: Some(0),
            signal: None,
            cancellation_requested: false,
            uncertain: false,
            code: None,
        }),
    }
}
#[derive(Default)]
struct State {
    lose_submit_reply: bool,
    accept_consolidation: bool,
    execution_orders: BTreeMap<String,u64>,
    activities: BTreeMap<String, ActivityInfo>,
    closed: bool,
    coordinators:std::collections::BTreeSet<String>,
    exit_on_inspect: bool,
    list_calls: usize,
    steered: Vec<TraceId>,
    controls: Vec<(TraceId,TraceId,protocol::interfaces::run::RuntimeControl)>,
    cancelled: Vec<TraceId>,
    submitted: usize,
    registrations: BTreeMap<String,host::Registration>,
    broker_attaches: Vec<String>,
    fail_session: Option<String>,
    queued: Vec<protocol::interfaces::queue::QueuedSubmission>,
    queue_enabled: bool,
    queued_sources: std::collections::BTreeSet<String>,
}
impl State {
    fn queue_status(&self,queue_id:String)->Reply{
     let session_id=format!("session-{}",queue_id.strip_prefix("queue-").expect("fixture queue reference"));
     let active:Vec<_>=self.activities.values().filter(|a|a.session_id.as_ref()==Some(&session_id)&&a.state!=ActivityState::Exited).map(|a|a.invocation_id).collect();
     Reply::Queue{status:host::QueueStatus{queue_id,autostart:false,enabled:self.queue_enabled,queued_active:active.iter().copied().find(|id|self.queued_sources.contains(&id.to_string())),active,pending_count:self.queued.len(),items:vec![],more:!self.queued.is_empty(),fault:None,unresolved_handoffs:vec![]}}
    }

    fn dispatch(&mut self, command: Command) -> Reply {
        match command {
            Command::LiveSources{session_id}=>Reply::LiveSources{session_id,sources:vec![]},
            Command::SessionExecution{session_id}=>{
                if Some(&session_id)==self.fail_session.as_ref(){return missing();}
                self.list_calls+=1;
                let activities:Vec<_>=self.activities.values().filter(|a|a.session_id.as_ref()==Some(&session_id)&&matches!(a.state,ActivityState::Running|ActivityState::Cancelling)&&!self.coordinators.contains(&a.invocation_id.to_string())).cloned().collect();
                let interactions=if self.exit_on_inspect{vec![]}else{activities};
                let control_target=if interactions.len()==1&&!self.closed{Some(interactions[0].invocation_id)}else{None};
                Reply::SessionExecution{session_id,unit_id:self.coordinators.first().and_then(|s|s.parse().ok()).or_else(||interactions.first().map(|a|a.invocation_id)),interactions,control_target}
            },
            Command::Status {} => Reply::Status {active:self.activities.values().filter(|a|a.state!=ActivityState::Exited).map(|a|a.invocation_id).collect()},
            Command::List {
                session_id,
                after_id,
                limit,
            } => {
                if session_id==self.fail_session && self.fail_session.is_some(){return missing();}
                self.list_calls += 1;
                let mut activities: Vec<_> = self
                    .activities
                    .values()
                    .filter(|a| {
                        a.session_id==session_id && after_id.is_none_or(|id| a.invocation_id.to_string() > id.to_string())
                    })
                    .cloned()
                    .collect();
                let more = activities.len() > limit;
                activities.truncate(limit);
                let next_after = more.then(|| activities.last().unwrap().invocation_id);
                Reply::Activities {
                    activities,
                    next_after,
                }
            }
            Command::Inspect { invocation_id } => {
                let Some(activity) = self.activities.get_mut(&invocation_id.to_string()) else {
                    return missing();
                };
                if self.exit_on_inspect {
                    activity.state = ActivityState::Exited;
                    activity.result = Some(host::ExitStatus {
                        exit_code: Some(0),
                        signal: None,
                        cancellation_requested: false,
                        uncertain: false,
                        code: None,
                    });
                }
                Reply::Activity {
                    execution:host::ExecutionInfo{unit_id:Some(invocation_id),coordinator:self.coordinators.contains(&invocation_id.to_string()),order:self.execution_orders.get(&invocation_id.to_string()).copied().unwrap_or_else(||u64::from_str_radix(&invocation_id.to_string()[24..],16).unwrap_or(1))},
                    queued: self.queued_sources.contains(&invocation_id.to_string()),
                    activity: activity.clone(),
                    output_targets: vec![],
                }
            }
            Command::MailboxDescribe { invocation_id } => Reply::MailboxDescription {mailbox_id:protocol::interfaces::mailbox::Reference{service_id:invocation_id,allocation:1.try_into().unwrap()},
                invocation_id, component:"run".into(), closed:self.closed,
                description:Some(protocol::interfaces::run::live_description()),
            },
            Command::MailboxInspect { invocation_id } => Reply::Mailbox {position:None,
                invocation_id,
                component:"run".into(),
                closed: self.closed,
                pending: vec![],
                acknowledged: vec![],
            },
            Command::MailboxSubmit { invocation_id, submission_id, command, .. } => {
                if self.closed {return Reply::Error{code:"session_failed".parse().unwrap(),uncertain:false};}
                let command=serde_json::from_value(command).unwrap();
                if matches!(command,protocol::interfaces::run::RuntimeControl::Steering{..}) {self.steered.push(invocation_id);}
                self.controls.push((invocation_id,submission_id,command));
                Reply::Accepted {}
            }
            Command::Cancel { invocation_id } => {
                self.cancelled.push(invocation_id);
                Reply::CancelRequested {
                    invocation_id,
                    requested: true,
                }
            }
            Command::QueueAppend{submission}=>{
                let queue=submission.queue_id.clone();

                self.queued.push(submission);self.queue_status(queue)
            },
            Command::QueueStatus{queue_id,..}=>self.queue_status(queue_id),
            Command::QueueStart{queue_id,session_id}=>{assert_eq!(queue_id,format!("queue-{}",session_id.strip_prefix("session-").expect("fixture session reference")));self.queue_enabled=true;self.queue_status(queue_id)},
            Command::QueueStop{queue_id,..}=>{self.queue_enabled=false;self.queue_status(queue_id)},
            Command::Submit { .. } => {
                self.submitted += 1;
                Reply::Error {
                    code: "conflict".parse().unwrap(),
                    uncertain: false,
                }
            }
            Command::Registrations{} => Reply::Registrations{registrations:self.registrations.values().cloned().collect()},
            Command::Register { registration, presence_id } => {
                self.registrations.insert(registration.target.socket_path.clone(),registration.clone());
                Reply::Registered {reference:host::RegistrationRef{socket_path:registration.target.socket_path.clone(),presence_id,registration_id:client::trace()}}
            },
            _ => panic!("unexpected Host command"),
        }
    }
}
fn missing() -> Reply {
    Reply::Error {
        code: "not_found".parse().unwrap(),
        uncertain: false,
    }
}
struct Services {
    availability: tokio::sync::watch::Sender<(bool, bool)>,
    dir: TempDir,
    host: PathBuf,
    broker: PathBuf,
    state: Arc<Mutex<State>>,
    workers: JoinSet<()>,
    records: tokio::sync::broadcast::Sender<protocol::output::Record>,
}
impl Services {
    async fn new(activities: Vec<ActivityInfo>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let host = dir.path().join("host.sock");
        let broker = dir.path().join("broker.sock");
        let host_listener = UnixListener::bind(&host).unwrap();
        let broker_listener = UnixListener::bind(&broker).unwrap();
        let state = Arc::new(Mutex::new(State {
            activities: activities
                .into_iter()
                .map(|a| (a.invocation_id.to_string(), a))
                .collect(),
            ..Default::default()
        }));
        let mut workers = JoinSet::new();
        let shared = state.clone();
        let (availability, available) = tokio::sync::watch::channel((true, true));
        let host_available = available.clone();
        workers.spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let (stream, _) = host_listener.accept().await.unwrap();
                if !host_available.borrow().0 {drop(stream);continue;}
                let shared = shared.clone();
                connections.spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    let request: host::Request = serde_json::from_str(&line).unwrap();
                    let submission=matches!(request.command,Command::Submit{..});
                    let (reply,lose_reply)={
                        let mut state=shared.lock().unwrap();
                        let reply=if state.accept_consolidation && matches!(&request.command,Command::Submit{invocation,..} if invocation.payload["operation"]=="consolidate") {
                            let mut a=activity(1,true);a.invocation_id=request.trace_id;
                            state.execution_orders.insert(request.trace_id.to_string(),1);
                            state.activities.insert(request.trace_id.to_string(),a);state.submitted+=1;
                            Reply::Submitted{invocation_id:request.trace_id}
                        }else{state.dispatch(request.command)};
                        (reply,submission && state.lose_submit_reply)
                    };
                    if lose_reply {return;}
                    let response = host::Response {
                        protocol: host::HostProtocol::MrcHost,
                        version: host::VERSION,
                        trace_id: request.trace_id,
                        request_id: request.request_id.clone(), report_id: matches!(reply,Reply::Error{..}).then(||uuid::Uuid::new_v4().to_string()),
                        reply,
                    };
                    let mut bytes = serde_json::to_vec(&response).unwrap();
                    bytes.push(b'\n');
                    reader.get_mut().write_all(&bytes).await.unwrap();
                });
            }
        });
        let (records, _) = tokio::sync::broadcast::channel::<protocol::output::Record>(32);
        let published = records.clone();
        let target = dir
            .path()
            .join("unused.sock")
            .to_string_lossy()
            .into_owned();
        let broker_state = state.clone();
        workers.spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let (stream, _) = broker_listener.accept().await.unwrap();
                if !available.borrow().1 {drop(stream);continue;}
                let mut available = available.clone();
                let target = target.clone();
                let broker_state = broker_state.clone();
                let mut records = published.subscribe();
                connections.spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    let request: broker::Request = serde_json::from_str(&line).unwrap();
                    let mut attached_target = None;
                    let (reply, attached) = match request.command {
                        broker::Command::Register {target_id, select, scope, ..} => {
                            let path=format!("{target}.{target_id}");
                            let registration = host::Registration {target: protocol::output::Target {producer_sockets:Default::default(), id:target_id.clone(),socket_path:path.clone(),select},scope};
                            broker_state.lock().unwrap().registrations.insert(path.clone(),registration);
                            (broker::Reply::Registered {target_id,socket_path:path.clone(),reference:host::RegistrationRef{socket_path:path,presence_id:client::trace(),registration_id:client::trace()}},false)
                        },
                        broker::Command::Open { target_id } => (
                            broker::Reply::Opened {
                                socket_path: format!("{target}.{target_id}"),
                                target_id,
                            },
                            false,
                        ),
                        broker::Command::Attach { target_id } => {
                            broker_state.lock().unwrap().broker_attaches.push(target_id.clone());
                            attached_target = Some(target_id.clone());
                            (broker::Reply::Attached { target_id }, true)
                        }
                        _ => panic!("unexpected Broker command"),
                    };
                    let mut bytes = serde_json::to_vec(&broker::Response {
                        protocol: broker::Protocol::MrcBroker,
                        version: broker::VERSION,
                        request_id: request.request_id.clone(), report_id: None,
                        reply,
                    })
                    .unwrap();
                    bytes.push(b'\n');
                    reader.get_mut().write_all(&bytes).await.unwrap();
                    if attached {
                        loop {
                            tokio::select! {
                                changed = available.changed() => {if changed.is_err() || !available.borrow().1 {break;}},
                                _ = reader.read_u8() => break,
                                record = records.recv() => {
                                    let record = record.unwrap();
                                    if Some(&record.target_id) != attached_target.as_ref() {continue;}
                                    let mut bytes = serde_json::to_vec(&record).unwrap();
                                    bytes.push(b'\n');
                                    if reader.get_mut().write_all(&bytes).await.is_err() {break;}
                                }
                            }
                        }
                    }
                });
            }
        });
        Self {
            dir,
            availability,
            host,
            broker,
            state,
            workers,
            records,
        }
    }
    fn publish(&self, goal: &str, trace: TraceId, component: &str, kind: protocol::output::Kind, payload: serde_json::Value) {
        let state = self.state.lock().unwrap();
        let target = state.registrations.values().find(|r|
            r.scope == host::Scope::Session {session_id: format!("session-{goal}")} && r.target.id.ends_with(".answers")
        ).unwrap();
        let record = serde_json::from_value(serde_json::json!({
            "protocol":"mrc-output", "version":2, "trace_id":trace, "timestamp_ms":1,
            "target_id":target.target.id, "component":component, "instance_id":"fixture",
            "kind":kind, "surface":kind.name(), "values":{"":payload}
        })).unwrap();
        self.records.send(record).unwrap();
    }
    fn publish_surface(&self, goal:&str, trace:TraceId, component:&str, kind:protocol::output::Kind, surface:&str, payload:serde_json::Value) {
        let state=self.state.lock().unwrap();
        let target=state.registrations.values().find(|r|r.scope==host::Scope::Session{session_id:format!("session-{goal}")} && r.target.selects_surface(component,kind,surface)).expect("matching selected surface");
        let record=serde_json::from_value(serde_json::json!({
            "protocol":"mrc-output","version":2,"trace_id":trace,"timestamp_ms":1,
            "target_id":target.target.id,"component":component,"instance_id":"fixture",
            "kind":kind,"surface":surface,"values":{"":payload}
        })).unwrap();
        self.records.send(record).unwrap();
    }
    async fn launch(&self) -> Child {self.launch_with_tools(&[]).await}
    async fn launch_with_tools(&self,tools:&[&str]) -> Child {
        let goal = self.dir.path().join("goal-fixture");
        std::fs::write(&goal,common::goal_script(r#"#!/usr/bin/python3
import json, sys, pathlib
r=json.loads(sys.stdin.readline())
store=pathlib.Path(__file__).with_suffix('.json')
def goal(id,name): return {'id':id,'revision':1,'name':name,'instructions':'test','locations':[],'scope_id':id+'-scope','runtime_ref':'test','account':'fixture','resources':{'session_id':'session-'+id,'queue_id':'queue-'+id,'flow_ids':[],'cron_ids':[]}}
goals=json.loads(store.read_text()) if store.exists() else [goal('goal','test'),goal('other','second')]
if r['operation']=='goal_list':
 if pathlib.Path(__file__).with_suffix('.delay').exists():
  pathlib.Path(__file__).with_suffix('.started').touch()
  import time; time.sleep(0.5)
 status=r['input'].get('status','active')
 result={'entries':[g for g in goals if status=='all' or g.get('active',True)==(status=='active')],'next_after_id':None}
else:
 selector=r['input']['goal']
 selected=next((g for g in goals if all(g[k]==v for k,v in selector.items())),None)
 if selected is None:
  print(json.dumps({'level':'error','protocol':'mrc-message','version':1,'timestamp_ms':0,'component':'mrc-goal','trace_id':r['trace_id'],'code':'not_found','message':'No goal','outcome':'rejected'}),file=sys.stderr)
  sys.exit(2)
 if r['operation']=='goal_active_set':
  assert r['input']['expected_revision']==selected['revision']
  selected['active']=r['input']['active']
  selected['revision']+=1
  store.write_text(json.dumps(goals))
 if r['operation']=='goal_tools_set':
  assert r['input']['expected_revision']==selected['revision']
  selected['tool_profiles']=r['input']['tool_profiles']
  selected['revision']+=1
  store.write_text(json.dumps(goals))
 result={'goal':selected}
print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':result}))
"#)).unwrap();
        let setup=self.dir.path().join("mrc-setup");
        std::fs::write(&setup,include_str!("fixtures/setup-no-state.py")).unwrap();
        std::fs::set_permissions(&setup,std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&goal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config=self.dir.path().join("config/mrc");
        std::fs::create_dir_all(&config).unwrap();
        let path=config.join("config.yaml");
        let mut prefs:serde_json::Value=if path.exists(){serde_yaml::from_slice(&std::fs::read(&path).unwrap()).unwrap()}else{serde_json::json!({})};
        prefs["paths"]=serde_json::json!({"config":config,"runtime_profile_dir":self.dir.path(),"tool_profile_dir":self.dir.path().join("tools")});
        prefs["resources"]=serde_json::json!({"cli":{"prompt_history_dir":self.dir.path().join("prompts"),"exec_stats_path":self.dir.path().join("stats.sqlite"),"last_goal_path":self.dir.path().join("last-goal")},"goal":{"database_path":self.dir.path().join("goals.sqlite")},"auth":{"directory":self.dir.path().join("auth")}});
        std::fs::write(&path,prefs.to_string()).unwrap();
        tokio::process::Command::new(env!("CARGO_BIN_EXE_mrc-cli"))
            .args(tools)
            .arg("--environment-config").arg(&path)
            .args([
                "--host",
                self.host.to_str().unwrap(),
                "--broker",
                self.broker.to_str().unwrap(),
                "--goal-binary",
                goal.to_str().unwrap(),
                "--runtime-directory",
                self.dir.path().to_str().unwrap(),
                "start",
                "test",
            ])
            .args(if self.dir.path().join("answer.schema.json").exists() {
                vec!["--output-schema".to_string(),self.dir.path().join("answer.schema.json").display().to_string()]
            }else{Vec::new()})
            .env("PATH",std::env::join_paths(std::iter::once(self.dir.path().to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap())
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_STATE_HOME", self.dir.path().join("state"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }
}
impl Drop for Services {
    fn drop(&mut self) {
        self.workers.abort_all();
    }
}
async fn until(reader: &mut BufReader<tokio::process::ChildStdout>, needle: &str) -> String {
    let mut output = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.unwrap();
            assert_ne!(n, 0, "CLI ended before {needle}: {output}");
            output.push_str(&line);
            if output.contains(needle) {
                return output.clone();
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {needle}: {output}"))
}
async fn quit(child: &mut Child) {
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"/live cli detach\n")
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}
#[tokio::test]
async fn execution_snapshot_excludes_retained_completed_activities() {
    let n = host::MAX_ACTIVITY_PAGE + 20;
    let services = Services::new((1..=n).map(|i| activity(i, i == n)).collect()).await;
    let selected = attachment::discover(&services.host, "session-goal").await.unwrap();
    assert!(
        matches!(selected,Attachment::Selected {activity,accepts_steering:true} if activity.invocation_id==id(n))
    );
    assert_eq!(
        services.state.lock().unwrap().list_calls,
        1 // The coherent execution snapshot needs no activity-page scan.
    );
    // The same recovered target accepts steering through the ordinary path.
    client::control(
        &services.host,
        client::trace(),
        Command::MailboxSubmit {
            mailbox_id:protocol::interfaces::mailbox::Reference{service_id:id(n),allocation:1.try_into().unwrap()},
            interface:"run".into(),version:1,invocation_id: id(n),
            submission_id: client::trace(),
            command: serde_json::json!(protocol::interfaces::run::RuntimeControl::Steering{text:"continue".into()}),
        },
    )
    .await
    .unwrap();
    assert_eq!(services.state.lock().unwrap().steered, vec![id(n)]);
}
#[tokio::test]
async fn completion_during_discovery_is_not_recovered_as_live() {
    let services = Services::new(vec![activity(1, true)]).await;
    services.state.lock().unwrap().exit_on_inspect = true;
    assert_eq!(
        attachment::discover(&services.host, "session-goal").await.unwrap(),
        Attachment::Idle
    );
}
#[tokio::test]
async fn closed_steering_does_not_make_the_session_idle() {
    let services = Services::new(vec![activity(1, true)]).await;
    services.state.lock().unwrap().closed = true;
    assert!(matches!(
        attachment::discover(&services.host, "session-goal").await.unwrap(),
        Attachment::Selected {
            accepts_steering: false,
            ..
        }
    ));
}
#[tokio::test]
async fn ambiguity_reconciles_when_only_one_activity_remains() {
    let services = Services::new(vec![activity(1, true), activity(2, true)]).await;
    assert!(
        matches!(attachment::discover(&services.host,"session-goal").await.unwrap(),Attachment::Ambiguous {invocation_ids} if invocation_ids==vec![id(1),id(2)])
    );
    services
        .state
        .lock()
        .unwrap()
        .activities
        .insert(id(1).to_string(), activity(1, false));
    assert!(
        matches!(attachment::discover(&services.host,"session-goal").await.unwrap(),Attachment::Selected {activity,..} if activity.invocation_id==id(2))
    );
}
#[tokio::test]
async fn real_cli_blocks_ambiguous_submissions_and_recovers_without_restart() {
    let services = Services::new(vec![activity(1, true), activity(2, true)]).await;
    let mut child = services.launch().await;
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    until(&mut stdout, "Several activities are live.").await;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"new prompt\n")
        .await
        .unwrap();
    until(&mut stdout, "select an exact live instance").await;
    assert_eq!(services.state.lock().unwrap().submitted, 0);
    services
        .state
        .lock()
        .unwrap()
        .activities
        .insert(id(1).to_string(), activity(1, false));
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"continue\n")
        .await
        .unwrap();
    wait_for_steering(&services, 1).await;
    assert_eq!(services.state.lock().unwrap().steered, vec![id(2)]);
    output_probe(&services,"goal",id(2));
    let followed=until(&mut stdout,"output probe").await;
    assert!(!followed.contains("Attached."),"{followed}");
    quit(&mut child).await;
}
#[tokio::test]
async fn completion_while_detached_reopens_idle() {
    let services = Services::new(vec![activity(1, true)]).await;
    let mut first = services.launch().await;
    let mut stdout = BufReader::new(first.stdout.take().unwrap());
    until(&mut stdout, "Attached.").await;
    quit(&mut first).await;
    services
        .state
        .lock()
        .unwrap()
        .activities
        .insert(id(1).to_string(), activity(1, false));
    let mut child = services.launch().await;
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"/live cli goal_selection\n")
        .await
        .unwrap();
    let text = until(&mut stdout, "\"goal_id\": \"goal\"").await;
    assert!(!text.contains("<ongoing run>"));
    quit(&mut child).await;
}
#[tokio::test]
async fn repeated_settlement_prints_one_finish_marker() {
    let services = Services::new(vec![activity(1, true)]).await;
    let mut child = services.launch().await;
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    until(&mut reader, "Attached.").await;
    for _ in 0..2 {
        services.publish("goal", id(1), "mrc-run", protocol::output::Kind::Lifecycle, settlement());
    }
    output_probe(&services, "goal", id(1));
    let output = until(&mut reader, "output probe").await;
    assert_eq!(output.matches("<finished>").count(), 1, "{output}");
    quit(&mut child).await;
}
#[tokio::test]
async fn settlement_after_host_completion_does_not_print_second_finish() {
    let services = Services::new(vec![activity(1, true)]).await;
    let mut child = services.launch().await;
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    until(&mut reader, "Attached.").await;
    services.state.lock().unwrap().exit_on_inspect = true;
    let output = until(&mut reader, "<finished>").await;
    assert_eq!(output.matches("<finished>").count(), 1);
    services.publish("goal", id(1), "mrc-run", protocol::output::Kind::Lifecycle, settlement());
    output_probe(&services, "goal", id(1));
    let output = until(&mut reader, "output probe").await;
    assert!(!output.contains("<finished>"), "{output}");
    quit(&mut child).await;
}
#[tokio::test]
async fn diagnostic_receiver_is_consumed_for_model_notes_in_both_display_modes() {
    for raw in [false,true] {
        let services=Services::new(vec![]).await;
        let mut viewer=client::Viewer::attach(&services.host,&services.broker,"cli","session-goal",raw).await.unwrap();
        viewer.reconnect_output().await.unwrap();
        viewer.refresh_registrations().await.unwrap();
        let state=services.state.lock().unwrap();
        let registration=state.registrations.values().find(|r|r.target.id.ends_with(".diagnostics")).unwrap();
        assert!(registration.target.selects_surface("mrc-state",protocol::output::Kind::Diagnostic,"diagnostic"));
        assert_eq!(registration.scope,host::Scope::Session{session_id:"session-goal".into()});
        assert_eq!(state.broker_attaches.iter().filter(|id|**id==registration.target.id).count(),2);
        assert_eq!(state.broker_attaches.iter().filter(|id|id.ends_with(".answers")).count(),2);
    }
}

#[tokio::test]
async fn model_note_is_visible_once_on_the_selected_run_in_both_display_modes() {
    use protocol::{interfaces::tool_inform as note, output::Kind};
    for raw in [false, true] {
        let services = Services::new(vec![activity(1, true)]).await;
        let mut args = vec![];
        if raw { args.push("--diagnostics"); }
        let mut child = services.launch_with_tools(&args).await;
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        until(&mut reader, "Attached.").await;
        for (trace, component, surface, message) in [
            (id(1), "fixture", "diagnostic", "raw-only detail"),
            (id(2), note::COMPONENT, note::SURFACE, "different Run"),
            (id(1), note::COMPONENT, note::SURFACE, "A reader still uses the old format."),
        ] {
            services.publish_surface("goal", trace, component, Kind::Diagnostic, surface,
                serde_json::json!({"message":message}));
        }
        let output = until(&mut reader, "A reader still uses the old format.").await;
        assert_eq!(output.matches("[model note]").count(), 1);
        assert_eq!(output.contains("raw-only detail"), raw);
        assert!(!output.contains("different Run"));
        quit(&mut child).await;
    }
}

fn settlement() -> serde_json::Value {
    serde_json::json!({"event":"settled","status":"completed","error":null,"uncertain":false})
}
fn output_probe(services: &Services, goal: &str, trace: TraceId) {
    services.publish(goal, trace, "mrc-run", protocol::output::Kind::Warning,
        serde_json::json!({"code":"test_probe","message":"output probe"}));
}
fn history_fixture(services: &Services, schema: bool) {
    use serde_json::json;
    let script=services.dir.path().join("state-fixture");
    std::fs::write(&script,common::advertise(include_str!("fixtures/attachment-state.py"), &common::state_discovery())).unwrap();
    std::fs::set_permissions(&script,std::fs::Permissions::from_mode(0o700)).unwrap();
    let config=json!({"state":{"endpoint":{"command":script,"args":[]},"config":{"database_path":services.dir.path().join("history.json")}},
        "replay_format":"openai_responses_v1","budget_bytes":100000,"max_source_bytes":1000000,
        "history_page_size":10,"max_history_interactions":100});
    std::fs::write(services.dir.path().join("context-fixture.json"),json!({
        "endpoint":{"command":"/unused/context","args":[]},"config":config,"policies":[]
    }).to_string()).unwrap();
    if schema {
        std::fs::write(services.dir.path().join("answer.schema.json"),json!({"type":"object","properties":{
            "summary":{"type":"string","title":"Summary"},"details":{"type":"string","title":"Details"}
        }}).to_string()).unwrap();
    }
    set_history(services,false,id(1));
}
fn set_history(services:&Services, settled:bool, trace:TraceId) {
    use serde_json::json;
    let entry=json!({"actor":protocol::interfaces::state::Actor::User{}, "id":"interaction","scope_id":"goal-scope","ordinal":1,
        "input":[{"type":"message","message":{"role":"user","content":"Original running prompt"}}],
        "execution":{"trace_id":trace,"output_format":if services.dir.path().join("answer.schema.json").exists(){json!({"type":"json_schema","name":"answer","schema":serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(services.dir.path().join("answer.schema.json")).unwrap()).unwrap(),"strict":false})}else{json!(null)}},"lifecycle":if settled{"settled"}else{"pending"},
        "outcome":if settled{json!("completed")}else{json!(null)},"conversation":[],
        "response":if settled{json!({"run_id":"11111111111111111111111111111111","output_delivery":"not_attempted",
          "summary":{"version":1,"status":"final","texts":["earlier commentary",r#"{"details":"More information","summary":"Completed answer"}"#],
          "turns":1,"tool_calls_completed":0,"error":null,"effects_uncertain":false}})}else{json!(null)},
        "legacy":null,"created_at":"now","finalized_at":if settled{json!("now")}else{json!(null)},"evidence":[]});
    std::fs::write(services.dir.path().join("history.json"),entry.to_string()).unwrap();
}

// Owner results are parsed as JSON after the exact command label, independently
// of human transcript notices. No assertion depends on a retired alias renderer.
async fn command(child:&mut Child,reader:&mut BufReader<tokio::process::ChildStdout>,operation:&str,input:serde_json::Value)->serde_json::Value{
    let line=format!("/live cli {operation} {input}\n");child.stdin.as_mut().unwrap().write_all(line.as_bytes()).await.unwrap();
    until(reader,&format!("cli {operation}\n")).await;
    tokio::time::timeout(std::time::Duration::from_secs(5),async {
        let mut bytes=String::new();loop {
            let mut line=String::new();assert_ne!(reader.read_line(&mut line).await.unwrap(),0);bytes.push_str(&line);
            assert!(bytes.len()<=protocol::interfaces::cli::MAX_RESPONSE);
            match serde_json::from_str(&bytes){Ok(value)=>return value,Err(error) if error.is_eof()=>{},Err(error)=>panic!("invalid owner reply: {error}: {bytes}")}
        }
    }).await.unwrap()
}
#[tokio::test]
async fn canonical_goal_selection_previous_and_failed_lookup_preserve_live_work(){
    use serde_json::json;
    let mut second=activity(2,true);second.session_id=Some("session-other".into());
    let services=Services::new(vec![activity(1,true),second]).await;
    let mut child=services.launch().await;let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Attached.").await;
    assert_eq!(command(&mut child,&mut reader,"goal_selection",json!({})).await["goal_id"],"goal");
    let selected=command(&mut child,&mut reader,"goal_select",json!({"goal":{"id":"other"}})).await;
    assert_eq!(selected["goal_id"],"other");assert_eq!(selected["previous_goal_id"],"goal");
    assert_eq!(command(&mut child,&mut reader,"goal_previous",json!({})).await["goal_id"],"goal");
    child.stdin.as_mut().unwrap().write_all(b"/live cli goal_select {\"goal\":{\"id\":\"missing\"}}\n").await.unwrap();
    until(&mut reader,"did not complete").await;
    assert_eq!(command(&mut child,&mut reader,"goal_selection",json!({})).await["goal_id"],"goal");
    quit(&mut child).await;let state=services.state.lock().unwrap();assert_eq!(state.submitted,0);assert!(state.controls.is_empty()&&state.cancelled.is_empty());
}
#[tokio::test]
async fn canonical_future_settings_are_ui_local_and_do_not_control_an_active_run(){
    use serde_json::json;
    let services=Services::new(vec![activity(1,true)]).await;let mut child=services.launch().await;
    let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Attached.").await;
    assert_eq!(command(&mut child,&mut reader,"future_reasoning_set",json!({"effort":"high"})).await["reasoning_effort_override"],"high");
    assert_eq!(command(&mut child,&mut reader,"future_settings",json!({})).await["reasoning_effort_override"],"high");
    assert!(command(&mut child,&mut reader,"future_reasoning_reset",json!({})).await["reasoning_effort_override"].is_null());
    quit(&mut child).await;assert!(services.state.lock().unwrap().controls.is_empty());
}
#[tokio::test]
async fn canonical_last_answer_preserves_no_state_and_selection_guard(){
    use serde_json::json;
    let services=Services::new(vec![]).await;let mut child=services.launch().await;
    let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Goal: test").await;
    assert_eq!(command(&mut child,&mut reader,"last_answer",json!({"goal_id":"goal"})).await["state"],"no_state");
    child.stdin.as_mut().unwrap().write_all(b"/live cli consolidate other\n/live cli last_answer other\n").await.unwrap();
    until(&mut reader,"cli consolidate did not complete: conflict").await;
    until(&mut reader,"cli last_answer did not complete: conflict").await;
    quit(&mut child).await;assert_eq!(services.state.lock().unwrap().submitted,0);
}
#[tokio::test]
async fn canonical_last_answer_uses_state_public_client_and_retains_typed_result(){
    use serde_json::json;
    let services=Services::new(vec![]).await;history_fixture(&services,false);set_history(&services,true,id(1));
    let mut child=services.launch().await;let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Goal: test").await;
    let answer=command(&mut child,&mut reader,"last_answer",json!({"goal_id":"goal"})).await;
    assert_eq!(answer["state"],"answer");assert!(answer["text"].as_str().unwrap().contains("Completed answer"));
    quit(&mut child).await;assert_eq!(services.state.lock().unwrap().submitted,0);
}
#[tokio::test]
async fn last_answer_reads_state_despite_an_active_nonconversation_unit(){
    use serde_json::json;
    let services=Services::new(vec![activity(9,true)]).await;
    services.state.lock().unwrap().coordinators.insert(id(9).to_string());
    history_fixture(&services,true);set_history(&services,true,id(1));
    let path=services.dir.path().join("history.json");
    let mut entry:serde_json::Value=serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    entry["ordinal"]=json!(2);
    entry["response"]["summary"]["texts"]=json!(["earlier commentary",r#"{"summary":"Newest answer","details":"Newest details"}"#]);
    std::fs::write(&path,entry.to_string()).unwrap();
    let mut child=services.launch().await;let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Goal: test").await;
    let answer=command(&mut child,&mut reader,"last_answer",json!({"goal_id":"goal"})).await;
    assert_eq!(answer["state"],"answer");
    assert!(answer["text"].as_str().unwrap().contains("Newest answer"));
    assert_eq!(answer["output_format"]["type"],"json_schema");
    assert!(!answer["text"].as_str().unwrap().contains("earlier commentary"));
    quit(&mut child).await;
    let state=services.state.lock().unwrap();assert_eq!(state.submitted,0);assert!(state.controls.is_empty()&&state.cancelled.is_empty());
}
#[tokio::test]
async fn last_shortcut_uses_recorded_format_without_changing_live_answer_state(){
    use serde_json::json;
    let services=Services::new(vec![]).await;history_fixture(&services,true);set_history(&services,true,id(1));
    // The viewer is now configured differently from the format saved in State.
    std::fs::write(services.dir.path().join("answer.schema.json"),json!({"type":"object","properties":{
        "summary":{"type":"string","title":"Wrong viewer title"}
    }}).to_string()).unwrap();
    let mut child=services.launch().await;let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Goal: test").await;
    for _ in 0..2 {
        child.stdin.as_mut().unwrap().write_all(b"/last\n/live cli goal_selection\n").await.unwrap();
        let shown=until(&mut reader,"cli goal_selection\n").await;
        assert!(shown.contains("Completed answer")&&shown.contains("More information"),"{shown}");
        assert!(shown.contains("Summary")&&shown.contains("Details"),"{shown}");
        assert!(!shown.contains("Wrong viewer title")&&!shown.contains("\"state\"")&&!shown.contains("earlier commentary"),"{shown}");
    }
    quit(&mut child).await;assert_eq!(services.state.lock().unwrap().submitted,0);
}
#[tokio::test]
async fn last_answer_does_not_substitute_an_older_success_for_pending_or_failed_latest(){
    use serde_json::json;
    let services=Services::new(vec![]).await;history_fixture(&services,false);
    let mut child=services.launch().await;let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Goal: test").await;
    assert_eq!(command(&mut child,&mut reader,"last_answer",json!({"goal_id":"goal"})).await["state"],"in_progress");
    set_history(&services,true,id(1));
    let path=services.dir.path().join("history.json");
    let mut entry:serde_json::Value=serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    entry["outcome"]=json!("failed");std::fs::write(&path,entry.to_string()).unwrap();
    assert_eq!(command(&mut child,&mut reader,"last_answer",json!({"goal_id":"goal"})).await,json!({"state":"failed","outcome":"failed"}));
    child.stdin.as_mut().unwrap().write_all(b"/last\n/live cli goal_selection\n").await.unwrap();
    let shown=until(&mut reader,"cli goal_selection\n").await;
    assert!(shown.contains("Latest interaction failed"),"{shown}");assert!(!shown.contains("Completed answer"),"{shown}");
    quit(&mut child).await;
}
#[tokio::test]
async fn canonical_queue_append_retains_unprepared_package_and_expected_goal(){
    use serde_json::json;
    let services=Services::new(vec![]).await;let mut child=services.launch().await;
    let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Goal: test").await;
    let result=command(&mut child,&mut reader,"queue_append",json!({"goal_id":"goal","queue_id":"queue-goal","prompt":"queued prompt"})).await;
    let invocation:TraceId=serde_json::from_value(result["invocation_id"].clone()).unwrap();
    quit(&mut child).await;let state=services.state.lock().unwrap();assert_eq!(state.submitted,0);assert_eq!(state.queued.len(),1);
    assert_eq!(state.queued[0].text,"queued prompt");assert_eq!(state.queued[0].invocation.payload["trace_id"],json!(invocation));
    assert_eq!(state.queued[0].invocation.payload["input"]["submission"]["path"],"queue");
}
#[tokio::test]
async fn retired_roots_and_wrong_instances_never_become_model_input(){
    use serde_json::json;
    let services=Services::new(vec![activity(1,true)]).await;let mut child=services.launch().await;
    let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Attached.").await;
    for command in ["/quit","/unknown-goal second","/unknown-stats history","/unknown-queue add prompt","/unknown-steer text"]{
        child.stdin.as_mut().unwrap().write_all(format!("{command}\n").as_bytes()).await.unwrap();until(&mut reader,"Unsupported command").await;
    }
    child.stdin.as_mut().unwrap().write_all(format!("/live --instance {} cli detach\n",id(99)).as_bytes()).await.unwrap();
    until(&mut reader,"No operation was invoked").await;
    command(&mut child,&mut reader,"goal_selection",json!({})).await;
    quit(&mut child).await;let state=services.state.lock().unwrap();assert_eq!(state.submitted,0);assert!(state.controls.is_empty()&&state.cancelled.is_empty());
}
async fn wait_for_steering(services: &Services, count: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while services.state.lock().unwrap().steered.len() < count {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.expect("steering delivery");
}
#[tokio::test]
async fn canonical_local_queries_survive_host_loss_without_replaying_work(){
    use serde_json::json;
    let services=Services::new(vec![activity(1,true)]).await;let mut child=services.launch().await;
    let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Attached.").await;
    services.availability.send((false,true)).unwrap();until(&mut reader,"Host connection lost").await;
    assert!(command(&mut child,&mut reader,"future_settings",json!({})).await["reasoning_effort_override"].is_null());
    child.stdin.as_mut().unwrap().write_all(b"offline prompt\n").await.unwrap();until(&mut reader,"this request was not sent").await;
    services.state.lock().unwrap().activities.clear();services.availability.send((true,true)).unwrap();
    until(&mut reader,"Host connection restored").await;
    command(&mut child,&mut reader,"goal_selection",json!({})).await;
    quit(&mut child).await;assert_eq!(services.state.lock().unwrap().submitted,0);
}
#[tokio::test]
async fn canonical_measurements_keep_producer_facts_and_drop_prior_goal_snapshot(){
    use serde_json::json;
    let services=Services::new(vec![activity(1,true)]).await;let mut child=services.launch().await;
    let mut reader=BufReader::new(child.stdout.take().unwrap());until(&mut reader,"Attached.").await;
    services.publish_surface("goal",id(1),"mrc-context",protocol::output::Kind::Data,"context.stats",json!({"history":{"items":3}}));
    let mut observed=false;
    for _ in 0..20 {
        let value=command(&mut child,&mut reader,"measurement",json!({"view":"history"})).await;
        if value["value"]["items"]==3 {assert_eq!(value["component"],"mrc-context");assert_eq!(value["observation_complete"],false);observed=true;break;}
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(observed);
    command(&mut child,&mut reader,"goal_select",json!({"goal":{"id":"other"}})).await;
    assert!(command(&mut child,&mut reader,"measurement",json!({"view":"history"})).await["value"].is_null());
    quit(&mut child).await;
}
