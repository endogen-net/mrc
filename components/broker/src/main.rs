//! Broker owns listeners, buffered live attachments and opt-in collection.
mod live;
mod inspection;
mod collection;
mod ssh;
mod endpoints;
mod registration;
use protocol::interfaces::broker::*;
use std::{collections::BTreeMap,io,os::{fd::AsRawFd,unix::fs::{DirBuilderExt,OpenOptionsExt,PermissionsExt}},path::{Path,PathBuf},sync::{Arc,Mutex}};
use tokio::{io::{AsyncBufRead,AsyncBufReadExt,AsyncRead,AsyncWriteExt,BufReader},net::{UnixListener,UnixStream},sync::{broadcast,Semaphore,OwnedSemaphorePermit},task::JoinSet};
use clap::Parser;
fn report_io(code:&str,error:&io::Error,mut facts:serde_json::Map<String,serde_json::Value>){
 facts.extend(mrc_reporting::io_facts(error));let context=mrc_reporting::Reporter::new("mrc-broker",env!("CARGO_PKG_VERSION")).context(None,None,None);
 let _=context.error(code,"Broker boundary failed",facts,None,false);
}
fn terminal(code:&str,error:&io::Error,outcome:protocol::message::ErrorOutcome)->i32 {
 let context=mrc_reporting::Reporter::new("mrc-broker",env!("CARGO_PKG_VERSION")).context(None,None,None);
 let result=context.error(code,"Broker service could not complete",mrc_reporting::io_facts(error),Some(outcome),false);
 if result.is_err()||mrc_reporting::delivery_failed()||outcome==protocol::message::ErrorOutcome::DeliveryFailed{3}else if outcome==protocol::message::ErrorOutcome::Rejected{2}else{1}
}
const MAX_CONNECTIONS:usize=128;
const MEMORY:usize=64*1024*1024;
struct Frame {bytes:Vec<u8>,_permits:Vec<OwnedSemaphorePermit>}
#[derive(Debug)]
struct FrameFailure {error:io::Error,code:&'static str,accepted_bytes:usize,pending_bytes:usize,limit:usize}
impl From<FrameFailure> for io::Error {fn from(failure:FrameFailure)->Self{failure.error}}
impl FrameFailure {
 fn facts(&self)->serde_json::Value {serde_json::json!({"accepted_frame_bytes":self.accepted_bytes,"pending_buffer_bytes":self.pending_bytes,"limit_bytes":self.limit})}
}
struct Target {live:Arc<live::Fanout>,collection:Arc<collection::Collector>,path:String,sender:broadcast::Sender<Arc<Frame>>,identity:endpoints::Identity,listener:tokio::task::AbortHandle}
struct Exported {target_id:String,config:protocol::interfaces::ssh::Export,forward:Option<ssh::Forward>}
struct State {presences:BTreeMap<String,Arc<tokio::sync::Mutex<output_registration::Presence>>>,references:BTreeMap<String,protocol::interfaces::host::RegistrationRef>,definitions:BTreeMap<String,endpoints::Definition>,coordination:Arc<tokio::sync::Mutex<()>>,exports:BTreeMap<String,Exported>,directory:PathBuf,targets:BTreeMap<String,Target>,workers:JoinSet<()>,retiring_exports:JoinSet<()>,budget:Arc<Semaphore>,connections:Arc<Semaphore>}
type Shared=Arc<Mutex<State>>;
async fn frame<R:AsyncBufRead+Unpin>(reader:&mut R,limit:usize,budget:&Arc<Semaphore>)->Result<Frame,FrameFailure> {
 let mut bytes=Vec::new();let mut permits=vec![];
 loop {
  let available=reader.fill_buf().await.map_err(|error|FrameFailure{error,code:"producer_read_failed",accepted_bytes:bytes.len(),pending_bytes:0,limit})?;
  if available.is_empty(){return Err(FrameFailure{error:io::Error::new(io::ErrorKind::UnexpectedEof,"closed"),code:if bytes.is_empty(){"clean_eof"}else{"producer_frame_truncated"},accepted_bytes:bytes.len(),pending_bytes:0,limit});}
  let end=available.iter().position(|b|*b==b'\n');let size=end.map_or(available.len(),|n|n+1);
  if bytes.len()+size>limit{return Err(FrameFailure{error:io::Error::other("frame too large"),code:"producer_frame_limit",accepted_bytes:bytes.len(),pending_bytes:size,limit});}
  permits.push(budget.clone().try_acquire_many_owned(size as u32).map_err(|_|FrameFailure{error:io::Error::other("broker memory limit"),code:"producer_memory_limit",accepted_bytes:bytes.len(),pending_bytes:size,limit})?);
  bytes.extend_from_slice(&available[..size]);reader.consume(size);
  if end.is_some(){return Ok(Frame{bytes,_permits:permits});}
 }
}
#[cfg(test)]
async fn producer<R:AsyncRead+Unpin>(stream:R,id:String,sender:broadcast::Sender<Arc<Frame>>,budget:Arc<Semaphore>) {
 producer_buffered(stream,id,sender,budget,None,None).await;
}
async fn producer_buffered<R:AsyncRead+Unpin>(stream:R,id:String,sender:broadcast::Sender<Arc<Frame>>,budget:Arc<Semaphore>,collection:Option<Arc<collection::Collector>>,live:Option<Arc<live::Fanout>>) {
 let connection_id=mrc_reporting::fresh_id();
 if let Err((code,mut facts))=producer_frames(stream,&id,sender,budget,collection,live).await {
  facts["target_id"]=serde_json::json!(id);facts["connection_id"]=serde_json::json!(connection_id);facts["phase"]=serde_json::json!("output_ingress");
  let context=mrc_reporting::Reporter::new("mrc-broker",env!("CARGO_PKG_VERSION")).context(None,Some(connection_id),Some("output_ingress".into()));
  let _=context.error(code,"Broker rejected output ingress",facts.as_object().unwrap().clone(),None,false);
 }
}
async fn producer_frames<R:AsyncRead+Unpin>(stream:R,id:&str,sender:broadcast::Sender<Arc<Frame>>,budget:Arc<Semaphore>,collection:Option<Arc<collection::Collector>>,live:Option<Arc<live::Fanout>>)->Result<(),(&'static str,serde_json::Value)> {
 let mut reader=BufReader::new(stream);
 let mut accepted_records=0u64;let mut accepted_bytes=0u64;
 loop {
  let frame=match frame(&mut reader,protocol::output::MAX_RECORD,&budget).await {
   Ok(frame)=>frame,Err(error) if error.code=="clean_eof"=>return Ok(()),Err(error)=>{
    let mut facts=error.facts();facts.as_object_mut().unwrap().extend(mrc_reporting::io_facts(&error.error));
    facts["accepted_records"]=accepted_records.into();facts["accepted_bytes"]=accepted_bytes.into();return Err((error.code,facts));
   }
  };
  let record:protocol::output::Record=protocol::codec::decode_detailed(&frame.bytes,protocol::output::MAX_RECORD).map_err(|error|("producer_record_invalid",serde_json::json!({"validation":error.location(),"frame_bytes":frame.bytes.len(),"accepted_records":accepted_records,"accepted_bytes":accepted_bytes})))?;
  if record.target_id!=id{return Err(("producer_target_mismatch",serde_json::json!({"expected_target":id,"observed_target":record.target_id,"trace_id":record.trace_id,"instance_id":record.instance_id,"component":record.component,"frame_bytes":frame.bytes.len(),"accepted_records":accepted_records,"accepted_bytes":accepted_bytes})));}
  if let Some(c)=&collection{c.append(&frame.bytes);}
  if let Some(live)=&live{live.send(&frame.bytes);}
  accepted_records+=1;accepted_bytes+=frame.bytes.len() as u64;
  // Broadcast has no subscribers when detached. send then drops immediately.
  let _=sender.send(Arc::new(frame));
 }
}
async fn ingress(listener:UnixListener,id:String,sender:broadcast::Sender<Arc<Frame>>,budget:Arc<Semaphore>,connections:Arc<Semaphore>,collection:Arc<collection::Collector>,live:Arc<live::Fanout>) {
 let mut producers=JoinSet::new();
 loop {tokio::select!{
  Some(_)=producers.join_next(),if !producers.is_empty()=>{},
  accepted=listener.accept()=>{
   let (stream,_)=match accepted {Ok(value)=>value,Err(error)=>{report_io("ingress_accept_failed",&error,serde_json::json!({"target_id":id,"phase":"accept"}).as_object().unwrap().clone());break;}};
   let Ok(permit)=connections.clone().try_acquire_owned() else {report_io("ingress_connection_limit",&io::Error::other("Broker connection capacity reached"),serde_json::json!({"target_id":id,"phase":"admission","limit":MAX_CONNECTIONS}).as_object().unwrap().clone());drop(stream);continue};
   let (id,sender,budget)=(id.clone(),sender.clone(),budget.clone());
   let collection=collection.clone();let live=live.clone();
   producers.spawn(async move{let _permit=permit;producer_buffered(stream,id,sender,budget,Some(collection),Some(live)).await;});
  }
 }}
}
fn restore(state: &mut State, id: &str) -> io::Result<String> {
    let path = endpoints::path(&state.directory, id);
    if let Some(target) = state.targets.get(id)
        && !target.listener.is_finished()
        && endpoints::identity(Path::new(&path)).ok() == Some(target.identity)
    {
        return Ok(path);
    }
    let (listener, identity) = endpoints::bind(Path::new(&path))?;
    let (sender,collection,live) = if let Some(old) = state.targets.remove(id) {
        old.listener.abort();
        (old.sender,old.collection,old.live)
    } else {
        (broadcast::channel(16).0,Arc::new(collection::Collector::new()),Arc::new(live::Fanout::new(&state.directory)))
    };
    let task = state.workers.spawn(ingress(
        listener,
        id.into(),
        sender.clone(),
        state.budget.clone(),
        state.connections.clone(),
        collection.clone(),
        live.clone(),
    ));
    state.targets.insert(
        id.into(),
        Target {
            live,collection,
            path: path.clone(),
            sender,
            identity,
            listener: task,
        },
    );
    Ok(path)
}
fn open(state: &mut State, id: &str) -> io::Result<String> {
    if let Some(d) = state.definitions.get(id) {
        if d.deleting {
            return Err(io::Error::other("endpoint deletion pending"));
        }
    } else {
        let mut updated = state.definitions.clone();
        updated.insert(
            id.into(),
            endpoints::Definition {
                advertisement: None,
                deleting: false,
            },
        );
        endpoints::save(&state.directory, &updated)?;
        state.definitions = updated;
    }
    restore(state, id)
}

async fn control(stream:UnixStream,state:Shared,stop:tokio::sync::watch::Receiver<bool>)->io::Result<()> {
 let budget=state.lock().expect("state").budget.clone();
 let mut reader=BufReader::new(stream);
 let input=tokio::time::timeout(std::time::Duration::from_secs(5),frame(&mut reader,MAX_CONTROL,&budget)).await??;
 let request:Request=protocol::codec::decode(&input.bytes,MAX_CONTROL).map_err(io::Error::other)?;drop(input);
 let configured=match &request.command {
  Command::Register{target_id,host_socket,select,scope}=>Some(registration::configure(&state,target_id,Some(registration::Advertisement{host_socket:host_socket.clone(),select:select.clone(),scope:scope.clone()}),false,None).await),
  Command::Delete{target_id,expected_collection}=>Some(registration::configure(&state,target_id,None,true,*expected_collection).await),_=>None,
 };
 let context=mrc_reporting::Reporter::new("mrc-broker",env!("CARGO_PKG_VERSION")).context(None,Some(request.request_id.to_string()),Some("control".into()));
 let exposed=match &request.command {
    Command::Expose{target_id,export_id,export}=>Some(expose(&state,target_id,export_id,export,&context).await),
    Command::Route{target_id,socket_path,connection}=>Some(route(&state,target_id,socket_path,connection,&stop,&context).await),
    _=>None,
 };
 let collected=if let Command::ReadCollection{target_id,collection_id,offset,max_bytes,wait_ms}=&request.command {
  let collector={let s=state.lock().expect("state");s.targets.get(target_id).filter(|_|s.definitions.get(target_id).is_some_and(|d|!d.deleting)).map(|t|t.collection.clone())};
  Some(if let Some(c)=collector{c.read(target_id,collection_id,*offset,*max_bytes,*wait_ms,stop.clone()).await}else{collection::failure("not_found")})
 }else{None};
 let (reply,receiver)={
  let mut state=state.lock().expect("state");
  match request.command {
   Command::ConfigureCollection{target_id,enabled,max_bytes}=>{
    let reply=if let Some(t)=state.targets.get(&target_id).filter(|_|state.definitions.get(&target_id).is_some_and(|d|!d.deleting)){
     match t.collection.configure(&state.directory,enabled,max_bytes){Ok(collection)=>Reply::CollectionConfigured{target_id,collection},Err(code)=>collection::failure(code)}
    }else{collection::failure("not_found")};(reply,None)
   },
   Command::ReadCollection{..}=>(collected.expect("collection read"),None),
   Command::Register{..}|Command::Delete{..}=>(configured.expect("configuration result"),None),
   Command::Open{target_id}=>match open(&mut state,&target_id){Ok(socket_path)=>(Reply::Opened{target_id,socket_path},None),Err(error)=>{let _=context.error("endpoint_unavailable","Broker endpoint could not be opened",mrc_reporting::io_facts(&error),None,false);(Reply::Error {code:"endpoint_unavailable".into(), effects_uncertain:true},None)}},
   Command::Attach{target_id}=>match state.targets.get(&target_id).filter(|_|state.definitions.get(&target_id).is_some_and(|d|!d.deleting)){Some(t)=>match t.live.subscribe(){Ok(reader)=>(Reply::Attached{target_id},Some(reader)),Err(_)=>(Reply::Error{code:"endpoint_unavailable".into(),effects_uncertain:false},None)},None=>(Reply::Error {code:"not_found".into(), effects_uncertain:false},None)},
   Command::Expose{..}|Command::Route{..}=>(exposed.expect("exposure result"),None),
   Command::Inspect{target_id}=>(inspection::inspect(&mut state,&target_id),None),
   Command::List{}=>(Reply::Targets{target_ids:state.definitions.keys().cloned().collect()},None)
  }
 };
 let report_id=if let Reply::Error{code,effects_uncertain}=&reply {
  let context=mrc_reporting::Reporter::new("mrc-broker",env!("CARGO_PKG_VERSION")).context(None,Some(request.request_id.to_string()),Some("control".into()));
  Some(context.error(code,"Broker control request could not complete",serde_json::json!({"effects_uncertain":effects_uncertain}).as_object().unwrap().clone(),None,false)?.id().to_owned())
 }else{None};
 let mut response=protocol::codec::encode(&Response{request_id:request.request_id,report_id,protocol:Protocol::MrcBroker,version:VERSION,reply},protocol::interfaces::broker::MAX_RESPONSE).map_err(io::Error::other)?;response.push(b'\n');
 tokio::time::timeout(std::time::Duration::from_secs(2),reader.get_mut().write_all(&response)).await??;
 if let Some(mut receiver)=receiver {
  let mut stop=stop;
  loop {
   tokio::select!{
    _=stop.changed()=>break,
    // EOF, or any further consumer input, ends this attachment.
    _=reader.fill_buf()=>break,
    received=receiver.recv()=>{
     let frame=received?;
     tokio::select!{_=stop.changed()=>break,result=reader.get_mut().write_all(&frame)=>{result?;}}
    }
   }
  }
 }
 Ok(())
}
async fn expose(state:&Shared,target_id:&str,export_id:&str,config:&protocol::interfaces::ssh::Export,context:&mrc_reporting::Context)->Reply {
 let coordination=state.lock().expect("state").coordination.clone();let _guard=coordination.lock().await;
 let path={let mut s=state.lock().expect("state");
    if s.definitions.get(target_id).is_none_or(|d|d.deleting){return Reply::Error {code:"not_found".into(), effects_uncertain:false};}
    let Some(target)=s.targets.get(target_id)else{return Reply::Error {code:"not_found".into(), effects_uncertain:false};};
    let path=target.path.clone();
    if s.poll_export(export_id) {
        let export=&s.exports[export_id];
        return if export.target_id==target_id && export.config==*config {
            Reply::Exposed{target_id:target_id.into(),export_id:export_id.into(),socket_path:config.remote_socket.to_string_lossy().into_owned()}
        }else{Reply::Error {code:"export_conflict".into(), effects_uncertain:false}};
    }
    if s.exports.contains_key(export_id){return Reply::Error {code:"export_unavailable".into(), effects_uncertain:true};}
    if s.export_capacity_reached(){return Reply::Error {code:"export_unavailable".into(), effects_uncertain:false};}
    s.exports.insert(export_id.into(),Exported{target_id:target_id.into(),config:config.clone(),forward:None});path
 };
 match ssh::Forward::start(config,Path::new(&path),context.clone()).await {
    Ok(forward)=>{state.lock().expect("state").exports.get_mut(export_id).expect("reserved export").forward=Some(forward);Reply::Exposed{target_id:target_id.into(),export_id:export_id.into(),socket_path:config.remote_socket.to_string_lossy().into_owned()}},
    Err(_)=>{state.lock().expect("state").exports.remove(export_id);Reply::Error {code:"export_unavailable".into(), effects_uncertain:true}},
 }
}
/// Idempotent while the exact endpoint and connection are still owned and live.
async fn route(state:&Shared,target_id:&str,socket_path:&str,connection:&protocol::interfaces::ssh::Connection,stop:&tokio::sync::watch::Receiver<bool>,context:&mrc_reporting::Context)->Reply {
 let coordination=state.lock().expect("state").coordination.clone();let _guard=coordination.lock().await;
 if *stop.borrow(){return Reply::Error {code:"export_unavailable".into(), effects_uncertain:false};}
 let directory={let mut s=state.lock().expect("state");
    if s.definitions.get(target_id).is_none_or(|d|d.deleting) || s.targets.get(target_id).is_none_or(|t|t.path!=socket_path){return Reply::Error {code:"not_found".into(), effects_uncertain:false};}
    let candidates:Vec<_>=s.exports.iter()
        .filter(|(_,e)|e.target_id==target_id && e.config.ssh_binary==connection.ssh_binary && e.config.config_file==connection.config_file && e.config.destination==connection.destination)
        .map(|(id,_)|id.clone()).collect();
    let mut unconfirmed=false;
    for id in candidates {
        if s.poll_export(&id) {
            let path=s.exports[&id].config.remote_socket.to_string_lossy().into_owned();
            return Reply::Exposed{target_id:target_id.into(),export_id:id,socket_path:path};
        }
        unconfirmed|=s.exports.contains_key(&id);
    }
    if unconfirmed{return Reply::Error {code:"export_unavailable".into(), effects_uncertain:true};}
    if s.export_capacity_reached(){return Reply::Error {code:"export_unavailable".into(), effects_uncertain:false};}
    s.directory.clone()
 };
 match ssh::allocated(connection,&directory,Path::new(socket_path),context.clone()).await {
    Ok((config,forward))=>{
        let export_id=uuid::Uuid::new_v4().simple().to_string();
        let socket_path=config.remote_socket.to_string_lossy().into_owned();
        state.lock().expect("state").exports.insert(export_id.clone(),Exported{target_id:target_id.into(),config,forward:Some(forward)});
        Reply::Exposed{target_id:target_id.into(),export_id,socket_path}
    },
    // Forwarding may have created remote state before an acknowledgement was lost.
    // The transport returns no proof of rollback; never infer it from error text.
    Err(error)=>{report_io("output_export_failed",&error,Default::default());Reply::Error {code:"export_unavailable".into(), effects_uncertain:true}},
 }
}
#[derive(Parser)]
#[command(name="mrc-broker",about="Persistent receiving endpoints with bounded live output fanout")]
struct Options {#[arg(long)] directory:PathBuf}
fn shutdown_error(first: &mut Option<io::Error>, phase: &str, error: io::Error) {
    if first.is_some() {
        let facts = serde_json::json!({"phase": phase}).as_object().unwrap().clone();
        report_io("broker_shutdown_failed", &error, facts);
    } else {
        *first = Some(error);
    }
}
async fn serve(directory:&Path,emergency:&mut mrc_emergency::Boundary)->io::Result<()> {
 if directory.to_str().is_none()||!directory.is_absolute(){return Err(io::Error::other("absolute directory required"));}
 match std::fs::DirBuilder::new().mode(0o700).create(directory){Ok(())=>{},Err(e)if e.kind()==io::ErrorKind::AlreadyExists=>{},Err(e)=>return Err(e)}
 use std::os::unix::fs::MetadataExt;
 let metadata=std::fs::symlink_metadata(directory)?;
 if !metadata.is_dir()||metadata.uid()!=unsafe{libc::geteuid()}||metadata.permissions().mode()&0o077!=0{return Err(io::Error::other("broker directory must be private and owned by this user"));}
 let lock=std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(directory.join("lock"))?;
 if unsafe{libc::flock(lock.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)}!=0{return Err(io::Error::last_os_error());}
 let mut int=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
 let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
 let definitions=endpoints::load(directory)?;
 let control_path=directory.join("control.sock");
 let (listener,control_identity)=endpoints::bind(&control_path)?;
 let mut state=State{presences:BTreeMap::new(),references:BTreeMap::new(),definitions,coordination:Arc::new(tokio::sync::Mutex::new(())),exports:BTreeMap::new(),directory:directory.into(),targets:BTreeMap::new(),workers:JoinSet::new(),retiring_exports:JoinSet::new(),budget:Arc::new(Semaphore::new(MEMORY)),connections:Arc::new(Semaphore::new(MAX_CONNECTIONS))};
 for id in state.definitions.keys().cloned().collect::<Vec<_>>(){
  if !state.definitions[&id].deleting && let Err(e)=restore(&mut state,&id){report_io("endpoint_degraded",&e,serde_json::json!({"target_id":id}).as_object().unwrap().clone());}
 }
 let state=Arc::new(Mutex::new(state));let mut clients=JoinSet::new();
 let (stop,stopped)=tokio::sync::watch::channel(false);
 let maintainer=tokio::spawn(registration::maintenance(state.clone(),stopped.clone()));
 let mut transport_tick=tokio::time::interval(std::time::Duration::from_millis(100));
 let mut service_failure=None;
 emergency.finish();
 loop {tokio::select!{
  _=int.recv()=>break,_=term.recv()=>break,
  _=transport_tick.tick()=>{
   let mut s=state.lock().expect("state");
   while let Some(result)=s.workers.try_join_next(){if let Err(error)=result && !error.is_cancelled(){report_io("listener_worker_failed",&io::Error::other(error),Default::default());}}
   if mrc_reporting::delivery_failed() && s.exports.values().any(|e|e.forward.is_some()){
       service_failure=Some(io::Error::other("Broker report delivery failed"));break;
   }
   s.poll_exports();
  },
  Some(_)=clients.join_next(),if !clients.is_empty()=>{},
  accepted=listener.accept()=>{
   let(stream,_)=match accepted{Ok(value)=>value,Err(error)=>{service_failure=Some(error);break;}};
   let permit=state.lock().expect("state").connections.clone().try_acquire_owned();
   let Ok(permit)=permit else{drop(stream);continue};let state=state.clone();
   let stopped=stopped.clone();clients.spawn(async move{let _permit=permit;if let Err(error)=control(stream,state,stopped).await{report_io("control_transport_failed",&error,Default::default());}});
  }
 }}
 stop.send_replace(true);
 // Allow an in-progress export to publish ownership or clean up its namespace.
 // Queued Route requests see stop after acquiring coordination and do no effects.
 if tokio::time::timeout(std::time::Duration::from_secs(70),async {while clients.join_next().await.is_some(){}}).await.is_err(){
    shutdown_error(&mut service_failure,"control_drain",io::Error::other("Broker setup shutdown unconfirmed"));
    clients.abort_all();while clients.join_next().await.is_some(){}
 }
 if let Err(error)=maintainer.await{shutdown_error(&mut service_failure,"maintenance",io::Error::other(error));}
 if let Err(error)=registration::shutdown(&state).await{shutdown_error(&mut service_failure,"registration",error);}
 let (mut exports,mut retiring)={
    let mut state=state.lock().expect("state");
    (std::mem::take(&mut state.exports),std::mem::take(&mut state.retiring_exports))
 };
 for e in exports.values_mut(){if let Some(f)=&mut e.forward && let Err(error)=f.stop().await{shutdown_error(&mut service_failure,"export",error);}}
 while let Some(result)=retiring.join_next().await{if let Err(error)=result{shutdown_error(&mut service_failure,"retired_export",io::Error::other(error));}}
 let (mut workers,paths)={let mut state=state.lock().expect("state");(std::mem::take(&mut state.workers),state.targets.values().map(|t|(t.path.clone(),t.identity)).collect::<Vec<_>>())};
 workers.abort_all();while workers.join_next().await.is_some(){}
 for (path,identity) in paths{if let Err(error)=endpoints::remove_owned(Path::new(&path),identity){shutdown_error(&mut service_failure,"endpoint_unlink",error);}}
 if let Err(error)=endpoints::remove_owned(&control_path,control_identity){shutdown_error(&mut service_failure,"control_unlink",error);}
 drop(lock);service_failure.map_or(Ok(()),Err)
}
macro_rules! static_output {
 ($($arg:tt)*)=>{{use std::io::Write;if let Err(error)=writeln!(std::io::stdout().lock(),$($arg)*){
 let context=mrc_reporting::Reporter::new("mrc-broker",env!("CARGO_PKG_VERSION")).context(None,None,None);
 let _=context.error("output_delivery_failed","Required output could not be delivered",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::DeliveryFailed),false);std::process::exit(3);
 }}};
}
fn main(){
 let mut emergency=mrc_emergency::Boundary::from_environment(mrc_emergency::Entry::MrcBroker,env!("CARGO_PKG_VERSION"));
 if let Err(code)=mrc_invocation::observation::initialize("mrc-broker",env!("CARGO_PKG_VERSION")){
  let error=mrc_invocation::observation::RetentionSelection::from_env().err().expect("failed observer initialization");
  emergency.failure("observer_configuration_failed",mrc_reporting::io_facts(&error));std::process::exit(code);
 }
 let runtime=match tokio::runtime::Builder::new_multi_thread().enable_all().build(){
  Ok(runtime)=>runtime,Err(error)=>{
   emergency.failure("runtime_start_failed",mrc_reporting::io_facts(&error));
   let context=mrc_reporting::Reporter::new("mrc-broker",env!("CARGO_PKG_VERSION")).context(None,None,None);
   let _=context.error("runtime_start_failed","Required asynchronous runtime could not start",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::Failed),false);
   std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});
  }
 };
 runtime.block_on(main_async(&mut emergency));
 runtime.shutdown_timeout(std::time::Duration::from_millis(100));
}
async fn main_async(emergency:&mut mrc_emergency::Boundary){
 if std::env::args().skip(1).collect::<Vec<_>>()==["describe","--json"]{
  static_output!("{}",serde_json::json!({"service":"mrc-broker","protocol":"mrc-broker","version":VERSION,"request":protocol::schemas::generated::<Request>(),"response":protocol::schemas::generated::<Response>(),"record":protocol::schemas::generated::<protocol::output::Record>(),"retention":"opt-in process-lifetime bounded collection","ordering":"per producer connection only","max_request_bytes":MAX_CONTROL,"max_response_bytes":protocol::interfaces::broker::MAX_RESPONSE,"max_record_bytes":protocol::output::MAX_RECORD,"memory_bytes":MEMORY}));return;
 }
 let options=match Options::try_parse(){Ok(options)=>options,Err(error)=>{
  if matches!(error.kind(),clap::error::ErrorKind::DisplayHelp|clap::error::ErrorKind::DisplayVersion){
   use std::io::Write;if let Err(error)=write!(std::io::stdout().lock(),"{error}"){std::process::exit(terminal("output_delivery_failed",&error,protocol::message::ErrorOutcome::DeliveryFailed));}return;
  }
  emergency.failure("invalid_cli",serde_json::json!({"source_exclusion":"argument bytes excluded"}).as_object().unwrap().clone());
  std::process::exit(terminal("invalid_cli",&io::Error::new(io::ErrorKind::InvalidInput,"Invalid Broker command line; argument bytes excluded"),protocol::message::ErrorOutcome::Rejected));
 }};
 if let Err(error)=serve(&options.directory,emergency).await{emergency.failure("startup_failed",mrc_reporting::io_facts(&error));std::process::exit(terminal("service_failed",&error,protocol::message::ErrorOutcome::Failed));}
 if mrc_reporting::delivery_failed(){std::process::exit(3);}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn ingress_frame_evidence_distinguishes_eof_truncation_and_capacity() {
        let budget=Arc::new(Semaphore::new(100));
        for (input,limit,code,accepted,pending) in [(b"".as_slice(),10,"clean_eof",0,0),(b"abc".as_slice(),10,"producer_frame_truncated",3,0),(b"abc\n".as_slice(),3,"producer_frame_limit",0,4)] {
            let mut reader=BufReader::new(input);
            let error=match frame(&mut reader,limit,&budget).await {Err(error)=>error,Ok(_)=>panic!("unexpected frame")};
            assert_eq!(error.code,code);assert_eq!(error.accepted_bytes,accepted);assert_eq!(error.pending_bytes,pending);
        }
        let mut reader=BufReader::new(b"abc\n".as_slice());
        let budget=Arc::new(Semaphore::new(3));
        let error=match frame(&mut reader,10,&budget).await {Err(error)=>error,Ok(_)=>panic!("unexpected frame")};
        assert_eq!(error.code,"producer_memory_limit");assert_eq!(error.facts()["pending_buffer_bytes"],4);
    }
    #[tokio::test]
    async fn ingress_rejection_preserves_validation_target_and_prior_extent() {
        let mut record:protocol::output::Record=protocol::codec::decode(&record(A,0),protocol::output::MAX_RECORD).unwrap();
        record.target_id="expected".into();record.values.get_mut("").unwrap()["secret"]=json!("do-not-archive");
        let mut bytes=protocol::codec::encode(&record,protocol::output::MAX_RECORD).unwrap();bytes.push(b'\n');let accepted=bytes.len();
        record.target_id="wrong".into();
        bytes.extend(protocol::codec::encode(&record,protocol::output::MAX_RECORD).unwrap());bytes.push(b'\n');
        let (sender,_)=broadcast::channel(2);let budget=Arc::new(Semaphore::new(MEMORY));
        let (code,facts)=producer_frames(bytes.as_slice(),"expected",sender.clone(),budget.clone(),None,None).await.unwrap_err();
        assert_eq!(code,"producer_target_mismatch");assert_eq!(facts["expected_target"],"expected");assert_eq!(facts["observed_target"],"wrong");assert_eq!(facts["accepted_records"],1);assert_eq!(facts["accepted_bytes"],accepted);assert!(!facts.to_string().contains("do-not-archive"));
        let (code,facts)=producer_frames(b"{broken}\n".as_slice(),"expected",sender.clone(),budget.clone(),None,None).await.unwrap_err();
        assert_eq!(code,"producer_record_invalid");assert!(facts["validation"].is_object());
        assert!(producer_frames(b"".as_slice(),"expected",sender,budget,None,None).await.is_ok());
    }
    use serde_json::json;
    fn record(trace:&str,index:usize)->Vec<u8> {
        let value=json!({"protocol":"mrc-output","version":2,"trace_id":trace,"timestamp_ms":1,"target_id":"shared","component":"fixture","instance_id":"instance","kind":"diagnostic","surface":"diagnostic","values":{"":{"index":index}}});
        format!("{value}\n").into_bytes()
    }
    const A:&str="12345678-1234-4234-8234-123456789abc";
    const B:&str="12345678-1234-4234-8234-123456789abd";
    #[tokio::test]
    async fn fragmented_frames_are_bounded_and_budget_is_released() {
        let budget=Arc::new(Semaphore::new(10));
        let (mut writer,reader)=tokio::io::duplex(32);
        writer.write_all(b"one\ntwo\n").await.unwrap();drop(writer);
        let mut reader=BufReader::with_capacity(2,reader);
        let first=frame(&mut reader,4,&budget).await.unwrap();assert_eq!(first.bytes,b"one\n");assert_eq!(budget.available_permits(),6);
        drop(first);assert_eq!(budget.available_permits(),10);
        assert!(frame(&mut reader,3,&budget).await.is_err());assert_eq!(budget.available_permits(),10);
    }
    #[tokio::test]
    async fn concurrent_producers_keep_complete_frames_and_per_connection_order() {
        let budget=Arc::new(Semaphore::new(MEMORY));let(sender,mut receiver)=broadcast::channel(16);
        let mut tasks=JoinSet::new();
        for trace in [A,B] {
            let (mut writer,reader)=tokio::io::duplex(1024);
            let sender=sender.clone();let budget=budget.clone();
            tasks.spawn(async move {producer(reader,"shared".into(),sender,budget).await;});
            for index in 0..3 {writer.write_all(&record(trace,index)).await.unwrap();}
        }
        while let Some(result)=tasks.join_next().await{result.unwrap();}
        let mut seen=BTreeMap::<String,Vec<usize>>::new();
        for _ in 0..6 {
            let frame=receiver.recv().await.unwrap();let record:protocol::output::Record=protocol::codec::decode(&frame.bytes,protocol::output::MAX_RECORD).unwrap();
            seen.entry(record.trace_id.to_string()).or_default().push(record.values[""]["index"].as_u64().unwrap() as usize);
        }
        assert_eq!(seen[A],vec![0,1,2]);assert_eq!(seen[B],vec![0,1,2]);
        assert_eq!(budget.available_permits(),MEMORY);
    }
    #[tokio::test]
    async fn detached_output_is_discarded_and_never_replayed() {
        let budget=Arc::new(Semaphore::new(MEMORY));let(sender,receiver)=broadcast::channel(16);drop(receiver);
        let(mut writer,reader)=tokio::io::duplex(1024);writer.write_all(&record(A,0)).await.unwrap();drop(writer);
        producer(reader,"shared".into(),sender.clone(),budget.clone()).await;
        assert_eq!(budget.available_permits(),MEMORY);let mut receiver=sender.subscribe();assert!(receiver.try_recv().is_err());
    }
    #[tokio::test]
    async fn malformed_and_misdirected_producers_cannot_publish() {
        for bytes in [b"not JSON\n".to_vec(),record(A,0)] {
            let budget=Arc::new(Semaphore::new(MEMORY));let(sender,mut receiver)=broadcast::channel(16);
            let(mut writer,reader)=tokio::io::duplex(1024);writer.write_all(&bytes).await.unwrap();drop(writer);
            producer(reader,"other-target".into(),sender,budget.clone()).await;
            assert!(receiver.try_recv().is_err());assert_eq!(budget.available_permits(),MEMORY);
        }
    }
    #[tokio::test]
    async fn restoration_preserves_consumer_subscription_and_desired_endpoint() {
        let directory=tempfile::tempdir().unwrap();
        let mut state=State{presences:BTreeMap::new(),references:BTreeMap::new(),definitions:BTreeMap::new(),coordination:Arc::new(tokio::sync::Mutex::new(())),exports:BTreeMap::new(),directory:directory.path().into(),targets:BTreeMap::new(),workers:JoinSet::new(),retiring_exports:JoinSet::new(),budget:Arc::new(Semaphore::new(MEMORY)),connections:Arc::new(Semaphore::new(MAX_CONNECTIONS))};
        let path=open(&mut state,"shared").unwrap();
        let mut consumer=state.targets["shared"].sender.subscribe();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(restore(&mut state,"shared").unwrap(),path);
        let mut producer=UnixStream::connect(&path).await.unwrap();
        producer.write_all(&record(A,0)).await.unwrap();
        let frame=tokio::time::timeout(std::time::Duration::from_secs(2),consumer.recv()).await.unwrap().unwrap();
        assert_eq!(frame.bytes,record(A,0));
        assert!(endpoints::load(directory.path()).unwrap().contains_key("shared"));
    }

}

