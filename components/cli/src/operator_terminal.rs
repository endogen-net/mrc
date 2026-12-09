//! Attachment-scoped requester. Only the terminal operation is exported. The
//! privileged Mailbox owner and consumer sockets stay in the private directory.
use crate::{capabilities::Consumer, client::trace, config::Preferences, failure::Failure, live::mailbox_exchange};
use protocol::{TraceId, interfaces::mailbox as m, validation::Validate};
use mrc_wire_session::cli::{self, TerminalAttachment, TerminalCommand, TerminalEndpoint, TerminalResult as Outcome};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::HashMap, io, path::PathBuf, sync::{Arc,Mutex,atomic::{AtomicU8,Ordering}}, time::Duration};
use tokio::{io::{AsyncBufReadExt,AsyncReadExt,AsyncWriteExt,BufReader}, net::{UnixListener,UnixStream}, process::Command, task::{JoinHandle,JoinSet}, time::{Instant,timeout}};
use mrc_invocation::forward::Forward;

const ACCEPT_WINDOW:Duration=Duration::from_secs(30);
const LIMIT:usize=32768;

#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer { instance_id:TraceId, mailbox_id:m::Reference, submission_id:TraceId, request:TerminalCommand }
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer { submission_id:TraceId, outcome:Option<Outcome> }

async fn receive<T:serde::de::DeserializeOwned>(reader:&mut BufReader<&mut UnixStream>)->io::Result<T>{
    let mut bytes=Vec::new();
    reader.take((LIMIT+1) as u64).read_until(b'\n',&mut bytes).await?;
    if bytes.len()>LIMIT || bytes.last()!=Some(&b'\n'){return Err(io::Error::other("invalid terminal frame"));}
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}
async fn send<T:Serialize>(stream:&mut UnixStream,value:&T)->io::Result<()> {
    let mut bytes=serde_json::to_vec(value)?;
    bytes.push(b'\n');
    if bytes.len()>LIMIT{return Err(io::Error::other("terminal frame exceeds limit"));}
    timeout(Duration::from_secs(5),stream.write_all(&bytes)).await?
}
pub async fn request(endpoint:&TerminalEndpoint,request:TerminalCommand)->Outcome{
    let mut stream=match timeout(Duration::from_secs(5),UnixStream::connect(&endpoint.socket_path)).await {
        Ok(Ok(stream))=>stream,
        Ok(Err(e)) if matches!(e.kind(),io::ErrorKind::NotFound|io::ErrorKind::ConnectionRefused)=>return Outcome::NoAttachedCli,
        _=>return Outcome::RouteUnavailable,
    };
    let id=trace();
    let offer=Offer{instance_id:endpoint.instance_id, mailbox_id:endpoint.mailbox_id,submission_id:id,request};
    if send(&mut stream,&offer).await.is_err(){return Outcome::OutcomeUnknown;}
    let mut reader=BufReader::new(&mut stream);
    loop {
        match timeout(Duration::from_secs(45),receive::<Answer>(&mut reader)).await {
            Ok(Ok(answer)) if answer.submission_id==id=>{
                if let Some(outcome)=answer.outcome {return outcome;}
            },
            _=>return Outcome::OutcomeUnknown,
        }
    }
}

