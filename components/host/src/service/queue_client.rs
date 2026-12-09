//! Host calls Queue's ordinary one-request executable. The database path is an
//! opaque owner configuration. Only the admission lease belongs to Host here.
use protocol::TraceId;
use mrc_wire_host::{queue::{self as q,QueuedSubmission}, queue_handoff::{Command,Reply,Snapshot}};
use serde::Serialize;
use serde_json::{Value,json};
use std::{fs::File,io,os::unix::fs::OpenOptionsExt,path::{Path,PathBuf},process::Stdio,time::Duration};
use tokio::io::{AsyncReadExt,AsyncWriteExt};

pub(super) struct Client { database:PathBuf, binary:PathBuf, _lease:File }
fn invalid(message:&str)->io::Error {io::Error::new(io::ErrorKind::InvalidData,message.to_owned())}

impl Client {
    pub fn open(path:&Path)->io::Result<Self>{
        if !path.is_absolute(){return Err(invalid("Queue database must be absolute"));}
        let lease=std::fs::OpenOptions::new().write(true).create(true).truncate(false)
            .mode(0o600).custom_flags(nix::libc::O_NOFOLLOW).open(path.with_extension("queue-host-lock"))?;
        lease.try_lock().map_err(io::Error::from)?;
        Ok(Self{database:path.into(),binary:std::env::var_os("MRC_QUEUE_BIN").unwrap_or_else(||"mrc-queue".into()).into(),_lease:lease})
    }
    fn call(&self,command:&impl Serialize)->io::Result<Value>{
        let mut input=serde_json::to_value(command)?;
        let operation=input.as_object_mut().and_then(|i|i.remove("operation")).ok_or_else(||invalid("Queue operation missing"))?;
        let trace:TraceId=mrc_reporting::fresh_id().parse().expect("UUID");
        let id=mrc_reporting::fresh_id();
        let request=json!({"protocol":"mrc-component","version":1,"trace_id":trace,"request_id":id,
            "operation":operation,"input":input,"config":{"database_path":self.database}});
        let mut frame=serde_json::to_vec(&request)?;
        if frame.len()>q::MAX_REQUEST {return Err(invalid("Queue request exceeds its bound"));}
        frame.push(b'\n');
        // Existing scheduler transactions are synchronous. A separate runtime drives
        // all three pipes even when called from a single-thread Tokio scheduler.
        std::thread::scope(|scope|scope.spawn(||{
            let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            runtime.block_on(self.exchange(&frame,trace,&id,operation.as_str().unwrap()))
        }).join().map_err(|_|io::Error::other("Queue transport worker failed"))?)
    }
    async fn exchange(&self,frame:&[u8],trace:TraceId,id:&str,op:&str)->io::Result<Value>{
        let expected=protocol::error_store::Expected{component:Some("mrc-queue".into()),trace_id:Some(trace),
            request_id:Some(id.into()),operation:Some(op.into()),executable:Some(self.binary.to_string_lossy().into_owned())};
        let mut observer=mrc_invocation::observation::for_request("mrcd",env!("CARGO_PKG_VERSION"),expected,false)?;
        let mut child=tokio::process::Command::new(&self.binary).arg("invoke")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn()?;
        let mut stdin=child.stdin.take().unwrap();
        let stdout=child.stdout.take().unwrap();
        let mut stderr=child.stderr.take().unwrap();
        let mut bytes=Vec::new();
        let mut eof=false;
        let outcome=tokio::time::timeout(Duration::from_secs(15),async {
            let send=async move{stdin.write_all(frame).await?;stdin.shutdown().await};
            let receive=async {stdout.take(q::MAX_RESPONSE as u64+2).read_to_end(&mut bytes).await?;
                if bytes.len()>q::MAX_RESPONSE+1{return Err(invalid("Queue product exceeds its bound"));} Ok(())};
            let (_,_,_,status)=tokio::try_join!(send,receive,observer.drain(&mut stderr,&mut eof),child.wait())?;
            Ok::<_,io::Error>(status)
        }).await;
        let outcome=match outcome {Ok(r)=>r,Err(_)=>Err(io::Error::new(io::ErrorKind::TimedOut,"Queue process deadline expired"))};
        if outcome.is_err(){let _=child.start_kill();let _=tokio::time::timeout(Duration::from_secs(1),child.wait()).await;}
        let exit=outcome.as_ref().ok().and_then(|s|s.code());
        let reports=observer.finish_async(eof,json!({"exit_code":exit})).await?;
        let status=outcome?;
        let terminal=reports.terminal_for("mrc-queue",trace,Some(id),exit).map_err(io::Error::other)?;
        if let Some(report)=terminal {
            let kind=match report.code.as_str(){"not_found"=>io::ErrorKind::NotFound,"conflict"=>io::ErrorKind::AlreadyExists,
                "invalid_request"=>io::ErrorKind::InvalidInput,_=>io::ErrorKind::Other};
            return Err(io::Error::new(kind,format!("Queue {} ({})",report.code,report.report_id)));
        }
        if !status.success() || bytes.pop()!=Some(b'\n') || bytes.contains(&b'\n'){return Err(invalid("Queue process or product did not settle"));}
        let product:protocol::component::Product<Value>=protocol::codec::decode(&bytes,q::MAX_RESPONSE).map_err(io::Error::other)?;
        if product.trace_id!=trace || product.request_id.as_deref()!=Some(id){return Err(invalid("Queue product correlation mismatch"));}
        Ok(product.result)
    }
    pub fn submission_command(&self,cmd:q::SubmissionCommand)->io::Result<q::SubmissionResult>{
        let result=serde_json::from_value(self.call(&cmd)?)?;
        cmd.validate_result(&result).map_err(io::Error::other)?;
        Ok(result)
    }
    pub fn require_queue(&self,id:&str)->io::Result<()>{
        self.submission_command(q::SubmissionCommand::QueueCollections{queue_ids:vec![id.into()]})?;Ok(())
    }
    fn handoff(&self,cmd:Command)->io::Result<Reply>{Ok(serde_json::from_value(self.call(&cmd)?)?)}
    fn accepted(&self,cmd:Command)->io::Result<()>{
        match self.handoff(cmd)?{Reply::Accepted{}=>Ok(()),_=>Err(invalid("Queue receipt mismatch"))}
    }
    pub fn snapshot_page(&self,id:&str,after_number:i64,limit:usize)->io::Result<Snapshot>{
        match self.handoff(Command::QueueSnapshot{queue_id:id.into(),after_number,limit})?{
            Reply::Snapshot{snapshot} if snapshot.items.len()<=limit && snapshot.count<=1024=>Ok(snapshot),
            _=>Err(invalid("Queue snapshot mismatch"))}
    }
    pub fn snapshot(&self,id:&str)->io::Result<Snapshot>{self.snapshot_page(id,0,mrc_wire_host::host::queue_page_limit())}
    pub fn take(&self,id:&str)->io::Result<Option<(TraceId,QueuedSubmission)>>{
        match self.handoff(Command::QueueTake{queue_id:id.into()})?{
            Reply::Taken{submission:None}=>Ok(None),
            Reply::Taken{submission:Some(s)} if s.queue_id==id=>{
                let trace=s.trace().map_err(io::Error::other)?;s.validate(trace).map_err(io::Error::other)?;Ok(Some((trace,s)))
            },_=>Err(invalid("Queue handoff mismatch"))}
    }
    pub fn original(&self,id:TraceId)->io::Result<(String,Option<String>)>{
        match self.handoff(Command::QueueOriginal{item_id:id})?{Reply::Original{text,stop}=>Ok((text,stop)),_=>Err(invalid("Queue original mismatch"))}
    }
    pub fn has_handoff(&self,id:&str,item:TraceId)->io::Result<bool>{
        match self.handoff(Command::QueueHasHandoff{queue_id:id.into(),item_id:item})?{Reply::Handoff{retained}=>Ok(retained),_=>Err(invalid("Queue handoff response mismatch"))}
    }
    pub fn append(&self,id:TraceId,s:&QueuedSubmission)->io::Result<()>{
        s.validate(id).map_err(io::Error::other)?;self.accepted(Command::QueueAppendPackage{submission:s.clone()})
    }
    pub fn settled(&self,id:TraceId)->io::Result<()>{self.accepted(Command::QueueMarkSettled{item_id:id})}
    pub fn interrupted(&self,id:TraceId)->io::Result<()>{self.accepted(Command::QueueMarkInterrupted{item_id:id})}
    pub fn stop_requested(&self,id:TraceId)->io::Result<()>{self.accepted(Command::QueueMarkStopping{item_id:id})}
    pub fn resume(&self,previous:TraceId,next:TraceId,s:&QueuedSubmission)->io::Result<()>{
        s.validate(next).map_err(io::Error::other)?;self.accepted(Command::QueueResumeHandoff{previous,submission:s.clone()})
    }
    pub fn abandon(&self,previous:TraceId,s:&QueuedSubmission)->io::Result<()>{
        self.accepted(Command::QueueRestoreHandoff{previous,submission:s.clone()})
    }
}
