//! A local MRC client for persistent, activity-scoped live observations.
//! A separate Host invocation owns the socket readers. The model tool is one-shot.
use futures_util::{StreamExt, stream};
use mrc_cli::client;
use protocol::{TraceId, output::Record, tools::Request};
use mrc_wire_host::host;
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    task::JoinSet,
    time::{Instant, sleep},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const NAME: &str = "mrc-tool-follow";
const CAP: i64 = 8 * 1024 * 1024;
const PAGE: usize = 512 * 1024;
const MAX_ITEMS: i64 = 8192;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    source_host: PathBuf,
    broker: PathBuf,
    supervisor: PathBuf,
    directory: PathBuf,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    handle: TraceId,
    invocation_id: TraceId,
    target_ids: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handle {
    handle: TraceId,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    handle: TraceId,
    #[serde(default)]
    after: i64,
    #[serde(default)]
    wait_ms: u32,
    after_status: Option<String>,
}
fn id() -> Value {
    json!({"type":"string","format":"uuid"})
}
fn tools() -> Vec<Value> {
    let op = |name: &str, description: &str, props: Value, required: Vec<&str>| {
        json!({"version":1,"name":name,"description":description,
      "parameters":{"type":"object","additionalProperties":false,"properties":props,"required":required}})
    };
    vec![
        op(
            "follow_open",
            "Start a live-only subscription to an exact running invocation and its named Broker receivers. Use a fresh UUID handle. Keep it if admission is uncertain. Poll follow_read for attachment status.",
            json!({"handle":id(),"invocation_id":id(),"target_ids":{"type":"array","minItems":1,"maxItems":16,"uniqueItems":true,"items":{"type":"string"}}}),
            vec!["handle", "invocation_id", "target_ids"],
        ),
        op(
            "follow_list",
            "Find the observation handles in this Wizard goal, including finished observers with unread output. Pass next_after to get the next page.",
            json!({"after":id()}),
            vec![],
        ),
        op(
            "follow_read",
            "Read events after the cursor. Zero begins at attachment. Pass next_after as after and status_cursor as after_status for the next read. Wait returns on data, a status change, exit, disconnection or deadline. Source exit and observation completion are separate facts.",
            json!({"handle":id(),"after":{"type":"integer","minimum":0},"after_status":{"type":"string"},"wait_ms":{"type":"integer","minimum":0,"maximum":30000}}),
            vec!["handle"],
        ),
        op(
            "follow_stop",
            "Stop only the observer. Its unread events remain available.",
            json!({"handle":id()}),
            vec!["handle"],
        ),
        op(
            "follow_release",
            "Discard this observer's private buffer once its worker has finished. Read any wanted events first.",
            json!({"handle":id()}),
            vec!["handle"],
        ),
    ]
}
fn config_schema() -> Value {
    let path = json!({"type":"string","minLength":1});
    json!({"type":"object","additionalProperties":false,"properties":{"source_host":path,"broker":path,"supervisor":path,"directory":path},"required":["source_host","broker","supervisor","directory"]})
}
fn discovery() -> Value {
    let empty = json!({"type":"object","additionalProperties":false});
    let mut definitions = tools();
    definitions.push(json!({"name":"describe_tools","parameters":empty}));
    let requests: Vec<_> = definitions
        .iter()
        .map(|d| {
            let mut s = protocol::schemas::request();
            s["properties"]["operation"] = json!({"const":d["name"]});
            s["properties"]["input"] = d["parameters"].clone();
            s["properties"]["config"] = if d["name"] == "describe_tools" {
                empty.clone()
            } else {
                config_schema()
            };
            s
        })
        .collect();
    json!({"discovery_version":2,"component":{"role":"tool","id":NAME,"version":env!("CARGO_PKG_VERSION"),"executable":NAME,"description":"Observe an exact Host activity through its Broker receivers."},
 "contracts":[{"owner":"follow","id":NAME,"version":1,"invocation":["invoke"],"transport":"json-lines","max_input_bytes":1048576,"max_output_bytes":2097152,
 "request":{"oneOf":requests},"configuration":{"anyOf":[config_schema(),empty]},"configuration_location":"config","response":protocol::schemas::product(),"execution":{"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},"messages":protocol::execution::ReportStream::new(),"budgets":{"required_delivery_ms":5000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584,"lifecycle":{"cancellation":"Observer lifetime is owned by the configured Host; open returns its explicit handle.","partial_output":"Stored events remain readable after a worker terminates."}}}}]})
}
fn ipc(e: mrc_cli::failure::Failure) -> Box<dyn std::error::Error> {
    format!("{} (effects uncertain: {})", e.code, e.uncertain).into()
}
async fn inspect(
    socket: &Path,
    id: TraceId,
) -> Result<(host::ActivityInfo, Vec<protocol::output::Target>)> {
    match client::control(
        socket,
        client::trace(),
        host::Command::Inspect { invocation_id: id },
    )
    .await
    .map_err(ipc)?
    {
        host::Reply::Activity {
            activity,
            output_targets,
            ..
        } if activity.invocation_id == id => Ok((activity, output_targets)),
        _ => Err("unexpected Host inspection".into()),
    }
}
fn path(cfg: &Config, id: TraceId) -> PathBuf {
    cfg.directory.join(id.to_string())
}
fn database(cfg: &Config, id: TraceId) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path(cfg, id).join("events.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    db.busy_timeout(Duration::from_secs(2))?;
    Ok(db)
}
fn create(cfg: &Config, open: &Open) -> Result<(Connection, fs::File)> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&cfg.directory)?;
    let stage = tempfile::Builder::new()
        .prefix(".opening-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&cfg.directory)?;
    let admission = fs::File::open(stage.path())?;
    admission.lock_shared()?;
    let db = Connection::open(stage.path().join("events.sqlite"))?;
    db.execute_batch("CREATE TABLE observation (phase TEXT, source TEXT, reason TEXT, invocation TEXT, targets TEXT, stopped INTEGER, sequence INTEGER, bytes INTEGER, dropped INTEGER);
 CREATE TABLE event (sequence INTEGER PRIMARY KEY, body BLOB NOT NULL);
 CREATE TABLE receiver_error (target TEXT PRIMARY KEY, detail TEXT NOT NULL);")?;
    db.execute(
        "INSERT INTO observation VALUES ('starting',NULL,NULL,?1,?2,0,0,0,0)",
        params![
            open.invocation_id.to_string(),
            serde_json::to_string(&open.target_ids)?
        ],
    )?;
    drop(db); // Reopen at the published path so SQLite journals use that path.
    let parent = fs::File::open(&cfg.directory)?;
    parent.lock()?;
    let dest = path(cfg, open.handle);
    if dest.try_exists()? {
        return Err("observation handle already exists".into());
    }
    fs::rename(stage.path(), dest)?;
    Ok((database(cfg, open.handle)?, admission))
}
fn phase(db: &Connection, state: &str, reason: Option<&str>) -> Result<()> {
    db.execute(
        "UPDATE observation SET phase=?1,reason=?2",
        params![state, reason],
    )?;
    Ok(())
}
fn append(db: &mut Connection, record: &Record) -> Result<()> {
    let bytes = serde_json::to_vec(record)?;
    let tx = db.transaction()?;
    let (seq, mut used): (i64, i64) =
        tx.query_row("SELECT sequence+1,bytes FROM observation", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let mut dropped = 0;
    if bytes.len() > PAGE {
        dropped = 1;
    } else {
        while used + bytes.len() as i64 > CAP
            || tx.query_row("SELECT count(*) FROM event", [], |r| r.get::<_, i64>(0))? >= MAX_ITEMS
        {
            let (old, size): (i64, i64) = tx.query_row(
                "SELECT sequence,length(body) FROM event ORDER BY sequence LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            tx.execute("DELETE FROM event WHERE sequence=?1", [old])?;
            used -= size;
            dropped += 1;
        }
        used += bytes.len() as i64;
        tx.execute("INSERT INTO event VALUES (?1,?2)", params![seq, bytes])?;
    }
    tx.execute(
        "UPDATE observation SET sequence=?1,bytes=?2,dropped=dropped+?3",
        params![seq, used, dropped],
    )?;
    tx.commit()?;
    Ok(())
}
fn summary(db: &Connection, handle: TraceId) -> Result<Value> {
    let (state, source, reason, invocation, targets, seq, dropped): (
        String,
        Option<String>,
        Option<String>,
        String,
        String,
        i64,
        i64,
    ) = db.query_row(
        "SELECT phase,source,reason,invocation,targets,sequence,dropped FROM observation",
        [],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        },
    )?;
    let mut stmt = db.prepare("SELECT target,detail FROM receiver_error ORDER BY target")?;
    let errors = stmt
        .query_map([], |r| {
            Ok(json!({"target":r.get::<_,String>(0)?,"detail":r.get::<_,String>(1)?}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(
        json!({"handle":handle,"phase":state,"source":source.map(|s|serde_json::from_str::<Value>(&s)).transpose()?,
 "status_cursor":format!("{state}/{}",errors.len()),"reason":reason,"invocation_id":invocation,"target_ids":serde_json::from_str::<Value>(&targets)?,"last_sequence":seq,"dropped_records":dropped,"receiver_errors":errors}),
    )
}
// Only a confirmed worker exit or an explicit Host not_found can settle an
// abandoned observation. Its source outcome and buffered events are independent.
async fn reconcile(cfg: &Config, id: TraceId, db: &Connection) -> Result<()> {
    let dir = fs::File::open(path(cfg, id))?;
    match dir.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(()), // opening, collecting, or being inspected
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    let ended: bool = db.query_row("SELECT phase='ended' FROM observation", [], |r| r.get(0))?;
    if ended {
        return Ok(());
    }
    let reply = client::control(
        &cfg.supervisor,
        client::trace(),
        host::Command::Inspect { invocation_id: id },
    )
    .await;
    settle_worker(db, id, reply)
}

fn settle_worker(
    db: &Connection,
    id: TraceId,
    reply: std::result::Result<host::Reply, mrc_cli::failure::Failure>,
) -> Result<()> {
    let reason = match reply {
        Ok(host::Reply::Activity { activity, .. }) if activity.invocation_id == id => {
            match activity.state {
                host::ActivityState::Exited | host::ActivityState::Interrupted => {
                    "observer exited without recording its final status"
                }
                _ => return Ok(()),
            }
        }
        Err(e) if e.code == "not_found" && !e.uncertain => {
            "observer interrupted: supervising Host no longer knows this invocation"
        }
        Err(e) => return Err(ipc(e)),
        _ => return Err("unexpected supervising Host inspection".into()),
    };
    db.execute(
        "UPDATE observation SET phase='ended',reason=?1 WHERE phase!='ended'",
        [reason],
    )?;
    Ok(())
}

async fn list(cfg: &Config, after: Option<TraceId>) -> Result<Value> {
    let cursor = after.map(|id| id.to_string()).unwrap_or_default();
    let entries = match fs::read_dir(&cfg.directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(json!({"observations":[],"next_after":null}));
        }
        Err(e) => return Err(e.into()),
    };
    let mut ids = BTreeSet::new();
    for entry in entries {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if id > cursor && id.parse::<TraceId>().is_ok() && kind.is_dir() {
            ids.insert(id);
            if ids.len() > 65 {
                ids.pop_last();
            }
        }
    }
    let more = ids.len() > 64;
    let ids: Vec<_> = ids.into_iter().take(64).collect();
    let next = if more { ids.last().cloned() } else { None };
    let observations: Vec<_> = stream::iter(ids)
        .map(|name| async move {
            let id = name.parse::<TraceId>().expect("validated observer ID");
            let result: Result<Value> = async {
                let db = database(cfg, id)?;
                let status = reconcile(cfg, id, &db).await;
                let mut view = summary(&db, id)?;
                if let Err(e) = status {
                    view["worker_status_error"] = json!(e.to_string());
                }
                Ok(view)
            }
            .await;
            match result {
                Ok(view) => Some(view),
                Err(_) if matches!(path(cfg, id).try_exists(), Ok(false)) => None,
                Err(e) => Some(json!({"handle":id,"phase":"unreadable","reason":e.to_string()})),
            }
        })
        .buffered(8)
        .filter_map(std::future::ready)
        .collect()
        .await;
    Ok(json!({"observations":observations,"next_after":next}))
}

fn snapshot(db: &mut Connection, page: &Page) -> Result<Value> {
    let tx = db.transaction()?;
    let mut view = summary(&tx, page.handle)?;
    let seq = view["last_sequence"]
        .as_i64()
        .ok_or("invalid observed sequence")?;
    if page.after < 0 || page.after > seq {
        return Err(invalid("cursor exceeds observed sequence").into());
    }
    let mut cursor = page.after;
    let mut events = Vec::new();
    let mut size = 0;
    let mut more = false;
    {
        let mut stmt = tx.prepare(
            "SELECT sequence,body FROM event WHERE sequence>?1 ORDER BY sequence LIMIT 129",
        )?;
        let mut rows = stmt.query([page.after])?;
        while let Some(row) = rows.next()? {
            let data: Vec<u8> = row.get(1)?;
            if events.len() >= 128 || size + data.len() > PAGE {
                more = true;
                break;
            }
            size += data.len();
            cursor = row.get(0)?;
            events
                .push(json!({"sequence":cursor,"record":serde_json::from_slice::<Value>(&data)?}));
        }
    }
    if !more {
        cursor = seq
    }
    tx.commit()?;
    view["next_after"] = json!(cursor);
    view["missing_in_page"] = json!(cursor - page.after - events.len() as i64);
    view["events"] = Value::Array(events);
    view["more"] = json!(more);
    view["coverage"] = json!("from attachment; stream completeness unconfirmed");
    Ok(view)
}
async fn collect(cfg: &Config, open: &Open, db: &mut Connection) -> Result<()> {
    let (activity, targets) = inspect(&cfg.source_host, open.invocation_id).await?;
    if activity.state != host::ActivityState::Running
        && activity.state != host::ActivityState::Cancelling
    {
        record_exit(db, &activity)?;
        return Err("source is no longer running".into());
    }
    let (send, recv) = mpsc::channel(16);
    let mut readers = JoinSet::new();
    for name in &open.target_ids {
        let target = targets
            .iter()
            .find(|t| &t.id == name)
            .ok_or("receiver was not selected at admission")?;
        let mut reader = client::follow_receiver(&cfg.broker, target)
            .await
            .map_err(ipc)?;
        let tx = send.clone();
        let target_id = name.clone();
        let trace = open.invocation_id;
        readers.spawn(async move {
            loop {
                match client::next_output(&mut reader).await {
                    Ok(event) if event.target_id == target_id => {
                        if event.trace_id == trace && tx.send(Ok(event)).await.is_err() {
                            break;
                        }
                    }
                    _ => {
                        let _ = tx.send(Err(target_id.clone())).await;
                        break;
                    }
                }
            }
        });
    }
    drop(send);
    collect_attached(db, readers, recv, || {
        inspect(&cfg.source_host, open.invocation_id)
    })
    .await
}

/// The Host reports process settlement independently of the live output readers.
async fn collect_attached<F, Fut>(
    db: &mut Connection,
    mut readers: JoinSet<()>,
    mut recv: mpsc::Receiver<std::result::Result<Record, String>>,
    mut inspect_source: F,
) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(host::ActivityInfo, Vec<protocol::output::Target>)>>,
{
    phase(db, "attached", None)?;
    let mut poll = tokio::time::interval(Duration::from_millis(200));
    let mut exit_deadline = None;
    let stop_reason = loop {
        tokio::select! {
            event = recv.recv() => {
                match event {
                    Some(event) => record_event(db, event)?,
                    None => {
                        if exit_deadline.is_none() {
                            // A receiver may close just as the source exits.
                            if let Ok((current, _)) = inspect_source().await {
                                record_exit(db, &current)?;
                            }
                        }
                        break "all receivers closed".to_owned();
                    }
                }
            }
            _ = poll.tick() => {
                let stopped = db.query_row("SELECT stopped FROM observation", [], |row| row.get::<_,bool>(0))?;
                if stopped {
                    break "observation stopped by caller".to_owned();
                }
                if let Some(end) = exit_deadline {
                    if Instant::now() >= end {
                        break "post-exit drain deadline; shared receivers have no per-run EOF".to_owned();
                    }
                } else {
                    match inspect_source().await {
                        Ok((current, _)) => {
                            if record_exit(db, &current)? {
                                exit_deadline = Some(Instant::now() + Duration::from_secs(2));
                            }
                        }
                        Err(error) => break format!("source Host inspection failed: {error}"),
                    }
                }
            }
        }
    };
    // Preserve every event already delivered to this collector, including the
    // queue tail when the timer or source-exit branch won the final select.
    readers.abort_all();
    while let Some(event) = recv.recv().await {
        record_event(db, event)?;
    }
    phase(db, "ended", Some(&stop_reason))
}

fn record_exit(db: &Connection, activity: &host::ActivityInfo) -> Result<bool> {
    let ended = matches!(
        activity.state,
        host::ActivityState::Exited | host::ActivityState::Interrupted
    );
    if ended {
        db.execute(
            "UPDATE observation SET source=?1,phase='draining'",
            [serde_json::to_string(activity)?],
        )?;
    }
    Ok(ended)
}

fn record_event(db: &mut Connection, event: std::result::Result<Record, String>) -> Result<()> {
    match event {
        Ok(record) => append(db, &record),
        Err(target) => {
            db.execute(
                "INSERT OR REPLACE INTO receiver_error VALUES (?1,?2)",
                params![target, "disconnected or invalid record"],
            )?;
            Ok(())
        }
    }
}
fn invalid(message: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

async fn invoke(req: &Request, worker: bool) -> Result<Value> {
    if !worker && req.operation == "describe_tools" {
        if req.input != json!({}) || req.config != json!({}) {
            return Err(invalid("describe_tools requires empty input and configuration").into());
        }
        return Ok(json!({"tools":tools()}));
    }
    let cfg: Config = serde_json::from_value(req.config.clone()).map_err(invalid)?;
    if [
        &cfg.source_host,
        &cfg.supervisor,
        &cfg.broker,
        &cfg.directory,
    ]
    .iter()
    .any(|p| !p.is_absolute())
    {
        return Err(invalid("absolute follow bindings required").into());
    }
    let invalid_input = |_| {
        let op = if req.operation == "collect" { "follow_open" } else { req.operation.as_str() };
        let message = tools().iter().find(|d| d["name"] == op)
            .and_then(|d| protocol::tools::argument_hint(&req.input, &d["parameters"]));
        invalid(message.unwrap_or_else(|| "Invalid follow arguments. Supply UUIDs for observation identifiers.".into()))
    };
    match req.operation.as_str() {
        "follow_open" | "collect" => {
            let open: Open = serde_json::from_value(req.input.clone()).map_err(invalid_input)?;
            if open.target_ids.is_empty()
                || open.target_ids.len() > 16
                || open.target_ids.iter().collect::<BTreeSet<_>>().len() != open.target_ids.len()
            {
                return Err(invalid("select one to sixteen distinct receivers").into());
            }
            for id in &open.target_ids {
                protocol::output::identifier(id).map_err(invalid)?;
            }
            if worker {
                if req.operation != "collect" || req.trace_id != open.handle {
                    return Err(invalid("worker correlation mismatch").into());
                }
                let lifetime = fs::File::open(path(&cfg, open.handle))?;
                lifetime.lock_shared()?;
                let mut db = database(&cfg, open.handle)?;
                let starting: bool =
                    db.query_row("SELECT phase='starting' FROM observation", [], |r| r.get(0))?;
                if !starting {
                    return Err("observation is no longer starting".into());
                }
                if let Err(e) = collect(&cfg, &open, &mut db).await {
                    phase(&db, "ended", Some(&e.to_string()))?;
                    return Err(e);
                }
                return Ok(json!({"handle":open.handle}));
            }
            if req.operation != "follow_open" {
                return Err(invalid("invalid operation").into());
            }
            let (db, _admission) = create(&cfg, &open)?;
            let invocation = serde_json::from_value(
                json!({"endpoint":{"command":env::current_exe()?,"args":["collect"]},
 "payload":{"protocol":"mrc-component","version":1,"trace_id":open.handle,"operation":"collect","config":cfg,"input":open}}),
            )?;
            let reply = client::control(
                &cfg.supervisor,
                open.handle,
                host::Command::Submit {
                    invocation,
                    session_id: None,
                    mailbox: false,
                    required_registrations: vec![],
                },
            )
            .await;
            match reply {
                Ok(host::Reply::Submitted { invocation_id }) if invocation_id == open.handle => {
                    Ok(json!({"handle":open.handle,"status":"admitted","invocation_id":open.invocation_id}))
                }
                Err(error) if !error.uncertain => {
                    phase(&db, "ended", Some("observer admission failed"))?;
                    Err(ipc(error))
                }
                _ => Err("observer admission uncertain; inspect the supplied handle before another attempt".into()),
            }
        }
        "follow_list" if !worker => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct List {
                after: Option<TraceId>,
            }
            let query: List = serde_json::from_value(req.input.clone()).map_err(invalid_input)?;
            list(&cfg, query.after).await
        }
        "follow_read" if !worker => {
            let page: Page = serde_json::from_value(req.input.clone()).map_err(invalid_input)?;
            if page.wait_ms > 30000 {
                return Err(invalid("wait_ms exceeds 30000").into());
            }
            let mut db = database(&cfg, page.handle)?;
            let end = Instant::now() + Duration::from_millis(page.wait_ms.into());
            let mut checked = None;
            let mut status = page.after_status.clone();
            loop {
                let mut error = None;
                if checked.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(1)) {
                    error = reconcile(&cfg, page.handle, &db).await.err();
                    checked = Some(Instant::now());
                }
                let mut value = snapshot(&mut db, &page)?;
                if let Some(e) = error {
                    value["worker_status_error"] = json!(e.to_string());
                    return Ok(value);
                }
                let current = value["status_cursor"]
                    .as_str()
                    .ok_or("missing observation status")?;
                if status.as_deref().is_some_and(|known| known != current)
                    || (status.is_none()
                        && (value["phase"] == "draining"
                            || value["receiver_errors"]
                                .as_array()
                                .is_some_and(|v| !v.is_empty())))
                    || value["phase"] == "ended"
                    || value["next_after"] != page.after
                    || Instant::now() >= end
                {
                    return Ok(value);
                }
                if status.is_none() {
                    status = Some(current.to_owned());
                }
                sleep(Duration::from_millis(50).min(end.saturating_duration_since(Instant::now())))
                    .await;
            }
        }
        "follow_stop" | "follow_release" if !worker => {
            let h: Handle = serde_json::from_value(req.input.clone()).map_err(invalid_input)?;
            let directory = fs::File::open(path(&cfg, h.handle))?;
            let identity = directory.metadata()?;
            let db = database(&cfg, h.handle)?;
            if req.operation == "follow_stop" {
                db.execute("UPDATE observation SET stopped=1", [])?;
                return Ok(json!({"stop_requested":true,"handle":h.handle}));
            }
            reconcile(&cfg, h.handle, &db).await?;
            let ended: bool =
                db.query_row("SELECT phase='ended' FROM observation", [], |r| r.get(0))?;
            if !ended {
                return Err("observer still active".into());
            }
            drop(db);
            let dir = path(&cfg, h.handle);
            let parent = fs::File::open(&cfg.directory)?;
            parent.lock()?;
            let current = fs::metadata(&dir)?;
            if current.dev() != identity.dev() || current.ino() != identity.ino() {
                return Err("observation changed during release".into());
            }
            let retired = tempfile::Builder::new()
                .prefix(".releasing-")
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(&cfg.directory)?;
            fs::rename(&dir, retired.path().join("observation"))?;
            drop(parent);
            retired.close()?;
            Ok(json!({"released":h.handle}))
        }
        _ => Err(invalid("unknown observer operation").into()),
    }
}
fn report(req: Option<&Request>, error: &str, rejected: bool) {
    let ctx = mrc_reporting::Reporter::new(NAME, env!("CARGO_PKG_VERSION")).context(
        req.map(|r| r.trace_id),
        req.and_then(|r| r.request_id.clone()),
        req.map(|r| r.operation.clone()),
    );
    let _ = ctx.error(
        if rejected {
            "invalid_request"
        } else {
            "dependency_error"
        },
        "Live observation could not complete",
        json!({"detail":error}).as_object().unwrap().clone(),
        Some(if rejected {
            protocol::message::ErrorOutcome::Rejected
        } else {
            protocol::message::ErrorOutcome::Failed
        }),
        false,
    );
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(code) = mrc_invocation::observation::initialize(NAME, env!("CARGO_PKG_VERSION")) {
        std::process::exit(code)
    }
    let args: Vec<String> = env::args().skip(1).collect();
    if args == ["describe", "--json"] {
        println!("{}", discovery());
        return;
    }
    if args == ["--help"] {
        println!("mrc-tool-follow describe --json | invoke");
        return;
    }
    if args == ["--version"] {
        println!("{NAME} {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let worker = args == ["collect"];
    if !worker && args != ["invoke"] {
        report(None, "invalid arguments", true);
        std::process::exit(2)
    }
    let mut bytes = Vec::new();
    use io::BufRead;
    let read = io::stdin().lock().take(1048577).read_until(b'\n', &mut bytes);
    let req = match read
        .ok()
        .map(|_| bytes.strip_suffix(b"\n").unwrap_or(&bytes))
        .and_then(|frame| protocol::codec::decode::<Request>(frame, 1048576).ok())
    {
        Some(req) => req,
        None => {
            report(None, "invalid request", true);
            std::process::exit(2)
        }
    };
    let (result, status) = match invoke(&req, worker).await {
        Ok(val) => (val, 0),
        Err(e) => {
            let rejected = e
                .downcast_ref::<io::Error>()
                .is_some_and(|err| err.kind() == io::ErrorKind::InvalidInput);
            let code = if rejected {
                "invalid_request"
            } else {
                "dependency_error"
            };
            report(Some(&req), &e.to_string(), rejected);
            (
                json!({"result_complete":false,"error":{"code":code,"message":e.to_string()}}),
                if rejected { 2 } else { 1 },
            )
        }
    };
    let mut product =
        json!({"protocol":"mrc-component","version":1,"trace_id":req.trace_id,"result":result});
    if let Some(id) = req.request_id {
        product["request_id"] = json!(id);
    }
    let publisher = mrc_output::Publisher::new(
        &req.output_targets,
        req.trace_id,
        NAME,
        mrc_reporting::instance_id(),
    );
    publisher.emit(protocol::output::Kind::Result, &product);
    if req.result_delivery.is_stdout() {
        // Own a duplicate descriptor; a stalled reader cannot hold up this one-shot process.
        use std::os::fd::AsFd;
        let (sent, received) = std::sync::mpsc::sync_channel(1);
        let Ok(fd) = io::stdout().as_fd().try_clone_to_owned() else {
            std::process::exit(3)
        };
        std::thread::spawn(move || {
            let _ = sent.send(writeln!(fs::File::from(fd), "{product}"));
        });
        if !matches!(received.recv_timeout(Duration::from_secs(5)), Ok(Ok(()))) {
            std::process::exit(3)
        }
    }
    drop(publisher);
    std::process::exit(if mrc_reporting::delivery_failed() {
        3
    } else {
        status
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_contract_and_model_tools_decode() {
        let bytes = serde_json::to_vec(&discovery()).unwrap();
        protocol::codec::decode::<protocol::Discovery>(&bytes, bytes.len()).unwrap();
        for d in tools() {
            protocol::codec::decode::<protocol::tools::Description>(
                &serde_json::to_vec(&d).unwrap(),
                16384,
            )
            .unwrap();
        }
    }

    #[tokio::test]
    async fn unread_tail_and_gaps_survive_worker_exit_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            directory: dir.path().join("only-this-goal"),
            broker: "/b".into(),
            source_host: "/h".into(),
            supervisor: "/w".into(),
        };
        let open = Open {
            handle: client::trace(),
            invocation_id: client::trace(),
            target_ids: vec!["progress".into()],
        };
        let (mut db, _admission) = create(&cfg, &open).unwrap();
        assert!(create(&cfg, &open).is_err());
        assert_eq!(
            list(&cfg, None).await.unwrap()["observations"][0]["invocation_id"],
            json!(open.invocation_id)
        );
        let event = |s: &str| -> Record {
            serde_json::from_value(json!({"protocol":"mrc-output","version":2,"trace_id":open.invocation_id,"timestamp_ms":1,"target_id":"progress","component":"example","instance_id":"example","kind":"diagnostic","surface":"diagnostic","values":{"":s}})).unwrap()
        };
        append(&mut db, &event("early")).unwrap();
        append(&mut db, &event(&"x".repeat(PAGE))).unwrap();
        append(&mut db, &event("final diagnostic")).unwrap();
        db.execute(
            "UPDATE observation SET source=?1",
            [r#"{"state":"exited"}"#],
        )
        .unwrap();
        phase(&db, "ended", Some("drained")).unwrap();
        drop(db);
        let mut reopened = database(&cfg, open.handle).unwrap();
        let page = Page {
            handle: open.handle,
            after: 1,
            wait_ms: 0,
            after_status: None,
        };
        let view = snapshot(&mut reopened, &page).unwrap();
        assert_eq!(
            view["events"][0]["record"]["values"][""],
            "final diagnostic"
        );
        assert_eq!(view["next_after"], 3);
        assert_eq!(view["missing_in_page"], 1);
        assert_eq!(view["dropped_records"], 1);
        assert_eq!(view["source"]["state"], "exited");
        assert_eq!(view["phase"], "ended");
        assert_eq!(snapshot(&mut reopened, &page).unwrap(), view);
    }

    fn observation(temp: &tempfile::TempDir) -> (Config, Open) {
        let cfg = Config {
            directory: temp.path().join("observations"),
            broker: "/b".into(),
            source_host: "/h".into(),
            supervisor: temp.path().join("absent-supervisor"),
        };
        let open = Open {
            handle: client::trace(),
            invocation_id: client::trace(),
            target_ids: vec!["one".into(), "two".into()],
        };
        (cfg, open)
    }
    fn request(cfg: &Config, op: &str, input: Value) -> Request {
        serde_json::from_value(
            json!({"protocol":"mrc-component","version":1,"trace_id":client::trace(),
            "operation":op,"input":input,"config":cfg}),
        )
        .unwrap()
    }
    #[tokio::test]
    async fn broken_handle_does_not_obscure_a_healthy_observer() {
        let temp = tempfile::tempdir().unwrap();
        let (cfg, open) = observation(&temp);
        let (_db, _opening) = create(&cfg, &open).unwrap();
        let damaged = client::trace();
        fs::create_dir(path(&cfg, damaged)).unwrap();
        fs::write(
            path(&cfg, damaged).join("events.sqlite"),
            b"damaged database",
        )
        .unwrap();
        let missing = client::trace();
        fs::create_dir(path(&cfg, missing)).unwrap();
        fs::create_dir(cfg.directory.join(".opening-fixture")).unwrap();
        let result = list(&cfg, None).await.unwrap();
        let rows = result["observations"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for id in [damaged, missing] {
            assert!(rows.iter().any(|r| r["handle"] == json!(id)
                && r["phase"] == "unreadable"
                && r["reason"].is_string()));
        }
        assert!(rows.iter().any(|r| r["handle"] == json!(open.handle)
            && r["phase"] == "starting"
            && r.get("worker_status_error").is_none()));
    }

    #[tokio::test]
    async fn restart_preserves_the_tail_and_requires_a_definite_worker_outcome_for_release() {
        use mrc_cli::failure::Failure;
        let temp = tempfile::tempdir().unwrap();
        let (cfg, open) = observation(&temp);
        let (mut db, opening) = create(&cfg, &open).unwrap();
        phase(&db, "attached", None).unwrap();
        let event=serde_json::from_value(json!({"protocol":"mrc-output","version":2,"trace_id":open.invocation_id,
            "timestamp_ms":1,"target_id":"one","component":"fixture","instance_id":"fixture","kind":"diagnostic",
            "surface":"diagnostic","values":{"":"tail before restart"}})).unwrap();
        append(&mut db, &event).unwrap();
        drop(opening);
        let read = request(&cfg, "follow_read", json!({"handle":open.handle}));
        let release = request(&cfg, "follow_release", json!({"handle":open.handle}));
        let uncertain = invoke(&read, false).await.unwrap();
        assert_eq!(uncertain["phase"], "attached");
        assert!(uncertain["worker_status_error"].is_string());
        assert!(invoke(&release, false).await.is_err());
        assert!(settle_worker(&db, open.handle, Err(Failure::new("not_found", true))).is_err());
        assert_eq!(summary(&db, open.handle).unwrap()["phase"], "attached");
        settle_worker(&db, open.handle, Err(Failure::new("not_found", false))).unwrap();
        let ended = invoke(&read, false).await.unwrap();
        assert_eq!(ended["phase"], "ended");
        assert!(ended["reason"].as_str().unwrap().contains("interrupted"));
        assert!(ended["source"].is_null());
        assert_eq!(
            ended["events"][0]["record"]["values"][""],
            "tail before restart"
        );
        drop(db);
        invoke(&release, false).await.unwrap();
        assert!(!path(&cfg, open.handle).exists());
    }

    #[tokio::test(start_paused = true)]
    async fn status_changes_wake_reads_without_advancing_the_event_cursor() {
        let temp = tempfile::tempdir().unwrap();
        let (cfg, open) = observation(&temp);
        let (mut db, _worker) = create(&cfg, &open).unwrap();
        phase(&db, "attached", None).unwrap();
        let mut status = summary(&db, open.handle).unwrap()["status_cursor"].clone();
        for disconnect in [true, false] {
            let read = request(
                &cfg,
                "follow_read",
                json!({"handle":open.handle,"after":0,"after_status":status,"wait_ms":30000}),
            );
            let started = Instant::now();
            let (result, ()) = tokio::join!(invoke(&read, false), async {
                sleep(Duration::from_millis(110)).await;
                if disconnect {
                    record_event(&mut db, Err("one".into())).unwrap();
                } else {
                    let activity =
                        serde_json::from_value(json!({"invocation_id":open.invocation_id,
                        "state":"exited","session_id":null,"result":null}))
                        .unwrap();
                    assert!(record_exit(&db, &activity).unwrap());
                }
            });
            let result = result.unwrap();
            assert!(started.elapsed() < Duration::from_secs(1));
            assert_eq!(result["next_after"], 0);
            assert_eq!(result["receiver_errors"][0]["target"], "one");
            assert_ne!(result["status_cursor"], status);
            status = result["status_cursor"].clone();
        }
        let read = request(
            &cfg,
            "follow_read",
            json!({"handle":open.handle,"after_status":status,"wait_ms":100}),
        );
        let started = Instant::now();
        assert_eq!(invoke(&read, false).await.unwrap()["status_cursor"], status);
        assert!(started.elapsed() >= Duration::from_millis(100));
    }

    #[tokio::test(start_paused = true)]
    async fn source_exit_drains_other_receivers_despite_a_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            directory: dir.path().join("scope"),
            broker: "/b".into(),
            source_host: "/h".into(),
            supervisor: "/w".into(),
        };
        let open = Open {
            handle: client::trace(),
            invocation_id: client::trace(),
            target_ids: vec!["diagnostics".into(), "text".into()],
        };
        let (mut db, _admission) = create(&cfg, &open).unwrap();
        let (tx, rx) = mpsc::channel(4);
        let mut readers = JoinSet::new();
        let trace = open.invocation_id;
        readers.spawn(async move {
            tx.send(Err("text".to_string())).await.unwrap();
            sleep(Duration::from_millis(450)).await;
            let last:Record=serde_json::from_value(json!({"protocol":"mrc-output","version":2,"trace_id":trace,
            "timestamp_ms":1,"target_id":"diagnostics","component":"fixture","instance_id":"fixture",
            "kind":"diagnostic","surface":"diagnostic","values":{"":"final diagnostic"}})).unwrap();
            tx.send(Ok(last)).await.unwrap();
            // Shared receivers stay open after a single Run exits.
            std::future::pending::<()>().await;
        });
        collect_attached(&mut db, readers, rx, || async {
            let activity = serde_json::from_value(
                json!({"invocation_id":trace,"state":"exited","session_id":null,"result":null}),
            )?;
            Ok((activity, vec![]))
        })
        .await
        .unwrap();
        let view = snapshot(
            &mut db,
            &Page {
                handle: open.handle,
                after: 0,
                wait_ms: 0,
                after_status: None,
            },
        )
        .unwrap();
        assert_eq!(view["phase"], "ended");
        assert_eq!(view["receiver_errors"][0]["target"], "text");
        assert_eq!(view["source"]["state"], "exited");
        assert_eq!(
            view["events"][0]["record"]["values"][""],
            "final diagnostic"
        );
        assert_eq!(view["missing_in_page"], 0);
    }
}