#[cfg(test)]
mod provisioning_failure_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn precondition_rejection_is_certain_but_failed_remote_setup_is_not() {
        let dir=tempfile::tempdir().unwrap();
        let marker=dir.path().join("attempts");
        let ssh=dir.path().join("ssh-fixture");
        std::fs::write(&ssh,format!("#!/bin/sh\nprintf attempted\\\\n >> '{}'\nexit 255\n",marker.display())).unwrap();
        std::fs::set_permissions(&ssh,std::fs::Permissions::from_mode(0o700)).unwrap();
        let connection=protocol::interfaces::ssh::Connection {ssh_binary:ssh,
            config_file:dir.path().join("config"),destination:"fixture".into()};
        let mut state=State {presences:BTreeMap::new(),references:BTreeMap::new(),definitions:BTreeMap::new(),
            coordination:Arc::new(tokio::sync::Mutex::new(())),exports:BTreeMap::new(),directory:dir.path().into(),
            targets:BTreeMap::new(),workers:JoinSet::new(),retiring_exports:JoinSet::new(),budget:Arc::new(Semaphore::new(MEMORY)),
            connections:Arc::new(Semaphore::new(MAX_CONNECTIONS))};
        let path=open(&mut state,"receiver").unwrap();
        let shared=Arc::new(Mutex::new(state));
        let (_stop,stopped)=tokio::sync::watch::channel(false);
        let reply=route(&shared,"receiver","/wrong.sock",&connection,&stopped,&mrc_reporting::Reporter::new("mrc-broker","test").context(None,None,None)).await;
        assert!(matches!(reply,Reply::Error{effects_uncertain:false,..}));
        assert!(!marker.exists());
        let reply=route(&shared,"receiver",&path,&connection,&stopped,&mrc_reporting::Reporter::new("mrc-broker","test").context(None,None,None)).await;
        assert!(matches!(reply,Reply::Error{ref code,effects_uncertain:true} if code=="export_unavailable"));
        let bytes=protocol::codec::encode(&Response{request_id:uuid::Uuid::new_v4().to_string().parse().unwrap(),report_id:Some(uuid::Uuid::new_v4().to_string()),protocol:Protocol::MrcBroker,version:VERSION,reply},MAX_RESPONSE).unwrap();
        let decoded:Response=protocol::codec::decode(&bytes,MAX_RESPONSE).unwrap();
        assert!(matches!(decoded.reply,Reply::Error{effects_uncertain:true,..}));
        assert_eq!(std::fs::read_to_string(marker).unwrap().matches("attempted").count(),1);
        let mut state=shared.lock().unwrap();
        assert!(state.exports.is_empty());
        state.workers.abort_all();
    }
}
