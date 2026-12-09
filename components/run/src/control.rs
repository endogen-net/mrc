//! Execution-side input mailbox. No interface owns accepted steering.
use crate::core_contract::Failure;
use mrc_wire_session::run::ControlMessage;
use ::protocol::{
    TraceId,
    interfaces::mailbox as wire,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};
use tokio_util::sync::CancellationToken;
#[allow(async_fn_in_trait)]
pub trait Input {
    async fn read(
        &mut self,
        finish: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<ControlMessage>, Failure>;
    async fn wait(&mut self, known:Vec<TraceId>, cancel:&CancellationToken)->Result<Vec<ControlMessage>,Failure>;
    async fn position(&mut self,_value:serde_json::Value)->Result<(),Failure>{Ok(())}
    async fn ack(&mut self, ids: Vec<TraceId>, cancel: &CancellationToken) -> Result<(), Failure>;
}
pub struct Disabled;
impl Input for Disabled {
    async fn read(
        &mut self,
        _: bool,
        _: &CancellationToken,
    ) -> Result<Vec<ControlMessage>, Failure> {
        Ok(vec![])
    }
    async fn wait(&mut self,_known:Vec<TraceId>,cancel:&CancellationToken)->Result<Vec<ControlMessage>,Failure>{
        cancel.cancelled().await;
        Err(Failure::new("cancelled"))
    }
    async fn ack(&mut self, _: Vec<TraceId>, _: &CancellationToken) -> Result<(), Failure> {
        Ok(())
    }
}
#[derive(Clone)]
pub struct Mailbox {
    answered: Option<tokio::sync::watch::Receiver<()>>,
    finishing: Option<tokio::sync::watch::Sender<bool>>,
    socket: Option<std::path::PathBuf>,
    id: TraceId,
    mailbox_id:Option<wire::Reference>,
    invalid: bool,
    described: bool,
}
impl Mailbox {
    pub fn selected(selection:Option<protocol::interfaces::mailbox::Binding>,id:TraceId)->Self {
        Self{answered:None,finishing:None,mailbox_id:selection.as_ref().map(|s|s.mailbox_id),described:false,invalid:selection.as_ref().is_some_and(|s|s.invocation_id!=id),socket:selection.map(|s|s.socket_path.into()),id}
    }
    async fn command(&self, command: wire::Command) -> Result<wire::Reply, Failure> {
        self.command_with(command, &mrc_reporting::Reporter::new("mrc-run", env!("CARGO_PKG_VERSION")), std::time::Duration::from_secs(5)).await
    }
    async fn command_with(&self, command: wire::Command, reporter: &mrc_reporting::Reporter, deadline: std::time::Duration) -> Result<wire::Reply, Failure> {
        let operation_name = match &command {
            wire::Command::PublishDescription{..}=>"describe_controls",
            wire::Command::PublishPosition{..}=>"publish_position",
            wire::Command::Respond{..}=>"respond",
            wire::Command::WaitRead{..}|wire::Command::Read{ .. } => "read_controls",
            wire::Command::Ack{ .. } => "ack_controls",
            wire::Command::Close{ .. } => "close_controls",
            _ => unreachable!("Run only issues mailbox commands"),
        };
        let request = wire::Request {
            request_id:uuid::Uuid::new_v4().to_string().parse().expect("UUID"),protocol: wire::Protocol::MrcMailbox,
            version: wire::VERSION,
            trace_id: self.id,
            command,
        };
        let context = reporter.context(Some(self.id), Some(request.request_id.to_string()), Some(operation_name.into()));
        if self.invalid {
            return Err(control_failure(&context, "selection", serde_json::json!({"reason":"control invocation differs from Run"}), None));
        }
        let socket = self.socket.as_ref().ok_or_else(|| control_failure(&context, "selection", serde_json::json!({"reason":"no control endpoint selected"}), None))?;
        let expects_ack = matches!(request.command, wire::Command::Respond{..} | wire::Command::PublishPosition{..} | wire::Command::PublishDescription{..} | wire::Command::Ack{ .. } | wire::Command::Close{ .. });
        let mut bytes = ::protocol::codec::encode(&request, wire::MAX_FRAME)
            .map_err(|error| control_failure(&context, "encode", serde_json::json!({}), Some(&error)))?;
        bytes.push(b'\n');
        let mut phase = "connect";
        let operation = async {
            let mut stream = UnixStream::connect(socket)
                .await
                .map_err(|error| control_failure(&context, "connect", serde_json::json!({}), Some(&error)))?;
            phase = "write";
            stream.write_all(&bytes).await
                .map_err(|error| control_failure(&context, "write", serde_json::json!({}), Some(&error)))?;
            phase = "read";
            let mut reader = BufReader::new(stream);
            let mut bytes = Vec::new();
            loop {
                let chunk = reader.fill_buf().await
                    .map_err(|error| control_failure(&context, "read", serde_json::json!({"received_bytes":bytes.len()}), Some(&error)))?;
                if chunk.is_empty() {
                    let error = std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "Mailbox closed before a complete control reply");
                    return Err(control_failure(&context, "read", serde_json::json!({"received_bytes":bytes.len()}), Some(&error)));
                }
                let n = chunk.iter().position(|b| *b == b'\n').map_or(chunk.len(), |i| i + 1);
                if bytes.len() + n > wire::MAX_FRAME {
                    return Err(control_failure(&context, "frame", serde_json::json!({"reason":"control reply exceeds byte limit","limit":wire::MAX_FRAME,"received_bytes":bytes.len()+n}), None));
                }
                let done = chunk[n - 1] == b'\n';
                bytes.extend_from_slice(&chunk[..n]);
                reader.consume(n);
                if done { break; }
            }
            let reply: wire::Response = ::protocol::codec::decode_detailed(&bytes, wire::MAX_FRAME)
                .map_err(|error| {
                    // Shape errors may quote pending steering text. Preserve the
                    // native JSON syntax error, but only safe locations for shape errors.
                    let native: Option<&(dyn std::error::Error + 'static)> = match &error {
                        protocol::codec::DecodeError::Json(error) => Some(error),
                        _ => None,
                    };
                    control_failure(&context, "decode", serde_json::json!({"validation":error.location(),"reply_bytes":bytes.len(),"reply_body_excluded":"may contain steering text"}), native)
                })?;
            if reply.trace_id != self.id || reply.request_id != request.request_id {
                return Err(control_failure(&context, "correlation", serde_json::json!({"reason":"control reply identity mismatch","received_trace_id":reply.trace_id,"received_request_id":reply.request_id}), None));
            }
            match reply.reply {
                wire::Reply::Accepted if expects_ack => Ok(reply.reply),
                wire::Reply::Snapshot { mailbox_id,instance_id,ref component,ref pending,.. } if !expects_ack && instance_id == self.id && Some(mailbox_id)==self.mailbox_id && component=="run" => {
                    // Delivery is generic; Run owns payload validation.
                    for message in pending {
                        let valid=match serde_json::from_value::<mrc_wire_session::run::RuntimeControl>(message.command.clone()){
                            Ok(command)=>protocol::validation::Validate::validate(&command).is_ok(),Err(_)=>false,
                        };
                        if !valid{return Err(control_failure(&context,"reply",serde_json::json!({"reason":"invalid_run_command","submission_id":message.submission_id,"body_excluded":"Command payload may contain private steering text"}),None));}
                    }
                    Ok(reply.reply)
                },
                wire::Reply::Error { code, uncertain } => {
                    let mut failure = control_failure(&context, "reply", serde_json::json!({"reason":"Mailbox rejected control request","mailbox_code":code,"mailbox_uncertain":uncertain}), None).caused(reply.report_id);
                    failure.uncertain = uncertain;
                    Err(failure)
                },
                wire::Reply::Snapshot { instance_id, .. } => Err(control_failure(&context, "reply", serde_json::json!({"reason":"unexpected controls reply","received_instance_id":instance_id}), None)),
                _ => Err(control_failure(&context, "reply", serde_json::json!({"reason":"unexpected reply variant"}), None)),
            }
        };
        match tokio::time::timeout(deadline, operation).await {
            Ok(result) => result,
            Err(error) => Err(control_failure(&context, "timeout", serde_json::json!({"pending_phase":phase,"deadline_ms":deadline.as_millis()}), Some(&error))),
        }
    }
    /// Publish the consumer contract at startup, before model work begins.
    pub async fn ready(&mut self)->Result<(),Failure>{
        if self.socket.is_some()&&!self.described {
            self.command(wire::Command::PublishDescription{mailbox_id:self.mailbox_id.expect("selected mailbox"),instance_id:self.id,
                description:mrc_wire_session::run::live_description()}).await?;
            self.described=true;
        }
        Ok(())
    }
    pub async fn close(&mut self) -> Result<(), Failure> {
        if self.socket.is_none() {
            return Ok(());
        }
        self.command(wire::Command::Close{mailbox_id:self.mailbox_id.expect("selected mailbox"),
            instance_id: self.id,
        })
        .await
        .map(|_| ())
    }
}
// Native boundary evidence is emitted by Run, and linked into its terminal
// failure. Mailbox reply bodies and request payloads are deliberately not logged.
fn control_failure(context: &mrc_reporting::Context, phase: &str, facts: serde_json::Value, native: Option<&(dyn std::error::Error + 'static)>) -> Failure {
    let mut facts = facts.as_object().expect("control facts object").clone();
    facts.insert("phase".into(), phase.into());
    if let Some(error) = native { facts.extend(mrc_reporting::native_facts(error)); }
    let report = context.header(protocol::report::Level::Error, protocol::report::Disposition::Observation,
        "control_exchange_failed", "Mailbox exchange failed", facts)
        .and_then(|header| context.emit(header)).ok().map(|report| report.id().to_string());
    Failure::new("dependency_error").caused(report)
}

impl Mailbox {
    async fn receive(
        &mut self,
        finish: bool, known:Option<Vec<TraceId>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ControlMessage>, Failure> {
        if self.socket.is_none() {
            return Ok(vec![]);
        }
        if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}
        self.ready().await?;
        let mailbox_id=self.mailbox_id.expect("selected mailbox");
        if let Some(state)=&self.finishing {
            state.send_if_modified(|old| { let changed=*old!=finish; *old=finish; changed });
        }
        loop {
            // Observe completion before taking the snapshot, so a response racing
            // this read cannot be lost while closing admission.
            if let Some(done)=&mut self.answered { let _ = done.borrow_and_update(); }
            let command=match &known {
                Some(known)=>wire::Command::WaitRead{mailbox_id,instance_id:self.id,known:known.clone(),wait_ms:1000},
                None=>wire::Command::Read{mailbox_id,instance_id:self.id,finish_if_empty:finish},
            };
            let reply=tokio::select! {biased;_=cancel.cancelled()=>return Err(Failure::new("cancelled")),
                result=self.command(command)=>result?};
            let wire::Reply::Snapshot{pending,closed,..}=reply else {return Err(Failure::new("dependency_error"));};
            if closed && known.is_some() {return Err(Failure::new("session_failed"));}
            let only_queries=!pending.is_empty() && pending.iter().all(|m|m.command["type"]=="scratch");
            if finish && !closed && only_queries {
                // Finish must still atomically close an empty mailbox. A query
                // cannot become steering or cause another provider turn.
                if let Some(done)=&mut self.answered {
                    let change = tokio::select! {
                        _=cancel.cancelled()=>return Err(Failure::new("cancelled")),
                        change=done.changed()=>change,
                    };
                    if change.is_ok() { continue; }
                }
                // The observer exited. Settle its pending reads independently
                // so that normal controls and the atomic close still progress.
                for message in pending {
                    self.respond_scratch(message.submission_id, Err(Failure::new("dependency_error"))).await?;
                }
                continue;
            }
            return Ok(pending.into_iter().map(|message|ControlMessage{
                submission_id:message.submission_id,
                command:serde_json::from_value(message.command).expect("validated Run command"),
            }).collect());
        }
    }
}
impl Mailbox {
    pub(crate) fn inspection_peer(&mut self) -> Option<InspectionPeer> {
        self.mailbox_id?;
        let mailbox=self.clone();
        let (completed,answered)=tokio::sync::watch::channel(());
        let (sender,finishing)=tokio::sync::watch::channel(false);
        self.answered=Some(answered);
        self.finishing=Some(sender);
        Some(InspectionPeer{mailbox,completed,finishing})
    }

    async fn respond_scratch(&self, id:TraceId, result:Result<serde_json::Value,Failure>) -> Result<(),Failure> {
        let outcome=match result {
            Ok(value)=>wire::LiveOutcome::Result{value},
            Err(error)=>{
                let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION"))
                    .context(Some(self.id),Some(id.to_string()),Some("scratch".into()));
                let code=error.code.parse().unwrap_or(protocol::message::ErrorCode::DependencyError);
                let report_id=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,
                    error.code,"Run Scratch inspection failed",Default::default()).and_then(|mut header|{
                    header.causes=(!error.links.causes.is_empty()).then_some(error.links.causes);
                    header.dependencies=(!error.links.dependencies.is_empty()).then_some(error.links.dependencies);
                    context.emit(header)
                }).ok().and_then(|r|r.id().parse().ok());
                wire::LiveOutcome::Failure{code,uncertain:false,report_id}
            }
        };
        let correlation=wire::LiveCorrelation{mailbox_id:self.mailbox_id.expect("selected"),instance_id:self.id,
            submission_id:id,interface:"run".into(),version:1,operation:"scratch".into()};
        self.command(wire::Command::Respond{correlation,outcome}).await.map(|_|())
    }

}

