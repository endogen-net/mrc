//! A persistent authenticated phone session. Local native EOF closes only its
//! logical call/stream. Stable submission identities recover admission without
//! duplicating work; no answer synthesis or per-send preflight.
use crate::{
    bridge::{FRAME_LIMIT, Gateway},
    network::{self, Rejection},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, time::Duration};
use tokio::{
    io::{AsyncBufRead, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::mpsc,
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

pub trait NativeIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> NativeIo for T {}
pub type NativeReader = BufReader<Box<dyn NativeIo>>;

pub const NATIVE_LIMIT: usize = 36 * 1024 * 1024;
const MAX_CHANNELS: usize = 32;
pub type Events = mpsc::Sender<Value>;

#[derive(Debug)]
pub struct Error {
    pub code: String,
    pub forwarded: bool,
    pub native_reply: Option<Value>,
    pub diagnostic_id: Option<String>,
}
impl Error {
    pub fn new(code: impl Into<String>, forwarded: bool) -> Self {
        Self {
            code: code.into(),
            forwarded,
            native_reply: None,
            diagnostic_id: None,
        }
    }
    /// Local owner evidence goes to the existing Gateway journal, not Error.
    /// Never stringify native/parser errors: their messages may contain input.
    pub fn boundary(code:&str,forwarded:bool,phase:&str,facts:Value)->Self {
        let id=uuid::Uuid::new_v4().to_string();
        crate::network_log::write(json!({"component":"mrc-gateway","level":"warning","event":"native_boundary_failed","diagnostic_id":id,"reason":code,"phase":phase,"boundary_forwarded":forwarded,"facts":facts}));
        let mut error=Self::new(code,forwarded);error.diagnostic_id=Some(id);error
    }
    pub fn io(code:&str,forwarded:bool,phase:&str,path:Option<&Path>,error:&std::io::Error)->Self {
        use std::os::unix::ffi::OsStrExt;
        // These are fixed Log invariant messages, not arbitrary native text.
        let message=error.to_string();
        let internal_reason=match message.as_str(){"cursor unavailable"|"record length"|"record bound"=>Some(message.as_str()),_=>None};
        Self::boundary(code,forwarded,phase,json!({"io_kind":format!("{:?}",error.kind()),"os_error":error.raw_os_error(),"internal_reason":internal_reason,"resource_key":path.map(|p|crate::recovery::key(p.as_os_str().as_bytes()))}))
    }
    fn rejection(code:&str,error:Rejection)->Self {
        Self::boundary(code,true,error.stage,json!({"native_reason":error.code,"detail":error.facts}))
    }
    fn from_status(status:&Value)->Self {
        let mut error=Self::new(status["code"].as_str().unwrap_or("output_closed"),false);
        error.diagnostic_id=status["diagnostic_id"].as_str().map(str::to_owned);error
    }
    pub fn correlate(self,path:&Path,frame:&impl Serialize)->Self {
        if let Some(id)=&self.diagnostic_id {
            let frame=serde_json::to_value(frame).unwrap_or(Value::Null);
            let trace=frame.get("trace_id").and_then(Value::as_str).and_then(|s|s.parse::<uuid::Uuid>().ok()).map(|id|id.to_string());
            let request=frame.get("request_id").or_else(||frame.get("id")).and_then(Value::as_str).and_then(|s|s.parse::<uuid::Uuid>().ok()).map(|id|id.to_string());
            crate::network_log::write(json!({"component":"mrc-gateway","level":"warning","event":"native_failure_context","diagnostic_id":id,"resource_key":crate::recovery::key(path.as_os_str().as_encoded_bytes()),"native_trace_id":trace,"native_request_id":request,"forwarded":self.forwarded}));
        }
        self
    }
}

#[derive(Deserialize)]
pub struct Request {
    pub id: protocol::TraceId,
    pub epoch: String,
    #[serde(flatten)]
    pub op: Operation,
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Ping {},
    Call {
        route: String,
        frame: Value,
    },
    Stream {
        route: String,
        frame: Value,
    },
    Subscribe {
        session_id: String,
        receiver_id: String,
        #[serde(default)]
        cursor: u64,
    },
    Confirm {
        request_id: String,
    },
    Ack {
        stream_id: protocol::TraceId,
        cursor: u64,
    },
    Stop {
        stream_id: protocol::TraceId,
    },
}
fn recoverable_call(route: &str, frame: &Value) -> bool {
    route == "invoke" && matches!(frame["request"]["operation"].as_str(),
        Some("runtime_submit_goal" | "runtime_consolidate_goal"))
}

pub async fn emit(events: &Events, value: Value) -> Result<(), Error> {
    tokio::time::timeout(Duration::from_secs(20), events.send(value))
        .await
        .map_err(|_| Error::new("client_too_slow", false))?
        .map_err(|_| Error::new("session_closed", false))
}
pub async fn read(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Value, Error> {
    let bytes = network::frame(reader, NATIVE_LIMIT, "native")
        .await
        .map_err(|error| Error::rejection(if error.code == "transport_failed" { "native_read_failed" } else { "native_frame_invalid" }, error))?
        .ok_or_else(|| Error::boundary("native_connection_closed",true,"native",json!({"frame_bytes":0})))?;
    network::decode(&bytes, NATIVE_LIMIT, "native")
        .map_err(|error| Error::rejection("native_json_invalid",error))
}
pub async fn open(path: &Path, frame: &impl Serialize) -> Result<NativeReader, Error> {
    open_before_write(path, frame, || Ok(())).await.map_err(|e|e.correlate(path,frame))
}

/// Receipt owners commit their delivery intent after connecting, before any
/// request bytes can escape. A crash after this point must remain uncertain.
pub async fn open_before_write(
    path: &Path,
    frame: &impl Serialize,
    before_write: impl FnOnce() -> Result<(), Error>,
) -> Result<NativeReader, Error> {
    let mut bytes = serde_json::to_vec(frame).map_err(|_| Error::new("request_invalid", false))?;
    bytes.push(b'\n');
    if bytes.len() > NATIVE_LIMIT {
        return Err(Error::new("request_too_large", false));
    }
    #[cfg(test)]
    if let Some(mut socket) = crate::native_fixture::connect(path).await? {
        before_write()?;
        socket
            .write_all(&bytes)
            .await
            .map_err(|error| Error::io("native_write_failed",true,"native_write",Some(path),&error))?;
        return Ok(BufReader::new(socket));
    }
    let mut socket = tokio::time::timeout(Duration::from_secs(10), UnixStream::connect(path))
        .await
        .map_err(|_| Error::boundary("route_connect_timeout",false,"native_connect",json!({"resource_key":crate::recovery::key(path.as_os_str().as_encoded_bytes()),"timeout_seconds":10})))?
        .map_err(|error| Error::io("route_unavailable",false,"native_connect",Some(path),&error))?;
    before_write()?;
    tokio::time::timeout(Duration::from_secs(20), socket.write_all(&bytes))
        .await
        .map_err(|_| Error::boundary("native_write_timeout",true,"native_write",json!({"resource_key":crate::recovery::key(path.as_os_str().as_encoded_bytes()),"request_bytes":bytes.len(),"timeout_seconds":20})))?
        .map_err(|error| Error::io("native_write_failed",true,"native_write",Some(path),&error))?;
    Ok(BufReader::new(Box::new(socket)))
}
pub async fn exchange(path: &Path, frame: &impl Serialize) -> Result<Value, Error> {
    let mut reader = open(path, frame).await?;
    reply(&mut reader).await.map_err(|e|e.correlate(path,frame))
}
pub async fn reply(reader: &mut NativeReader) -> Result<Value, Error> {
    tokio::time::timeout(Duration::from_secs(120), read(reader))
        .await
        .map_err(|_| Error::boundary("native_reply_timeout",true,"native_reply",json!({"timeout_seconds":120})))?
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    #[tokio::test]
    async fn native_diagnostics_keep_cause_link_and_delivery_semantics() {
        let directory=tempfile::tempdir().unwrap();let path=directory.path().join("missing-native.sock");
        let error=exchange(&path,&json!({"request_id":"12345678-1234-4234-8234-123456789abc","secret":"credential-sentinel"})).await.unwrap_err();
        assert_eq!(error.code,"route_unavailable");assert!(!error.forwarded);assert!(error.diagnostic_id.is_some());
        let (client,mut server)=tokio::io::duplex(1024);server.write_all(b"{\"secret\":\"credential-sentinel\"").await.unwrap();server.shutdown().await.unwrap();
        let mut reader=BufReader::new(Box::new(client) as Box<dyn NativeIo>);
        let error=read(&mut reader).await.unwrap_err();assert_eq!(error.code,"native_frame_invalid");assert!(error.forwarded);assert!(error.diagnostic_id.is_some());
        let id=error.diagnostic_id.unwrap();let error=Error::from_status(&json!({"code":"native_frame_invalid","diagnostic_id":id}));
        assert_eq!(error.diagnostic_id.as_deref(),Some(id.as_str()));assert!(!error.forwarded);
    }
}

async fn write(writer: &mut (impl AsyncWrite + Unpin), value: &Value) -> Result<(), Rejection> {
    let mut bytes =
        serde_json::to_vec(value).map_err(|_| Rejection::new("session", "encode_failed"))?;
    bytes.push(b'\n');
    if bytes.len() > FRAME_LIMIT {
        return Err(Rejection::new("session", "frame_limit"));
    }
    tokio::time::timeout(Duration::from_secs(20), writer.write_all(&bytes))
        .await
        .map_err(|_| Rejection::new("session", "write_timeout"))?
        .map_err(|e| Rejection::io("session", &e))
}

pub async fn serve<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    gateway: &Gateway,
    reader: &mut R,
    writer: &mut W,
    stop: &CancellationToken,
) -> Result<(), Rejection> {
    let (control, mut replies) = mpsc::channel::<Value>(32);
    let (events, mut output) = mpsc::channel::<Value>(16);
    let lifetime = stop.child_token();
    let mut workers = JoinSet::new();
    let mut channels: HashMap<
        protocol::TraceId,
        (
            CancellationToken,
            tokio::sync::watch::Sender<u64>,
            Option<(String, String)>,
        ),
    > = HashMap::new();
    let input = async {
        loop {
            let bytes = tokio::select! {
                _=lifetime.cancelled()=>return Ok(()),
                result=tokio::time::timeout(network::INPUT_TIMEOUT,network::frame(reader,FRAME_LIMIT,"session"))=>result.map_err(|_|Rejection::new("session","heartbeat_timeout"))??,
            };
            let Some(bytes) = bytes else {
                return Ok(());
            };
            let request: Request = network::decode(&bytes, FRAME_LIMIT, "session")?;
            let id = request.id;
            // Local rejection of this attempt says nothing about an older
            // attempt of the same recovery identity (possibly before restart).
            let prior_delivery_possible = matches!(&request.op,
                Operation::Call { route, frame } if recoverable_call(route, frame));
            if request.epoch != gateway.epoch {
                emit(&control,json!({"type":"error","id":id,"code":"gateway_epoch_changed","forwarded":prior_delivery_possible})).await.map_err(|_|Rejection::new("session","output_closed"))?;
                continue;
            }
            match request.op {
                Operation::Ping {} => {
                    let _ = control.send(json!({"type":"pong","id":id})).await;
                }
                Operation::Confirm { request_id } => {
                    if let Some(path) = gateway.config.routes.get("invoke") {
                        let permit = match gateway.recovery.native_permit() {
                            Ok(permit) => permit,
                            Err(error) => {
                                let _ = control.send(json!({"type":"error","id":id,"code":error.code,"forwarded":false})).await;
                                continue;
                            }
                        };
                        let recovery = gateway.recovery.clone();
                        let path = path.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = recovery.confirmed(path, request_id).await;
                        });
                    }
                }
                Operation::Ack { stream_id, cursor } => {
                    if let Some((_, ack, _)) = channels.get(&stream_id) {
                        if cursor > *ack.borrow() {
                            ack.send_replace(cursor);
                        }
                    }
                }
                Operation::Stop { stream_id } => {
                    if let Some((token, _, feed)) = channels.remove(&stream_id) {
                        token.cancel();
                        if let Some((session, client)) = feed {
                            gateway.recovery.forget_feed(&session, &client);
                        }
                    }
                    let _ = control.send(json!({"type":"stopped","id":id})).await;
                }
                op => {
                    while let Some(joined) = workers.try_join_next() {
                        if let Ok(id) = joined {
                            channels.remove(&id);
                        }
                    }
                    if channels.contains_key(&id) || channels.len() >= MAX_CHANNELS {
                        let _=control.send(json!({"type":"error","id":id,"code":"channel_unavailable","forwarded":prior_delivery_possible})).await;
                        continue;
                    }
                    let token = lifetime.child_token();
                    let (ack, acknowledged) = tokio::sync::watch::channel(0);
                    let feed = if let Operation::Subscribe {
                        session_id,
                        receiver_id,
                        ..
                    } = &op
                    {
                        Some((session_id.clone(), receiver_id.clone()))
                    } else {
                        None
                    };
                    channels.insert(id, (token.clone(), ack, feed));
                    let routes = gateway.config.routes.clone();
                    let events = events.clone();
                    let control = control.clone();
                    let recovery = gateway.recovery.clone();
                    let output_replay = gateway.config.output_replay;
                    workers.spawn(async move {
                        let job=async {
                            match op {
                                Operation::Call{route,frame}=>{
                                    let durable=recoverable_call(&route,&frame);
                                    let path=routes.get(&route).ok_or_else(||Error::new("route_not_configured",durable))?.clone();
                                    // Detached native owner: losing a phone never aborts admission.
                                    let native=tokio::spawn(async move{if durable{recovery.call(path,frame).await}else{let _permit=recovery.native_permit()?;exchange(&path,&frame).await}});
                                    let reply=native.await.map_err(|_|Error::new("native_worker_failed",true))??;
                                    emit(&control,json!({"type":"reply","id":id,"frame":reply})).await
                                },
                                Operation::Stream{route,frame}=>{
                                    let _permit=recovery.native_permit()?;
                                    let path=routes.get(&route).ok_or_else(||Error::new("route_not_configured",false))?;
                                    let mut backend=open(path,&frame).await?;
                                    loop{let native=read(&mut backend).await?;emit(&events,json!({"type":"data","id":id,"frame":native})).await?;}
                                },
                                Operation::Subscribe{session_id,receiver_id,cursor}=>{
                                    if output_replay {
                                        let feed=recovery.feed(&routes,&session_id,&receiver_id)?;
                                        follow(feed,id,cursor,events,control.clone(),acknowledged).await
                                    } else {
                                        let _permit=recovery.collector_permit()?;
                                        crate::live::subscribe(&routes,&session_id,&receiver_id,id,cursor,events,control.clone(),acknowledged).await
                                    }
                                },
                                _=>unreachable!(),
                            }
                        };
                        tokio::select!{_=token.cancelled()=>{},result=job=>if let Err(error)=result{
                            let mut value=json!({"type":"error","id":id,"code":error.code,"forwarded":error.forwarded});
                            if let Some(reply)=error.native_reply {value["native_reply"]=reply;}
                            if let Some(diagnostic_id)=error.diagnostic_id {value["diagnostic_id"]=json!(diagnostic_id);}
                            let _=emit(&control,value).await;
                        }}
                        id
                    });
                }
            }
        }
    };
    let output = async {
        loop {
            tokio::select! {biased;
                _=lifetime.cancelled()=>return Ok(()),
                Some(value)=replies.recv()=>write(writer,&value).await?,
                Some(value)=output.recv()=>write(writer,&value).await?,
            }
        }
    };
    let result = tokio::select! {result=input=>result,result=output=>result};
    lifetime.cancel();
    workers.abort_all();
    while workers.join_next().await.is_some() {}
    result
}
pub(crate) async fn follow(
    feed: std::sync::Arc<crate::recovery::Feed>,
    id: protocol::TraceId,
    mut cursor: u64,
    events: Events,
    control: Events,
    mut ack: tokio::sync::watch::Receiver<u64>,
) -> Result<(), Error> {
    let mut state = feed.state.subscribe();
    while state.borrow()["type"] != "ready" {
        let status = state.borrow().clone();
        if status["fatal"] == true {
            return Err(Error::from_status(&status));
        }
        if let Some(code) = status["code"].as_str() {
            emit(&control, json!({"type":"stream_state","id":id,"live":false,"code":code,"diagnostic_id":status["diagnostic_id"]})).await?;
        }
        state
            .changed()
            .await
            .map_err(|_| Error::new("output_closed", false))?;
    }
    let mut ready = state.borrow().clone();
    ready["id"] = json!(id);
    let (first, end) = {
        let log = feed.log.lock().unwrap();
        (log.first(), log.end())
    };
    if cursor == 0 {
        cursor = first;
    }
    if cursor < first || cursor > end {
        return Err(Error::new("output_cursor_expired", false));
    }
    ready["cursor"] = json!(cursor);
    ready["output_replay"] = json!(true);
    emit(&control, ready).await?;
    let mut outstanding = std::collections::VecDeque::new();
    loop {
        let notified = feed.changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let accepted = *ack.borrow_and_update();
        if accepted > cursor {
            return Err(Error::new("output_ack_invalid", false));
        }
        while outstanding.front().is_some_and(|n| *n <= accepted) {
            outstanding.pop_front();
        }
        {
            let mut log=feed.log.lock().unwrap();
            log.acknowledge(accepted).map_err(|error| Error::io("recovery_storage_unavailable",false,"output_acknowledge",Some(log.directory()),&error))?;
        }
        if outstanding.len() < 8 {
            let next = {
                let log=feed.log.lock().unwrap();
                log.read(cursor).map_err(|error| Error::io("recovery_storage_unavailable",false,"output_read",Some(log.directory()),&error))?
            };
            if let Some((next, record)) = next {
                emit(
                    &events,
                    json!({"type":"data","id":id,"cursor":next,"record":record}),
                )
                .await?;
                cursor = next;
                outstanding.push_back(next);
                continue;
            }
        }
        tokio::select! {
            _=&mut notified=>{},
            result=ack.changed()=>{result.map_err(|_|Error::new("session_closed",false))?;},
            result=state.changed()=>{result.map_err(|_|Error::new("output_closed",false))?;let status=state.borrow().clone();if status["fatal"]==true{return Err(Error::from_status(&status));}let live=status["type"]=="ready";emit(&control,json!({"type":"stream_state","id":id,"live":live,"code":status["code"],"diagnostic_id":status["diagnostic_id"]})).await?;},
            _=feed.stop.cancelled()=>return Ok(()),
        }
    }
}