// Only an actual foreground operator can claim a pending offer. Cancellation,
// expiry, or an already claimed offer cannot subsequently launch a command.
pub struct Ticket {deadline:Instant,state:AtomicU8}
impl Ticket {
    pub fn pending(&self)->bool{Instant::now()<self.deadline && self.state.load(Ordering::SeqCst)==0}
    pub fn claim(&self)->bool{self.pending() && self.state.compare_exchange(0,1,Ordering::SeqCst,Ordering::SeqCst).is_ok()}
    fn expire(&self)->bool{self.state.compare_exchange(0,2,Ordering::SeqCst,Ordering::SeqCst).is_ok()}
}
type Tickets=Arc<Mutex<HashMap<TraceId,Arc<Ticket>>>>;
struct Reservation {tickets:Tickets,id:TraceId}
impl Drop for Reservation {
    fn drop(&mut self){if let Some(t)=self.tickets.lock().unwrap().remove(&self.id){t.expire();}}
}
async fn serve_offer(mut stream:UnixStream,owner:PathBuf,ep:TerminalEndpoint,tickets:Tickets)->io::Result<()> {
    let offer:Offer=timeout(Duration::from_secs(5),receive(&mut BufReader::new(&mut stream))).await??;
    if offer.instance_id!=ep.instance_id || offer.mailbox_id!=ep.mailbox_id {
        return send(&mut stream,&Answer{submission_id:offer.submission_id,outcome:Some(Outcome::NoAttachedCli)}).await;
    }
    offer.request.validate().map_err(io::Error::other)?;
    let id=offer.submission_id;
    let ticket=Arc::new(Ticket{deadline:Instant::now()+ACCEPT_WINDOW,state:AtomicU8::new(0)});
    {
        let mut active=tickets.lock().unwrap();
        if active.contains_key(&id){return Err(io::Error::other("duplicate terminal offer"));}
        active.insert(id,ticket.clone());
    }
    let _reservation=Reservation{tickets,id};
    let correlation=m::LiveCorrelation{mailbox_id:ep.mailbox_id,instance_id:ep.instance_id,submission_id:id,
        interface:cli::TERMINAL_INTERFACE.into(),version:cli::TERMINAL_VERSION,operation:"terminal_run".into()};
    let submit=m::Command::Submit{mailbox_id:ep.mailbox_id,instance_id:ep.instance_id,submission_id:id,
        interface:correlation.interface.clone(),version:correlation.version,command:json!(cli::TerminalOperation::TerminalRun{request:offer.request})};
    if !matches!(mailbox_exchange(&owner,submit,true).await,Ok(m::Reply::Accepted)){return Err(io::Error::other("terminal admission unavailable"));}
    let mut connected=true;
    let mut pending=true;
    let outcome=loop {
        let observed=mailbox_exchange(&owner,m::Command::Observe{correlation:correlation.clone(),wait_ms:1000},false);
        let mut byte=[0u8];
        tokio::select! {
            _=stream.read(&mut byte),if connected=>{connected=false;ticket.expire();}
            _=tokio::time::sleep_until(ticket.deadline),if pending=>{
                pending=false;
                if ticket.expire() && connected {
                    let _=send(&mut stream,&Answer{submission_id:id,outcome:Some(Outcome::Expired)}).await;
                    connected=false;
                }
            }
            reply=observed=>match reply {
                Ok(m::Reply::Observation{observation:o}) if o.correlation==correlation=>{
                    if let Some(outcome)=o.outcome {
                        let value=match outcome {
                            m::LiveOutcome::Result{value}=>serde_json::from_value(value).unwrap_or(Outcome::OutcomeUnknown),
                            _=>Outcome::OutcomeUnknown,
                        };
                        let _=mailbox_exchange(&owner,m::Command::ReleaseSubmission{correlation:correlation.clone()},true).await;
                        break value;
                    }
                    if o.closed{break Outcome::OutcomeUnknown;}
                    if connected && ticket.state.load(Ordering::SeqCst)==1 && send(&mut stream,&Answer{submission_id:id,outcome:None}).await.is_err(){connected=false;}

                }
                _=>break Outcome::OutcomeUnknown,
            }
        }
    };
    if connected{send(&mut stream,&Answer{submission_id:id,outcome:Some(outcome)}).await?;}
    Ok(())
}