pub(crate) struct InspectionPeer {
    mailbox: Mailbox,
    completed: tokio::sync::watch::Sender<()>,
    finishing: tokio::sync::watch::Receiver<bool>,
}
impl InspectionPeer {
    /// WaitRead is non-destructive. This reader exclusively answers inspections;
    /// the execution loop alone applies and acknowledges ordered controls.
    pub(crate) async fn serve(mut self, reader:crate::execute_endpoint::LiveScratch,
        stop:&CancellationToken) -> Result<(),Failure> {
        let mailbox_id=self.mailbox.mailbox_id.expect("selected");
        let mut known=Vec::new();
        loop {
            let cmd=wire::Command::WaitRead{mailbox_id,instance_id:self.mailbox.id,known,wait_ms:1000};
            let snapshot=tokio::select! {biased;_=stop.cancelled()=>return Ok(()),reply=self.mailbox.command(cmd)=>reply?};
            let wire::Reply::Snapshot{closed,pending,..}=snapshot else {return Err(Failure::new("dependency_error"));};
            if closed {return Ok(());}
            known=Vec::new();
            for message in pending {
                if message.command["type"]!="scratch" {
                    known.push(message.submission_id);
                    continue;
                }
                let result=match reader.get() {
                    Some(Some(route))=>{
                        // A read against a remote executor may have no work deadline.
                        // Let the Run finish its answer even if that executor stops replying.
                        let finishing=||Ok(serde_json::json!({"status":"finishing","entries":[]}));
                        let closing = *self.finishing.borrow();
                        if closing { finishing() } else {
                            let token=stop.child_token();
                            let read=route.inspect(&token);
                            tokio::pin!(read);
                            tokio::select! {
                                result=&mut read=>result,
                                _=async { self.finishing.wait_for(|close|*close).await.map(|_| ()) }=>{
                                    token.cancel();
                                    let _=read.await;
                                    finishing()
                                }
                            }
                        }
                    },
                    Some(None)=>Ok(serde_json::json!({"status":"unconfigured","entries":[]})),
                    None=>Ok(serde_json::json!({"status":"starting","entries":[]})),
                };
                if stop.is_cancelled(){return Ok(());}
                self.mailbox.respond_scratch(message.submission_id,result).await?;
                self.completed.send_replace(());
            }
        }
    }
}

