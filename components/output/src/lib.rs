//! Uniform bounded direct socket transport; no domain, provider or UI policy.
use protocol::output::{Kind, Record, Target};
use std::{collections::{BTreeMap,VecDeque},io::{self,Write},os::fd::{AsRawFd,FromRawFd},os::unix::net::UnixStream,
 sync::{Arc,Mutex,Condvar,atomic::{AtomicBool,AtomicUsize,Ordering}},thread,time::{Duration,Instant}};
const QUEUE_BYTES:usize=protocol::output::MAX_RECORD+65536;
const DRAIN_TIME:Duration=Duration::from_millis(200);
struct Pending {bytes:Vec<u8>,key:Option<String>,budget:Arc<AtomicUsize>}
impl Drop for Pending {fn drop(&mut self){self.budget.fetch_sub(self.bytes.len(),Ordering::Relaxed);}}
#[derive(Default)]
struct Queue {items:VecDeque<Pending>,closed:bool,deadline:Option<Instant>}
#[derive(Default)]
struct Mailbox {queue:Mutex<Queue>,ready:Condvar,budget:Arc<AtomicUsize>}
impl Mailbox {
 fn push(&self,bytes:Vec<u8>,key:Option<String>)->bool {
  let mut queue=self.queue.lock().expect("publication queue");
  if queue.closed{return false;}
  if let Some(key)=&key {queue.items.retain(|p|p.key.as_ref()!=Some(key));}
  if self.budget.try_update(Ordering::Relaxed,Ordering::Relaxed,|n|n.checked_add(bytes.len()).filter(|n|*n<=QUEUE_BYTES)).is_err(){return false;}
  queue.items.push_back(Pending{bytes,key,budget:self.budget.clone()});self.ready.notify_one();true
 }
 fn next(&self)->Option<Pending> {
  let mut queue=self.queue.lock().expect("publication queue");
  while queue.items.is_empty()&&!queue.closed {queue=self.ready.wait(queue).expect("publication queue");}
  queue.items.pop_front()
 }
 fn close(&self){let mut queue=self.queue.lock().expect("publication queue");queue.closed=true;queue.deadline.get_or_insert(Instant::now()+DRAIN_TIME);self.ready.notify_one();}
 fn expired(&self)->bool{self.queue.lock().expect("publication queue").deadline.is_some_and(|d|Instant::now()>=d)}
}
// First loss in a contiguous degraded burst is an ordinary nonterminal owner
// report, never another Output record on the same congested transport. No text
// bodies or socket/SSH configuration are copied into diagnostic facts.
struct Health {context:mrc_reporting::Context,target:String,instance:String,degraded:AtomicBool}
impl Health {
 fn lost(&self,stage:&str,error:Option<&io::Error>){
  if self.degraded.swap(true,Ordering::Relaxed){return;}
  let mut facts=error.map(mrc_reporting::io_facts).unwrap_or_default();
  facts.extend(serde_json::json!({"target_id":self.target,"output_instance_id":self.instance,
   "stage":stage,"queue_byte_limit":QUEUE_BYTES,"delivery":"incomplete; no replay attempted"}).as_object().unwrap().clone());
  if let Ok(header)=self.context.header(protocol::report::Level::Warning,protocol::report::Disposition::Observation,
   "output_delivery_degraded","Selected live Output delivery lost records",facts){let _=self.context.emit(header);}
 }
}
struct Destination {target:Target,mailbox:Arc<Mailbox>,health:Arc<Health>,last:Mutex<BTreeMap<String,Vec<u8>>>,worker:Option<thread::JoinHandle<()>>}
impl Drop for Destination {fn drop(&mut self){self.mailbox.close();if let Some(worker)=self.worker.take(){let _=worker.join();}}}
pub struct Publisher {trace:protocol::TraceId,component:&'static str,instance:String,diagnostic_count:AtomicUsize,diagnostic_bytes:AtomicUsize,destinations:Vec<Destination>}
impl Publisher {
 pub fn new(targets:&[Target],trace:protocol::TraceId,component:&'static str,instance:&str)->Self {
  let destinations=targets.iter().filter(|t|t.select.components.is_empty()||t.select.components.iter().any(|c|c==component)).filter_map(|target|{
   let mailbox=Arc::new(Mailbox::default());let receiver=mailbox.clone();let path=target.producer_sockets.get(component).unwrap_or(&target.socket_path).clone();
   let health=Arc::new(Health{context:mrc_reporting::Reporter::new(component,env!("CARGO_PKG_VERSION")).context(Some(trace),None,Some("output.publish".into())),target:target.id.clone(),instance:instance.into(),degraded:AtomicBool::new(false)});
   let worker_health=health.clone();
   let worker=thread::Builder::new().name("output".into()).spawn(move||{
    let mut stream=None;let mut retry=Instant::now();
    while let Some(pending)=receiver.next(){
     if receiver.expired(){worker_health.lost("shutdown_drain",None);receiver.queue.lock().expect("publication queue").items.clear();break;}
     if stream.is_none(){
      if Instant::now()<retry{worker_health.lost("connect_cooldown",None);continue;}
      match connect(&path){Ok(socket)=>stream=Some(socket),Err(error)=>worker_health.lost("connect",Some(&error))}
      retry=Instant::now()+Duration::from_secs(1);
     }
     if let Some(socket)=&mut stream {
      match send(socket,&pending.bytes,&receiver){
       Err(error)=>{worker_health.lost("send",Some(&error));stream=None;},
       Ok(())=>{
        // A successful frame alone does not end a congested burst. Recovery is
        // observed only after the destination has caught up with its queue.
        if receiver.queue.lock().expect("publication queue").items.is_empty(){worker_health.degraded.store(false,Ordering::Relaxed);}
       },
      }
     }
    }
   });
   let worker=match worker{Ok(worker)=>worker,Err(error)=>{health.lost("worker_start",Some(&error));return None;}};
   Some(Destination{target:target.clone(),mailbox,health,last:Mutex::new(BTreeMap::new()),worker:Some(worker)})
  }).collect();
  Self{trace,component,instance:instance.into(),diagnostic_count:AtomicUsize::new(0),diagnostic_bytes:AtomicUsize::new(0),destinations}
 }
 /// Events retain their native multiplicity; equal text deltas are not duplicates.
 pub fn emit(&self,kind:Kind,payload:&impl serde::Serialize){self.emit_surface(kind,kind.name(),payload);}
 pub fn emit_surface(&self,kind:Kind,surface:&str,payload:&impl serde::Serialize){self.publish(kind,surface,payload,false);}
 /// State snapshots suppress unchanged selected values and replace queued older snapshots.
 /// No timer, debounce delay, polling, inferred value or event replay is introduced.
 pub fn emit_state(&self,kind:Kind,surface:&str,payload:&impl serde::Serialize){self.publish(kind,surface,payload,true);}
 fn publish(&self,kind:Kind,surface:&str,payload:&impl serde::Serialize,state:bool){
  if self.destinations.iter().all(|d|!d.target.selects_surface(self.component,kind,surface)){return;}
  let payload=match serde_json::to_value(payload){Ok(payload)=>payload,Err(_)=>{
   // Custom serializers may put payload contents in their error string.
   for destination in &self.destinations {if destination.target.selects_surface(self.component,kind,surface){destination.health.lost("serialize",None);}}
   return;
  }};
  if kind==Kind::Diagnostic {
   if self.diagnostic_count.fetch_add(1,Ordering::Relaxed)>=256{return;}
   let Ok(bytes)=encode(&payload,60*1024) else{return};
   if self.diagnostic_bytes.fetch_add(bytes.len(),Ordering::Relaxed).saturating_add(bytes.len())>1048576{return;}
  }
  for destination in &self.destinations {
   if !destination.target.selects_surface(self.component,kind,surface){continue;}
   let values=destination.target.select.references(&payload);if values.is_empty(){continue;}
   let key=state.then(||format!("{}:{surface}",kind.name()));
   let mut last=destination.last.lock().expect("publication state");
   // Only small snapshots participate in duplicate suppression; this cache is bounded.
   let fingerprint=if state {encode(&values,65536).ok()}else{None};
   if let (Some(key),Some(value))=(&key,&fingerprint){if last.get(key)==Some(value){continue;}}
   let record=Record{protocol:protocol::output::Protocol::Output,version:protocol::output::VERSION,trace_id:self.trace,
    timestamp_ms:std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0,|d|i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
    target_id:destination.target.id.clone(),component:self.component.into(),instance_id:self.instance.clone(),kind,surface:surface.into(),values};
   let mut bytes=match encode(&record,protocol::output::MAX_RECORD-1){Ok(bytes)=>bytes,Err(error)=>{destination.health.lost("encode",Some(&error));continue;}};bytes.push(b'\n');
   let queued=destination.mailbox.push(bytes,key.clone());
   if !queued{destination.health.lost("queue_capacity",None);}
   // A changed state can be too large to cache or can displace an older queued
   // state before a budget rejection. Never retain that older fingerprint.
   if let Some(key)=&key {last.remove(key);}
   if queued {
    if let (Some(key),Some(value))=(key,fingerprint){
     let previous=last.get(&key).map_or(0,Vec::len);
     if (last.contains_key(&key)||last.len()<64)&&last.values().map(Vec::len).sum::<usize>()-previous+value.len()<=1048576 {last.insert(key,value);}
    }
   }
  }
 }
}
fn encode(value:&impl serde::Serialize,limit:usize)->io::Result<Vec<u8>> {
 struct Buffer{bytes:Vec<u8>,limit:usize}
 impl Write for Buffer {
  fn write(&mut self,b:&[u8])->io::Result<usize>{if b.len()>self.limit-self.bytes.len(){return Err(io::Error::other("output bound"));}self.bytes.extend_from_slice(b);Ok(b.len())}
  fn flush(&mut self)->io::Result<()>{Ok(())}
 }
 let mut buffer=Buffer{bytes:Vec::new(),limit};serde_json::to_writer(&mut buffer,value)?;Ok(buffer.bytes)
}
fn connect(path:&str)->io::Result<UnixStream> {
    let fd=unsafe { libc::socket(libc::AF_UNIX,libc::SOCK_STREAM|libc::SOCK_NONBLOCK|libc::SOCK_CLOEXEC,0) };
    if fd<0 { return Err(io::Error::last_os_error()); }
    let stream=unsafe { UnixStream::from_raw_fd(fd) };
    let mut address:libc::sockaddr_un=unsafe {std::mem::zeroed()};
    address.sun_family=libc::AF_UNIX as _;
    for (to,from) in address.sun_path.iter_mut().zip(path.as_bytes()) { *to=*from as _; }
    let result=unsafe { libc::connect(fd,(&address as *const libc::sockaddr_un).cast(),std::mem::size_of_val(&address) as _) };
    // Unix-domain nonblocking connect reports a full listen queue immediately.
    if result!=0 { return Err(io::Error::last_os_error()); }
    Ok(stream)
}
fn send(stream:&mut UnixStream,bytes:&[u8],mailbox:&Mailbox)->io::Result<()> {
    let deadline=Instant::now()+Duration::from_millis(200);
    let mut offset=0;
    while offset<bytes.len() {
        if Instant::now()>=deadline || mailbox.expired() { return Err(io::Error::new(io::ErrorKind::TimedOut,"output deadline")); }
        match stream.write(&bytes[offset..]) {
            Ok(0)=>return Err(io::Error::new(io::ErrorKind::WriteZero,"output closed")),
            Ok(n)=>offset+=n,
            Err(e) if e.kind()==io::ErrorKind::Interrupted=>{},
            Err(e) if e.kind()==io::ErrorKind::WouldBlock=>{
                let mut poll=libc::pollfd{fd:stream.as_raw_fd(),events:libc::POLLOUT,revents:0};
                unsafe {libc::poll(&mut poll,1,10);}
            },
            Err(e)=>return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
 use super::*;
 use serde_json::json;
 fn selected(fields:serde_json::Value)->(Publisher,Arc<Mailbox>){
  let target:Target=serde_json::from_value(json!({"id":"t","socket_path":"/tmp/unused","select":{"kinds":["data","text"],"surfaces":["text","progress","provider.event"],"fields":fields}})).unwrap();
  let mailbox=Arc::new(Mailbox::default());
  let health=Arc::new(Health{context:mrc_reporting::Reporter::with_writer("fixture","test",io::sink()).context(None,None,None),target:target.id.clone(),instance:"one".into(),degraded:AtomicBool::new(false)});
  let publisher=Publisher{trace:"12345678-1234-4234-8234-123456789abc".parse().unwrap(),component:"fixture",instance:"one".into(),diagnostic_count:AtomicUsize::new(0),diagnostic_bytes:AtomicUsize::new(0),destinations:vec![Destination{target,mailbox:mailbox.clone(),health,last:Mutex::new(BTreeMap::new()),worker:None}]};
  (publisher,mailbox)
 }
 fn drain(mailbox:&Mailbox)->Vec<Record>{mailbox.close();let mut records=vec![];while let Some(p)=mailbox.next(){records.push(protocol::codec::decode(&p.bytes,protocol::output::MAX_RECORD).unwrap());}records}
 #[test]
 fn selected_values_share_one_frame_and_missing_selection_is_silent(){
  let (p,q)=selected(json!(["/value","/future"]));
  p.emit_surface(Kind::Data,"provider.event",&json!({"value":[null,3,{"x":true}],"unselected":"content"}));
  p.emit_surface(Kind::Data,"not-selected",&json!({"value":3}));p.emit_surface(Kind::Data,"provider.event",&json!({"absent":true}));
  let records=drain(&q);assert_eq!(records.len(),1);assert_eq!(records[0].values["/value"],json!([null,3,{"x":true}]));assert_eq!(records[0].surface,"provider.event");
 }
 #[test]
 fn equal_events_survive_and_queued_state_is_latest_without_delay(){
  let (p,q)=selected(json!(["/value"]));
  p.emit_state(Kind::Data,"progress",&json!({"value":1}));p.emit_state(Kind::Data,"progress",&json!({"value":1,"unselected":2}));
  p.emit_surface(Kind::Data,"provider.event",&json!({"value":"same delta"}));p.emit_surface(Kind::Data,"provider.event",&json!({"value":"same delta"}));
  p.emit_state(Kind::Data,"progress",&json!({"value":2}));let records=drain(&q);assert_eq!(records.len(),3);assert_eq!(records[0].values,records[1].values);assert_eq!(records[2].values["/value"],2);
 }
 #[test]
 fn queue_and_replacement_account_for_bytes(){
  let q=Mailbox::default();for _ in 0..12 {assert!(q.push(vec![1],None));}drop(q.next());
  assert!(q.push(vec![1;10],Some("state".into())));assert!(q.push(vec![1;20],Some("state".into())));assert_eq!(q.budget.load(Ordering::Relaxed),31);
  assert!(!q.push(vec![0;QUEUE_BYTES],None));assert_eq!(q.budget.load(Ordering::Relaxed),31);
  q.close();while q.next().is_some(){}assert_eq!(q.budget.load(Ordering::Relaxed),0);
 }
 #[test]
 fn numbered_text_burst_resumes_after_a_stalled_consumer() {
  // No worker drains this destination during the burst. Resume consumption
  // explicitly so the loss pattern is reproducible without timing sleeps.
  let (publisher, queue) = selected(json!(["/sequence"]));
  for sequence in 1..=12 {
   publisher.emit(Kind::Text, &json!({"sequence":sequence}));
  }
  let first = queue.queue.lock().unwrap().items.pop_front().expect("first text frame");
  let first: Record = protocol::codec::decode(&first.bytes, protocol::output::MAX_RECORD).unwrap();
  assert_eq!(first.values["/sequence"], 1);
  publisher.emit(Kind::Text, &json!({"sequence":13}));
  let delivered: Vec<_> = drain(&queue).into_iter()
   .map(|record| record.values["/sequence"].as_u64().unwrap()).collect();
  eprintln!("Received frame 1 followed by {delivered:?} from 13 published frames");
  assert_eq!(delivered,(2..=13).collect::<Vec<_>>());
 }
 #[test]
 fn loss_is_reported_once_per_degraded_burst_with_safe_correlation(){
  #[derive(Clone)]struct Capture(Arc<Mutex<Vec<u8>>>);
  impl Write for Capture{fn write(&mut self,bytes:&[u8])->io::Result<usize>{self.0.lock().unwrap().extend_from_slice(bytes);Ok(bytes.len())}fn flush(&mut self)->io::Result<()>{Ok(())}}
  let capture=Capture(Default::default());let trace="12345678-1234-4234-8234-123456789abc".parse().unwrap();
  let health=Health{context:mrc_reporting::Reporter::with_writer("mrc-run","test",capture.clone()).context(Some(trace),None,Some("output.publish".into())),target:"receiver".into(),instance:"emitter".into(),degraded:AtomicBool::new(false)};
  health.lost("queue_capacity",None);health.lost("queue_capacity",None);
  health.degraded.store(false,Ordering::Relaxed);health.lost("send",Some(&io::Error::from_raw_os_error(libc::EPIPE)));
  let bytes=capture.0.lock().unwrap();let frames:Vec<serde_json::Value>=bytes.split(|b|*b==b'\n').filter(|b|!b.is_empty()).map(|b|serde_json::from_slice(b).unwrap()).collect();
  assert_eq!(frames.len(),2);let header=&frames[0];
  assert_eq!(header["code"],"output_delivery_degraded");assert_eq!(header["trace_id"],trace.to_string());
  assert_eq!(header["facts"]["target_id"],"receiver");assert_eq!(header["disposition"],"observation");assert!(header.get("outcome").is_none());
  assert_eq!(frames[1]["facts"]["stage"],"send");
 }
 #[test]
 fn closing_sets_one_shared_drain_deadline_not_one_per_record(){
  let q=Mailbox::default();for _ in 0..100 {assert!(q.push(vec![1],None));}
  q.close();let deadline=q.queue.lock().unwrap().deadline.unwrap();q.close();
  assert_eq!(q.queue.lock().unwrap().deadline,Some(deadline));
  q.queue.lock().unwrap().deadline=Some(Instant::now()-Duration::from_secs(1));assert!(q.expired());
 }
 #[test]
 fn unix_publisher_preserves_a_small_ordered_burst(){
  use std::io::{BufRead,BufReader};
  let path=std::env::temp_dir().join(format!("mrc-output-burst-{}.sock",std::process::id()));
  let listener=std::os::unix::net::UnixListener::bind(&path).unwrap();
  let reader=thread::spawn(move||{
   let (stream,_)=listener.accept().unwrap();stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
   BufReader::new(stream).lines().map(|line|serde_json::from_str::<Record>(&line.unwrap()).unwrap().values[""]["sequence"].as_u64().unwrap()).collect::<Vec<_>>()
  });
  let (fixture,_)=selected(json!([""]));let mut target=fixture.destinations[0].target.clone();target.socket_path=path.to_string_lossy().into();
  let publisher=Publisher::new(&[target],fixture.trace,"fixture","live");
  for sequence in 1..=32 {publisher.emit(Kind::Text,&serde_json::json!({"sequence":sequence}));}
  drop(publisher);assert_eq!(reader.join().unwrap(),(1..=32).collect::<Vec<_>>());
  std::fs::remove_file(path).unwrap();
 }
 #[test]
 fn stalled_unix_destination_does_not_make_shutdown_unbounded(){
  let path=std::env::temp_dir().join(format!("mrc-output-stall-{}.sock",std::process::id()));
  let listener=std::os::unix::net::UnixListener::bind(&path).unwrap();
  let (fixture,_)=selected(json!([""]));let mut target=fixture.destinations[0].target.clone();target.socket_path=path.to_string_lossy().into();
  let publisher=Publisher::new(&[target],fixture.trace,"fixture","stalled");
  publisher.emit(Kind::Text,&serde_json::json!({"text":"start"}));
  let (_unread,_)=listener.accept().unwrap();
  for _ in 0..64 {publisher.emit(Kind::Text,&serde_json::json!({"text":"x".repeat(65536)}));}
  let start=Instant::now();drop(publisher);assert!(start.elapsed()<Duration::from_secs(1));
  std::fs::remove_file(path).unwrap();
 }
 #[test]
 fn encoding_bound_counts_json_escaping(){let value=json!({"text":"\n界\"".repeat(30)});let bytes=serde_json::to_vec(&value).unwrap();assert_eq!(encode(&value,bytes.len()).unwrap(),bytes);assert!(encode(&value,bytes.len()-1).is_err());}
 #[test]
 fn uncached_large_state_does_not_hide_a_later_small_value(){
  let (p,q)=selected(json!(["/value"]));
  p.emit_state(Kind::Data,"progress",&json!({"value":1}));
  p.emit_state(Kind::Data,"progress",&json!({"value":"x".repeat(65536)}));
  p.emit_state(Kind::Data,"progress",&json!({"value":1}));
  let records=drain(&q);assert_eq!(records.len(),1);assert_eq!(records[0].values["/value"],1);
 }
}

#[cfg(test)]
mod route_tests {
    use super::*;
    #[test]
    fn emitter_uses_one_prepared_address_and_local_emitters_keep_receiver_address() {
        use std::{io::BufRead,os::unix::net::UnixListener};
        // Private per-test namespaces; no pre-existing path is removed.
        let base=std::env::temp_dir().join(format!("mrc-output-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::DirBuilder::new().mode(0o700).create(&base).unwrap();
        let local_path=base.join("local");let remote_path=base.join("remote");
        let local=UnixListener::bind(&local_path).unwrap();let remote=UnixListener::bind(&remote_path).unwrap();
        let target:Target=serde_json::from_value(serde_json::json!({"id":"shared","socket_path":local_path,"producer_sockets":{"mrc-turn":remote_path},"select":{"kinds":["diagnostic"]}})).unwrap();
        let trace="12345678-1234-4234-8234-123456789abc".parse().unwrap();
        for (component,listener) in [("mrc-turn",&remote),("mrc-run",&local)] {
            let publisher=Publisher::new(std::slice::from_ref(&target),trace,component,"test");
            publisher.emit(Kind::Diagnostic,&serde_json::json!({"fact":true}));drop(publisher);
            listener.set_nonblocking(true).unwrap();let (socket,_)=listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            let mut line=String::new();std::io::BufReader::new(socket).read_line(&mut line).unwrap();
            let record:Record=serde_json::from_str(&line).unwrap();assert_eq!(record.component,component);assert_eq!(record.target_id,"shared");
        }
        assert!(local.accept().is_err());assert!(remote.accept().is_err());
        drop(local);drop(remote);std::fs::remove_file(local_path).unwrap();std::fs::remove_file(remote_path).unwrap();std::fs::remove_dir(base).unwrap();
    }
    use std::os::unix::fs::DirBuilderExt;
}