pub struct Attachment {
    pub binding: TerminalAttachment,
    pub consumer: Consumer,
    tickets:Tickets,
    listener:JoinHandle<()>,
    forward:Option<Forward>,
    mailbox: MailboxService,
    _dir:tempfile::TempDir,
}
mod mailbox_service;
use mailbox_service::MailboxService;
impl Attachment {
    pub fn ticket(&self,id:TraceId)->Option<Arc<Ticket>>{self.tickets.lock().unwrap().get(&id).cloned()}
    pub async fn open(prefs:&Preferences)->Result<Self,Failure>{
        let failed=|e:io::Error|Failure::new("control_transport_failed",false).native(e);
        let dir=tempfile::Builder::new().prefix("mrc-ui-").tempdir_in("/tmp").map_err(failed)?;
        let owner=dir.path().join("owner");
        let bin=std::env::current_exe().map_err(failed)?.with_file_name("mrc-mailbox");
        let mut mailbox = MailboxService::start(bin, &owner, &dir.path().join("consumer"), prefs.error_socket.clone()).await
            .map_err(failed)?;
        let attached = async {
            let mut line=String::new();
            let stdout=mailbox.stdout().expect("piped ready");
            timeout(Duration::from_secs(5),BufReader::new(stdout).take(8192).read_line(&mut line)).await
                .map_err(|_|failed(io::Error::other("mailbox startup timeout")))?.map_err(failed)?;
            let ready:m::Reply=serde_json::from_str(&line).map_err(|e|failed(e.into()))?;
            let m::Reply::Ready{consumer_socket,..}=ready else{return Err(failed(io::Error::other("missing mailbox ready")));};
            let instance_id=trace();
            let m::Reply::Created{mailbox_id,..}=mailbox_exchange(&owner,m::Command::Create{instance_id,component:"cli".into(),set_id:None},true).await?
                else{return Err(failed(io::Error::other("missing CLI mailbox")));};
            let consumer=Consumer::publish_interface(cli::LiveBinding{instance_id,mailbox_id,consumer_socket},cli::terminal_description()).await?;
            let socket_path=dir.path().join("terminal");
            let socket=UnixListener::bind(&socket_path).map_err(failed)?;
            let local=TerminalEndpoint{socket_path,mailbox_id,instance_id};
            let mut forward=None;
            let mut remote=None;
            if let Some(c)=&prefs.terminal_requester_ssh {
                c.validate().map_err(|e|failed(io::Error::other(e)))?;
                let ctx=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(None,None,Some("operator_terminal".into()));
                match mrc_invocation::forward::allocated(c,dir.path(),&local.socket_path,ctx).await {
                    Ok((export,f))=>{remote=Some((c.clone(),TerminalEndpoint{socket_path:export.remote_socket,..local.clone()}));forward=Some(f);}
                    Err(e)=>{Failure::new("control_transport_failed",false).native(e).observation();}
                }
            }
            let tickets=Tickets::default();
            let active=tickets.clone();
            let ep=local.clone();
            let listener=tokio::spawn(async move{
                let mut jobs=JoinSet::new();
                loop {tokio::select! {
                    r=socket.accept(),if jobs.len()<32=>match r {
                        Ok((stream,_))=>{jobs.spawn(serve_offer(stream,owner.clone(),ep.clone(),active.clone()));}
                        Err(_)=>break,
                    },
                    _=jobs.join_next(),if !jobs.is_empty()=>{},
                }}
            });
            Ok((TerminalAttachment{local,remote}, consumer, tickets, listener, forward))
        }.await;
        match attached {
            Ok((binding,consumer,tickets,listener,forward)) =>
                Ok(Self{binding,consumer,tickets,listener,forward,mailbox,_dir:dir}),
            Err(error) => { mailbox.close().await; Err(error) }
        }
    }
    pub async fn close(&mut self){
        let _=self.consumer.close().await;
        self.listener.abort();
        if let Some(f)=self.forward.as_mut(){let _=f.stop().await;}
        self.mailbox.close().await;
    }
}
impl Drop for Attachment {fn drop(&mut self){self.listener.abort();}}

fn quote_remote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn trusted_target<'a>(prefs:&'a Preferences, name:&str)->Option<&'a protocol::interfaces::ssh::Connection>{
    match name {
        "remote_executor"=>prefs.terminal_requester_ssh.as_ref(),
        "local"=>None,
        name=>prefs.terminal_targets.get(name),
    }
}

fn child_command(request: &TerminalCommand, prefs: &Preferences) -> Result<Command, Outcome> {
    if request.target == "local" {
        let mut command = Command::new(&request.argv[0]);
        command.args(&request.argv[1..]).current_dir(&request.cwd);
        return Ok(command);
    }
    let target = trusted_target(prefs,&request.target).ok_or(Outcome::UnknownTarget)?;
    target.validate().map_err(|_| Outcome::UnknownTarget)?;
    let remote_argv = request.argv.iter().map(|arg| quote_remote(arg)).collect::<Vec<_>>().join(" ");
    let script = format!("cd {} && exec {}", quote_remote(&request.cwd), remote_argv);
    let mut command = Command::new(&target.ssh_binary);
    command.arg("-F").arg(&target.config_file)
        .args(["-o","ClearAllForwardings=yes","-o","ForwardAgent=no","-o","ControlMaster=no","-o","ControlPath=none","-o","StrictHostKeyChecking=yes","-o","EscapeChar=none","-tt","--"])
        .arg(&target.destination).arg(script);
    Ok(command)
}