impl Input for Mailbox {
    async fn read(&mut self,finish:bool,cancel:&CancellationToken)->Result<Vec<ControlMessage>,Failure>{
        self.receive(finish,None,cancel).await
    }
    async fn wait(&mut self,known:Vec<TraceId>,cancel:&CancellationToken)->Result<Vec<ControlMessage>,Failure>{
        self.receive(false,Some(known),cancel).await
    }
    async fn position(&mut self,position:serde_json::Value)->Result<(),Failure>{
        if let Some(mailbox_id)=self.mailbox_id{
            self.command(wire::Command::PublishPosition{mailbox_id,instance_id:self.id,position}).await?;
        }
        Ok(())
    }
    async fn ack(&mut self, ids: Vec<TraceId>, cancel: &CancellationToken) -> Result<(), Failure> {
        tokio::select! {biased;_=cancel.cancelled()=>Err(Failure::new("cancelled")),
        result=self.command(wire::Command::Ack{mailbox_id:self.mailbox_id.expect("selected mailbox"),instance_id:self.id,submission_ids:ids})=>result.map(|_|())}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reference()->wire::Reference{wire::Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()}}
    use std::process::Stdio;
    use tokio::process::Command;

    #[derive(Clone, Default)]
    struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes); Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    fn reporter() -> (mrc_reporting::Reporter, Capture) {
        let capture = Capture::default();
        (mrc_reporting::Reporter::with_writer("mrc-run", "test", capture.clone()), capture)
    }
    fn record(capture: &Capture, failure: &Failure) -> serde_json::Value {
        let bytes = capture.0.lock().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(failure.code, "dependency_error");
        assert!(failure.links.causes.contains(&value["report_id"].as_str().unwrap().to_string()));
        assert_eq!(value["code"], "control_exchange_failed");
        assert_eq!(value["operation"], "read_controls");
        assert!(value["request_id"].as_str().is_some());
        value
    }
    fn selected(socket: &std::path::Path, id: TraceId) -> Mailbox {
        Mailbox::selected(Some(protocol::interfaces::mailbox::Binding {mailbox_id:reference(),
            socket_path: socket.display().to_string(), invocation_id: id, session_id: None,
        }), id)
    }
    #[tokio::test]
    async fn control_connection_failure_preserves_native_cause_and_identity() {
        let dir = tempfile::tempdir().unwrap();
        let id = uuid::Uuid::new_v4().to_string().parse().unwrap();
        let mailbox = selected(&dir.path().join("missing.sock"), id);
        let (reporter, capture) = reporter();
        let failure = mailbox.command_with(wire::Command::Read{mailbox_id:reference(),instance_id:id,finish_if_empty:false}, &reporter, std::time::Duration::from_secs(1)).await.err().expect("expected control failure");
        let value = record(&capture, &failure);
        assert_eq!(value["trace_id"], id.to_string());
        assert_eq!(value["facts"]["phase"], "connect");
        assert_eq!(value["facts"]["native"]["kind"], "NotFound");
        assert!(value["facts"]["native"]["errno"].is_number());
    }
    #[tokio::test]
    async fn control_reply_failures_are_reported_without_payloads_or_retry() {
        for case in ["eof", "decode", "shape", "correlation", "invocation", "component", "payload", "variant", "rejected", "limit", "timeout"] {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("host.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let id: TraceId = uuid::Uuid::new_v4().to_string().parse().unwrap();
            let (reporter, capture) = reporter();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut bytes = vec![];
                reader.read_until(b'\n', &mut bytes).await.unwrap();
                let request: wire::Request = protocol::codec::decode(&bytes, wire::MAX_FRAME).unwrap();
                let reply = match case {
                    "eof" => vec![],
                    "decode" => b"{\n".to_vec(),
                    "shape" => b"{\"secret-steering-text\":true}\n".to_vec(),
                    "limit" => vec![b'x';wire::MAX_FRAME+1],
                    "timeout" => { tokio::time::sleep(std::time::Duration::from_millis(100)).await; vec![] },
                    _ => {
                        let reply = match case {
                            "variant" => wire::Reply::Accepted,
                            "rejected" => wire::Reply::Error {code:protocol::message::ErrorCode::NotFound, uncertain:true},
                            _ => wire::Reply::Snapshot{position:None,mailbox_id:reference(),component:if case=="component"{"different".into()}else{"run".into()},instance_id:if case=="invocation" {uuid::Uuid::new_v4().to_string().parse().unwrap()} else {id},closed:false,pending:if case=="payload"{vec![wire::Message{submission_id:id,command:serde_json::json!({"type":"secret-steering-text"})}]}else{vec![]},acknowledged:vec![]},
                        };
                        let mut value = serde_json::to_value(wire::Response {report_id:if case=="rejected" {Some("00000000-0000-4000-8000-000000000099".into())} else {None},protocol:wire::Protocol::MrcMailbox,version:wire::VERSION,trace_id:id,request_id:request.request_id,reply}).unwrap();
                        if case=="correlation" {value["request_id"] = serde_json::json!(uuid::Uuid::new_v4().to_string());}
                        let mut bytes = serde_json::to_vec(&value).unwrap(); bytes.push(b'\n'); bytes
                    }
                };
                let _ = reader.get_mut().write_all(&reply).await;
                drop(reader);
                assert!(tokio::time::timeout(std::time::Duration::from_millis(30), listener.accept()).await.is_err(), "unexpected retry");
            });
            let mailbox = selected(&socket, id);
            let failure = mailbox.command_with(wire::Command::Read{mailbox_id:reference(),instance_id:id,finish_if_empty:false}, &reporter,
                std::time::Duration::from_millis(if case=="timeout" {20} else {1000})).await.err().expect("expected control failure");
            let value = record(&capture, &failure);
            let phase = match case {"eof"=>"read","decode"|"shape"=>"decode","correlation"=>"correlation","limit"=>"frame","timeout"=>"timeout",_=>"reply"};
            assert_eq!(value["facts"]["phase"], phase, "{case}");
            if case=="rejected" {assert!(failure.uncertain);assert!(failure.links.causes.contains(&"00000000-0000-4000-8000-000000000099".into()));assert_eq!(value["facts"]["mailbox_code"], "not_found");assert_eq!(value["facts"]["mailbox_uncertain"], true);}
            if case=="decode" {assert!(value["facts"]["native"]["line"].is_number());}
            if case=="shape"||case=="payload" {assert!(!String::from_utf8(capture.0.lock().unwrap().clone()).unwrap().contains("secret-steering-text"));}
            server.await.unwrap();
        }
    }
    #[test]
    fn control_io_evidence_keeps_native_details_for_write_and_read() {
        for phase in ["write", "read"] {
            let (reporter, capture) = reporter();
            let id:TraceId=uuid::Uuid::new_v4().to_string().parse().unwrap();
            let context=reporter.context(Some(id),Some(uuid::Uuid::new_v4().to_string()),Some("read_controls".into()));
            let error=std::io::Error::from_raw_os_error(libc::ECONNRESET);
            let failure=control_failure(&context,phase,serde_json::json!({}),Some(&error));
            let value=record(&capture,&failure);
            assert_eq!(value["facts"]["phase"],phase);
            assert_eq!(value["facts"]["native"]["errno"],libc::ECONNRESET);
            assert_eq!(value["facts"]["native"]["kind"],"ConnectionReset");
        }
    }
    #[tokio::test]
    async fn control_ack_close_and_invalid_selection_failures_keep_operation_identity() {
        let dir=tempfile::tempdir().unwrap();
        let id:TraceId=uuid::Uuid::new_v4().to_string().parse().unwrap();
        for (command,name) in [(wire::Command::Ack{mailbox_id:reference(),instance_id:id,submission_ids:vec![]},"ack_controls"),(wire::Command::Close{mailbox_id:reference(),instance_id:id},"close_controls")] {
            let (reporter,capture)=reporter();
            let mailbox=selected(&dir.path().join("missing.sock"),id);
            let failure=mailbox.command_with(command,&reporter,std::time::Duration::from_secs(1)).await.err().unwrap();
            let value:serde_json::Value=serde_json::from_slice(&capture.0.lock().unwrap()).unwrap();
            assert_eq!(value["operation"],name);
            assert!(failure.links.causes.contains(&value["report_id"].as_str().unwrap().to_string()));
        }
        let (reporter,capture)=reporter();let mut mailbox=selected(&dir.path().join("missing.sock"),id);mailbox.invalid=true;
        let failure=mailbox.command_with(wire::Command::Read{mailbox_id:reference(),instance_id:id,finish_if_empty:false},&reporter,std::time::Duration::from_secs(1)).await.err().unwrap();
        assert_eq!(record(&capture,&failure)["facts"]["phase"],"selection");
        let cancel=CancellationToken::new();cancel.cancel();
        assert_eq!(mailbox.read(false,&cancel).await.err().unwrap().code,"cancelled");
    }

    #[tokio::test]
    async fn valid_control_exchanges_and_disabled_controls_emit_no_failure() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("host.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let id: TraceId = uuid::Uuid::new_v4().to_string().parse().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream); let mut bytes=vec![];
                reader.read_until(b'\n', &mut bytes).await.unwrap();
                let request:wire::Request=protocol::codec::decode(&bytes,wire::MAX_FRAME).unwrap();
                let reply=match request.command {wire::Command::Read{..}=>wire::Reply::Snapshot{position:None,mailbox_id:reference(),component:"run".into(),instance_id:id,closed:false,pending:vec![],acknowledged:vec![]},_=>wire::Reply::Accepted};
                let mut bytes=protocol::codec::encode(&wire::Response{report_id:None,protocol:wire::Protocol::MrcMailbox,version:wire::VERSION,trace_id:id,request_id:request.request_id,reply},wire::MAX_FRAME).unwrap();bytes.push(b'\n');reader.get_mut().write_all(&bytes).await.unwrap();
            }
        });
        let (reporter,capture)=reporter(); let mailbox=selected(&socket,id);
        for command in [wire::Command::Read{mailbox_id:reference(),instance_id:id,finish_if_empty:true},wire::Command::Ack{mailbox_id:reference(),instance_id:id,submission_ids:vec![]},wire::Command::Close{mailbox_id:reference(),instance_id:id}] {
            mailbox.command_with(command,&reporter,std::time::Duration::from_secs(1)).await.unwrap();
        }
        let mut disabled=Mailbox::selected(None,id);let cancel=CancellationToken::new();
        assert!(disabled.read(false,&cancel).await.unwrap().is_empty());
        disabled.close().await.unwrap();
        assert!(capture.0.lock().unwrap().is_empty());server.await.unwrap();
    }

    #[tokio::test]
    async fn standalone_mailbox_acknowledgements_follow_public_protocol() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let target = match std::env::var_os("CARGO_TARGET_DIR") {
            Some(target) => std::env::current_dir().unwrap().join(target),
            None => root.join("mailbox/target"),
        };
        // A shared cache selects an output location, not a prebuilt prerequisite.
        // Build the fixture in the same directory/profile we subsequently execute.
        let build = Command::new(env!("CARGO"))
            .args(["build", "--locked", "--bin", "mrc-mailbox", "--manifest-path"])
            .arg(root.join("mailbox/Cargo.toml"))
            .arg("--target-dir").arg(&target)
            .output().await.expect("build Host mailbox test prerequisite");
        assert!(build.status.success(), "Host fixture build failed:\n{}", String::from_utf8_lossy(&build.stderr));
        let executable = target.join("debug/mrc-mailbox");
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("host.sock");
        let consumer=dir.path().join("consumer.sock");
        let mut daemon = Command::new(executable)
            .arg("--socket").arg(&socket)
            .arg("--consumer-socket").arg(&consumer).arg("--lease-stdin")
            .env("XDG_STATE_HOME", dir.path().join("state"))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true)
            .spawn().unwrap();
        let mut ready=String::new();
        tokio::time::timeout(std::time::Duration::from_secs(5),BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut ready)).await.unwrap().unwrap();
        assert!(matches!(serde_json::from_str::<wire::Reply>(&ready).unwrap(),wire::Reply::Ready{..}));
        let stream=UnixStream::connect(&socket).await.unwrap();
        let id: TraceId = "00000000-0000-4000-8000-000000000001".parse().unwrap();
        let request = wire::Request {
            request_id:uuid::Uuid::new_v4().to_string().parse().expect("UUID"),protocol: wire::Protocol::MrcMailbox, version: wire::VERSION, trace_id: id,
            command: wire::Command::Create{instance_id:id,component:"run".into(),set_id:None},
        };
        let mut bytes = protocol::codec::encode(&request, wire::MAX_FRAME).unwrap();
        bytes.push(b'\n');
        let mut reader = BufReader::new(stream);
        reader.get_mut().write_all(&bytes).await.unwrap();
        let mut bytes = vec![];
        reader.read_until(b'\n', &mut bytes).await.unwrap();
        let reply: wire::Response = protocol::codec::decode(&bytes, wire::MAX_FRAME).unwrap();
        let wire::Reply::Created { mailbox_id, .. } = reply.reply else {
            panic!("expected allocated mailbox, got {:?}", reply.reply);
        };
        let mut mailbox = Mailbox::selected(Some(protocol::interfaces::mailbox::Binding {mailbox_id,
            socket_path:consumer.display().to_string(),invocation_id:id,session_id:None,
        }),id);
        let cancel = CancellationToken::new();
        assert!(mailbox.read(false,&cancel).await.unwrap().is_empty());
        mailbox.ack(vec![],&cancel).await.unwrap();
        // Host rejections remain failures, rather than being treated as acknowledgements.
        let unknown = "00000000-0000-4000-8000-000000000002".parse().unwrap();
        assert!(mailbox.ack(vec![unknown],&cancel).await.is_err());
        mailbox.close().await.unwrap();
        daemon.stdin.take();
        assert!(tokio::time::timeout(std::time::Duration::from_secs(5),daemon.wait()).await.unwrap().unwrap().success());
    }
}