fn launch(mut command:Command) -> io::Result<tokio::process::Child> {
    let tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    command.stdin(tty.try_clone()?).stdout(tty.try_clone()?).stderr(tty).kill_on_drop(true).spawn()
}

fn child_outcome(status: io::Result<Option<std::process::ExitStatus>>, remote: bool) -> Outcome {
    use std::os::unix::process::ExitStatusExt;
    match status {
        Ok(Some(s)) if remote && (s.code() == Some(255) || s.code().is_none()) => Outcome::OutcomeUnknown,
        Ok(Some(s)) if s.code().is_some() => Outcome::Exited { exit_code: s.code().unwrap() },
        Ok(Some(s)) if s.signal().is_some() => Outcome::Signaled { signal: s.signal().unwrap() },
        _ => Outcome::OutcomeUnknown,
    }
}

enum Foreground {
    Pending { id:TraceId, ticket:Arc<Ticket>, command:Command, remote:bool },
    Running { id:TraceId, child:tokio::process::Child, remote:bool, tty:crate::foreground::TerminalRestore },
}
#[derive(Default)]
pub struct TerminalUi { foreground:Option<Foreground> }

impl TerminalUi {
    pub fn active(&self)->bool {self.foreground.is_some()}

    pub async fn tick(&mut self, attachment:&Attachment, prefs:&Preferences, output:&mut crate::terminal::Console)->Result<(),Failure>{
        use crossterm::event::{self,Event,KeyCode,KeyEventKind};
        let consumer=&attachment.consumer;
        let mut finished=None;
        if let Some(foreground)=self.foreground.take() {
            match foreground {
                Foreground::Pending{id,ticket,command,remote}=>{
                    let key=if ticket.pending() && event::poll(Duration::ZERO).map_err(terminal_error)? {
                        match event::read().map_err(terminal_error)? {
                            Event::Key(k) if k.kind==KeyEventKind::Press=>Some(k.code), _=>None,
                        }
                    } else {None};
                    if !ticket.pending() { finished=Some((id,Outcome::Expired)); }
                    else if key==Some(KeyCode::Esc) {finished=Some((id,Outcome::Declined));}
                    else if key==Some(KeyCode::F(9)) && ticket.claim() {
                        output.suspend_for_child()?;
                        let tty=crate::foreground::TerminalRestore::capture();
                        match launch(command) {
                            Ok(child)=>self.foreground=Some(Foreground::Running{id,child,remote,tty}),
                            Err(_)=>{drop(tty);output.resume_after_child()?;finished=Some((id,Outcome::LaunchFailed));}
                        }
                    } else {self.foreground=Some(Foreground::Pending{id,ticket,command,remote});}
                }
                Foreground::Running{id,mut child,remote,tty}=>{
                    match child.try_wait() {
                        Ok(None)=>self.foreground=Some(Foreground::Running{id,child,remote,tty}),
                        status=>{
                            drop(tty);
                            output.resume_after_child()?;
                            let outcome=child_outcome(status,remote);
                            finished=Some((id,outcome));
                        }
                    }
                }
            }
        }
        if let Some((id,outcome))=finished {
            output.print(&format!("Operator terminal: {}\n",json!(outcome)))?;
            consumer.respond(id,"terminal_run".into(),Ok(json!(outcome))).await?;
        }
        if attachment.tickets.lock().unwrap().is_empty(){return Ok(());}
        let Some(message)=consumer.read().await?.into_iter().next() else {return Ok(());};
        let id=message.submission_id;
        consumer.acknowledge(id).await?;
        let result=match (serde_json::from_value(message.command), attachment.ticket(id)) {
            (Ok(cli::TerminalOperation::TerminalRun{request}), Some(ticket)) if ticket.pending() && request.validate().is_ok()=>{
                if self.active() {Outcome::Busy}
                else {match child_command(&request,prefs) {
                    Err(outcome)=>outcome,
                    Ok(command)=>{
                        let dest=trusted_target(prefs,&request.target).map(|c|c.destination.as_str()).unwrap_or("local");
                        let details=format!("Operator terminal on {:?} ({:?})\ncwd {:?}\nargv {:?}\nF9 to run · Esc to decline · expires in 30 seconds\n",request.target,dest,request.cwd,request.argv);
                        // Discard typeahead queued before the offer was displayed.
                        while event::poll(Duration::ZERO).map_err(terminal_error)? {let _=event::read().map_err(terminal_error)?;}
                        output.print(&details)?;
                        self.foreground=Some(Foreground::Pending{id,ticket,command,remote:request.target!="local"});
                        return Ok(());
                    }
                }}
            }
            _=>Outcome::Expired,
        };
        consumer.respond(id,"terminal_run".into(),Ok(json!(result))).await
    }
    pub async fn close(&mut self,output:&mut crate::terminal::Console)->Result<(),Failure>{
        if let Some(Foreground::Running{mut child,tty,..})=self.foreground.take(){
            let _=child.kill().await;
            drop(tty);
            output.resume_after_child()?;
        }
        Ok(())
    }
}
fn terminal_error(error:io::Error)->Failure {Failure::new("session_failed",false).native(error)}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_status_preserves_exit_signal_and_remote_uncertainty() {
        use nix::libc;
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;
        assert!(matches!(child_outcome(Ok(Some(ExitStatus::from_raw(17 << 8))), false), Outcome::Exited { exit_code: 17 }));
        assert!(matches!(child_outcome(Ok(Some(ExitStatus::from_raw(23 << 8))), true), Outcome::Exited { exit_code: 23 }));
        assert!(matches!(child_outcome(Ok(Some(ExitStatus::from_raw(255 << 8))), false), Outcome::Exited { exit_code: 255 }));
        assert!(matches!(child_outcome(Ok(Some(ExitStatus::from_raw(255 << 8))), true), Outcome::OutcomeUnknown));
        assert!(matches!(child_outcome(Ok(Some(ExitStatus::from_raw(libc::SIGTERM))), false), Outcome::Signaled { signal: libc::SIGTERM }));
        assert!(matches!(child_outcome(Ok(Some(ExitStatus::from_raw(libc::SIGTERM))), true), Outcome::OutcomeUnknown));
        assert!(matches!(child_outcome(Ok(None), false), Outcome::OutcomeUnknown));
        assert!(matches!(child_outcome(Err(io::Error::other("wait failed")), false), Outcome::OutcomeUnknown));
    }

    #[test]
    fn mailbox_advertises_only_the_terminal_operation() {
        let description=cli::terminal_description();
        description.validate().unwrap();
        let names:Vec<_>=description.commands().unwrap().iter().map(|c|c.operation.to_owned()).collect();
        assert_eq!(names,vec!["terminal_run"]);
        assert_eq!(description.response_bound("terminal_run").unwrap(),Some(1024));
        assert!(description.response_bound("submit_prompt").is_err());
    }

    #[test]
    fn quoted_remote_argv_survives_the_login_shell() {
        let args=["", "a'b", "two words", "$(printf unsafe)", "*", "--flag", "λ"];
        let script=format!("printf '%s\\0' {}",args.iter().map(|a|quote_remote(a)).collect::<Vec<_>>().join(" "));
        let output=std::process::Command::new("/bin/sh").args(["-c",&script]).output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout,args.join("\0").into_bytes().into_iter().chain([0]).collect::<Vec<_>>());
    }

    #[test]
    fn an_offer_can_be_claimed_once_and_never_after_expiry() {
        let ticket=Ticket{deadline:Instant::now()+ACCEPT_WINDOW,state:AtomicU8::new(0)};
        assert!(ticket.claim());
        assert!(!ticket.claim());
        let ticket=Ticket{deadline:Instant::now(),state:AtomicU8::new(0)};
        assert!(!ticket.claim());
        let ticket=Ticket{deadline:Instant::now()+ACCEPT_WINDOW,state:AtomicU8::new(0)};
        assert!(ticket.expire());
        assert!(!ticket.claim());
    }
}
