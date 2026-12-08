use serde_json::{Value,json};
use std::{collections::BTreeMap,path::{Path,PathBuf},io::{self,Write},os::unix::fs::{DirBuilderExt,OpenOptionsExt}};
use sha2::{Digest,Sha256};
use base64::{Engine,engine::general_purpose::STANDARD};
fn args(values:&[String])->io::Result<BTreeMap<String,String>>{let mut map=BTreeMap::new();if values.len()%2!=0{return Err(io::Error::new(io::ErrorKind::InvalidInput,"expected option/value pairs"));}for pair in values.chunks(2){if !pair[0].starts_with("--")||map.insert(pair[0].clone(),pair[1].clone()).is_some(){return Err(io::Error::new(io::ErrorKind::InvalidInput,"invalid or duplicate option"));}}Ok(map)}
fn take(map:&mut BTreeMap<String,String>,name:&str)->io::Result<String>{map.remove(name).ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,format!("missing {name}")))}
#[derive(Debug)]struct OutputFailure(io::Error);
impl std::fmt::Display for OutputFailure{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{self.0.fmt(f)}}
impl std::error::Error for OutputFailure{fn source(&self)->Option<&(dyn std::error::Error+'static)>{Some(&self.0)}}
fn write_json(value:&Value)->io::Result<()>{mrc_error::query::write_json(value).map_err(|error|io::Error::other(OutputFailure(error)))}
fn client(socket:&Path,op:&str,input:Value)->io::Result<Value>{
 use protocol::validation::Validate;
 let request=protocol::error_store::Request::new(mrc_reporting::fresh_id(),op,input.clone()).map_err(|error|io::Error::new(io::ErrorKind::InvalidInput,error))?;
 request.validate().map_err(|error|io::Error::new(io::ErrorKind::InvalidInput,error))?;
 protocol::interfaces::runtime_gate::socket(socket).map_err(|error|io::Error::new(io::ErrorKind::InvalidInput,error))?;
 let result=mrc_invocation::archive::call(socket,op,input)?;
 protocol::error_store::QueryResult::parse_for(&request.operation,result.clone()).map_err(|error|io::Error::new(io::ErrorKind::InvalidData,error))?;
 Ok(result)
}
struct Export {
 directory:PathBuf,manifest:std::fs::File,unresolved:std::fs::File,
}
impl Export {
 fn create(directory:&Path)->io::Result<Self>{
  std::fs::DirBuilder::new().mode(0o700).create(directory)?;
  let open=|name:&str|std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(directory.join(name));
  Ok(Self{directory:directory.into(),manifest:open("MANIFEST.sha256")?,unresolved:open("unresolved.ndjson")?})
 }
 fn entry(&mut self,name:&str,hash:impl std::fmt::Display)->io::Result<()>{writeln!(self.manifest,"{hash}  {name}")}
 fn json(&mut self,name:&str,value:&Value)->io::Result<()>{
  let bytes=serde_json::to_vec_pretty(value)?;
  let mut file=std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(self.directory.join(name))?;
  file.write_all(&bytes)?;file.sync_all()?;self.entry(name,format!("{:x}",Sha256::digest(bytes)))
 }
 fn unresolved(&mut self,kind:&str,id:&str,error:&io::Error)->io::Result<()>{
  serde_json::to_writer(&mut self.unresolved,&json!({"kind":kind,"id":id,"resolution_error":error.to_string()}))?;self.unresolved.write_all(b"\n")
 }
 fn bytes(&mut self,query:&mut impl FnMut(&str,Value)->io::Result<Value>,name:&str,operation:&str,mut input:Value)->io::Result<()>{
  let mut output=std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(self.directory.join(name))?;
  let mut hash=Sha256::new();let mut offset=0u64;
  loop {
   input["offset"]=json!(offset);input["length"]=json!(protocol::error_store::READ_BYTES);
   let page=query(operation,input.clone())?;let bytes=decode(&page)?;
   let next=offset.checked_add(bytes.len() as u64).ok_or_else(||io::Error::other("range overflow"))?;
   if page["offset"]!=offset||page["next_offset"]!=next{return Err(io::Error::other("invalid range acknowledgement"));}
   if bytes.is_empty(){break;}output.write_all(&bytes)?;hash.update(bytes);offset=next;
  }
  output.sync_all()?;self.entry(name,format!("{:x}",hash.finalize()))
 }
 fn observation(&mut self,query:&mut impl FnMut(&str,Value)->io::Result<Value>,id:&str)->io::Result<()>{
  protocol::report::uuid(id).map_err(io::Error::other)?;
  let first=format!("{id}-observation-0.json");if self.directory.join(&first).try_exists()?{return Ok(());}
  let mut after=0;
  loop {
   let metadata=match query("get_observation",json!({"observation_id":id,"after":after})) {
    Ok(value)=>value,Err(error)=>{self.unresolved("observation",id,&error)?;return Ok(());}
   };
   let defects=metadata["defects"].as_array().ok_or_else(||io::Error::other("invalid observation page"))?;
   let next=metadata["next_after"].as_u64().ok_or_else(||io::Error::other("invalid observation cursor"))?;
   let done=defects.is_empty();self.json(&format!("{id}-observation-{after}.json"),&metadata)?;
   if done{break;}if next<=after{return Err(io::Error::other("nonadvancing observation cursor"));}after=next;
  }
  self.bytes(query,&format!("{id}-stderr.bin"),"read_raw",json!({"observation_id":id}))
 }
 fn finish(mut self)->io::Result<()>{
  self.unresolved.sync_all()?;
  let mut file=std::fs::File::open(self.directory.join("unresolved.ndjson"))?;let mut hash=Sha256::new();let mut block=[0u8;32768];
  loop {let n=std::io::Read::read(&mut file,&mut block)?;if n==0{break;}hash.update(&block[..n]);}
  self.entry("unresolved.ndjson",format!("{:x}",hash.finalize()))?;self.manifest.sync_all()?;
  std::fs::File::open(&self.directory)?.sync_all()
 }
}
fn export_with(trace:&str,directory:&Path,query:&mut impl FnMut(&str,Value)->io::Result<Value>)->io::Result<()>{
 let _:protocol::TraceId=trace.parse().map_err(io::Error::other)?;
 let mut export=Export::create(directory)?;let mut cursor=0;
 let mut pending=std::collections::VecDeque::new();
 let mut visited=std::collections::HashSet::new();
 loop {
  let page=query("list",json!({"trace_id":trace,"after":cursor,"limit":100}))?;
  let records=page["reports"].as_array().ok_or_else(||io::Error::other("invalid list reply"))?;
  if records.is_empty(){break;}
  for record in records {
   let id=record["report_id"].as_str().ok_or_else(||io::Error::other("invalid report id"))?;protocol::report::uuid(id).map_err(io::Error::other)?;
   let observation=record["observation_id"].as_str().ok_or_else(||io::Error::other("invalid observation id"))?;
   export.observation(query,observation)?;
   pending.push_back(id.to_owned());
  }
 // Follow explicit owner relationships across traces. A successful lookup is
 // not evidence inclusion: export the report, its observation and attachments.
 // Drain each selected page before asking for the next page of root reports.
 while let Some(id)=pending.pop_front(){
  if !visited.insert(id.clone()){continue;}
  protocol::report::uuid(&id).map_err(io::Error::other)?;
  let metadata=match query("get",json!({"report_id":id})){Ok(value)=>value,Err(error)=>{export.unresolved("report",&id,&error)?;continue;}};
  export.json(&format!("{id}.json"),&metadata)?;
  let observation=metadata["observation_id"].as_str().ok_or_else(||io::Error::other("invalid report observation"))?;
  export.observation(query,observation)?;
  if let Some(dependencies)=metadata["header"]["dependencies"].as_array(){for reference in dependencies {
   let id=reference["observation_id"].as_str().ok_or_else(||io::Error::other("invalid dependency reference"))?;export.observation(query,id)?;
  }}
  for field in ["causes","related"] {if let Some(links)=metadata["header"][field].as_array(){for link in links {
   let id=link.as_str().ok_or_else(||io::Error::other("invalid report reference"))?;
   protocol::report::uuid(id).map_err(io::Error::other)?;pending.push_back(id.to_owned());
  }}}
  if let Some(attachments)=metadata["attachments"].as_array(){for(index,attachment)in attachments.iter().enumerate(){
   let name=attachment["name"].as_str().ok_or_else(||io::Error::other("invalid attachment name"))?;
   export.bytes(query,&format!("{id}-attachment-{index}.bin"),"read_evidence",json!({"report_id":id,"attachment":name}))?;
  }}
 }
  let next=page["next_after"].as_u64().ok_or_else(||io::Error::other("invalid cursor"))?;
  if next<=cursor{return Err(io::Error::other("nonadvancing cursor"));}cursor=next;
 }
 export.finish()
}
fn decode(v:&Value)->io::Result<Vec<u8>>{
 let data=STANDARD.decode(v["data_base64"].as_str().ok_or_else(||io::Error::other("missing byte data"))?).map_err(io::Error::other)?;
 if data.len()>protocol::error_store::READ_BYTES{return Err(io::Error::other("oversized byte range"));}Ok(data)
}
fn run(context:&mut mrc_reporting::Context,publisher:&mut Option<mrc_output::Publisher>,emergency:&mut mrc_emergency::Boundary)->Result<(),Box<dyn std::error::Error+Send+Sync>>{
 let values:Vec<String>=std::env::args().skip(1).collect();
 // Query/invoke failures use ordinary reporting, never the service startup journal.
 if values.first().is_some_and(|op|op!="serve"){emergency.finish();}
 if values==["describe","--json"]{write_json(&serde_json::to_value(mrc_error::query::discovery())?)?;return Ok(());}
 if values==["invoke"]{
  let bytes=mrc_invocation::archive::read_frame(&mut io::stdin().lock(),protocol::error_store::REQUEST_BYTES)?;
  let request:protocol::component::Request<Value,protocol::error_store::QueryConfig>=protocol::codec::decode(&bytes,protocol::error_store::REQUEST_BYTES)?;
  mrc_error::query::validate(&request)?;
  // Correlation and optional publications begin only after complete admission.
  *context=mrc_reporting::Reporter::new("mrc-error",env!("CARGO_PKG_VERSION")).context(Some(request.trace_id),request.request_id.clone(),Some(request.operation.clone()));
  *publisher=Some(mrc_output::Publisher::new(&request.output_targets,request.trace_id,"mrc-error",mrc_reporting::instance_id()));
  let result=client(&request.config.socket_path,&request.operation,request.input)?;
  let product=serde_json::to_value(protocol::component::Product{protocol:protocol::component::ComponentProtocol::Component,version:1,trace_id:request.trace_id,request_id:request.request_id,result})?;
  publisher.as_ref().unwrap().emit(protocol::output::Kind::Result,&product);
  if request.result_delivery==protocol::output::ResultDelivery::Stdout{write_json(&product)?;}return Ok(());
 }
 let Some(op)=values.first()else{return Err(io::Error::new(io::ErrorKind::InvalidInput,"expected serve, list, get, read, export, invoke, or describe --json").into());};
 let mut options=args(&values[1..])?;let socket=PathBuf::from(take(&mut options,"--socket")?);
 let result=match op.as_str(){
  "serve"=>{let directory=PathBuf::from(take(&mut options,"--directory")?);let capacity=options.remove("--capacity-bytes").map(|s|s.parse::<u64>()).transpose()?;if !options.is_empty(){return Err(io::Error::new(io::ErrorKind::InvalidInput,"unknown option").into());}let prepared=mrc_error::transport::prepare(&socket,&directory,capacity)?;emergency.finish();mrc_error::transport::serve_prepared(prepared)?;return Ok(());},
  "list"=>{let mut input=json!({"after":options.remove("--after").map(|s|s.parse::<u64>()).transpose()?.unwrap_or(0),"limit":options.remove("--limit").map(|s|s.parse::<usize>()).transpose()?.unwrap_or(100)});for (option,field) in [("--trace","trace_id"),("--report","report_id"),("--observation","observation_id"),("--instance","instance_id"),("--request","request_id"),("--level","level"),("--code","code")]{if let Some(value)=options.remove(option){input[field]=json!(value);}}if let Some(value)=options.remove("--since-ms"){input["since_ms"]=json!(value.parse::<i64>()?);}input},
  "get_observation"=>json!({"observation_id":take(&mut options,"--observation")?,"after":options.remove("--after").map(|s|s.parse::<u64>()).transpose()?.unwrap_or(0)}),
  "read_raw"=>json!({"observation_id":take(&mut options,"--observation")?,"offset":take(&mut options,"--offset")?.parse::<u64>()?,"length":take(&mut options,"--length")?.parse::<usize>()?}),
  "get"=>json!({"report_id":take(&mut options,"--report")?}),
  "read"=>json!({"report_id":take(&mut options,"--report")?,"attachment":take(&mut options,"--attachment")?,"offset":take(&mut options,"--offset")?.parse::<u64>()?,"length":take(&mut options,"--length")?.parse::<usize>()?}),
  "export"=>{let trace=take(&mut options,"--trace")?;let directory=PathBuf::from(take(&mut options,"--directory")?);if !options.is_empty(){return Err(io::Error::new(io::ErrorKind::InvalidInput,"unknown option").into());}export_with(&trace,&directory,&mut |operation,input|client(&socket,operation,input))?;return Ok(());},
  _=>return Err(io::Error::new(io::ErrorKind::InvalidInput,"unknown operation").into()),
 };
 if !options.is_empty(){return Err(io::Error::new(io::ErrorKind::InvalidInput,"unknown option").into());}write_json(&client(&socket,if op=="read"{"read_evidence"}else{op},result)?)?;Ok(())
}
fn main()->std::process::ExitCode{
 // This service never selects its own store as a retention destination.
 let mut emergency=mrc_emergency::Boundary::from_environment(mrc_emergency::Entry::MrcError,env!("CARGO_PKG_VERSION"));
 let mut context=mrc_reporting::Reporter::new("mrc-error",env!("CARGO_PKG_VERSION")).context(None,None,None);let mut publisher=None;
 let code=match run(&mut context,&mut publisher,&mut emergency){Ok(())=>0,Err(error)=>{
  emergency.failure("startup_failed",mrc_error::transport::native_facts(error.as_ref()));
  let delivery=error.downcast_ref::<io::Error>().and_then(|e|e.get_ref()).is_some_and(|e|e.is::<OutputFailure>());
  let rejected=error.downcast_ref::<io::Error>().is_some_and(|e|e.kind()==io::ErrorKind::InvalidInput)||error.is::<protocol::validation::Invalid>()||error.is::<std::num::ParseIntError>();
  let (code,outcome)=if delivery{(3,protocol::message::ErrorOutcome::DeliveryFailed)}else if rejected{(2,protocol::message::ErrorOutcome::Rejected)}else{(1,protocol::message::ErrorOutcome::Failed)};
  let report=(||->io::Result<()>{let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,"error_operation_failed","Error operation could not complete",mrc_error::transport::native_facts(error.as_ref()))?;header.outcome=Some(outcome);
   if let Some(refusal)=error.downcast_ref::<io::Error>().and_then(|e|e.get_ref()).and_then(|e|e.downcast_ref::<mrc_invocation::archive::Refusal>()){header.causes=refusal.report_id.clone().map(|id|vec![id]);}
   let report=context.emit(header)?;if let Some(publisher)=&publisher{publisher.emit(protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}Ok(())})();if report.is_err(){3}else{code}
 }};std::process::ExitCode::from(if mrc_reporting::delivery_failed(){3}else{code})
}

#[cfg(test)]
mod export_tests {
 use super::*;
 use mrc_error::store::Store;
 use protocol::{error_store::*,report::*};
 fn query(store:&mut Store,op:&str,input:Value)->io::Result<Value>{store.execute(&Request::new(mrc_reporting::fresh_id(),op,input)?).map_err(io::Error::other)}
 #[test]
 fn query_client_rejects_malformed_archive_products_without_retry(){
  use std::os::unix::net::UnixListener;
  let directory=std::env::temp_dir().join(format!("mrc-error-query-{}",mrc_reporting::fresh_id()));
  std::fs::DirBuilder::new().mode(0o700).create(&directory).unwrap();
  let socket=directory.join("archive.sock");
  let products=[json!({"reports":[],"next_after":0}),json!({"reports":[],"next_after":1}),json!({"reports":[]})];
  let mut outcomes=Vec::new();
  for product in products {
   let listener=UnixListener::bind(&socket).unwrap();
   let peer=std::thread::spawn(move||{
    let(mut stream,_)=listener.accept().unwrap();
    let bytes=mrc_invocation::archive::read_frame(&mut stream,REQUEST_BYTES).unwrap();
    let request:Request=protocol::codec::decode(&bytes,REQUEST_BYTES).unwrap();
    let reply=Reply::Ok{protocol:Protocol::Store,version:1,request_id:request.request_id,result:product};
    let mut bytes=protocol::codec::encode(&reply,REPLY_BYTES).unwrap();bytes.push(b'\n');stream.write_all(&bytes).unwrap();
   });
   let outcome=client(&socket,"list",json!({}));peer.join().unwrap();outcomes.push(outcome);
   std::fs::remove_file(&socket).unwrap();
  }
  std::fs::remove_dir(&directory).unwrap();
  assert!(outcomes[0].is_ok());
  for outcome in &outcomes[1..]{assert_eq!(outcome.as_ref().unwrap_err().kind(),io::ErrorKind::InvalidData);}
 }
 #[test]
 fn export_follows_cross_trace_cycles_and_owner_facts(){
  let mut store=Store::memory().unwrap();let trace=mrc_reporting::fresh_id();let other=mrc_reporting::fresh_id();
  #[derive(Clone,Default)]struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
  impl std::io::Write for Capture{fn write(&mut self,bytes:&[u8])->std::io::Result<usize>{self.0.lock().unwrap().extend_from_slice(bytes);Ok(bytes.len())}fn flush(&mut self)->std::io::Result<()>{Ok(())}}
  let first_bytes=Capture::default();let second_bytes=Capture::default();
  let a=mrc_reporting::Reporter::with_writer("fixture","1",first_bytes.clone()).context(Some(trace.parse().unwrap()),None,None);
  let b=mrc_reporting::Reporter::with_writer("fixture","1",second_bytes.clone()).context(Some(other.parse().unwrap()),None,None);
  let mut first=a.header(Level::Warning,Disposition::Observation,"root","Root",Default::default()).unwrap();
  let mut second=b.header(Level::Error,Disposition::Observation,"cause","Cause",Default::default()).unwrap();
  second.facts.insert("large_causal_evidence".into(),json!("x".repeat(100_000)));
  first.causes=Some(vec![second.report_id.clone()]);second.related=Some(vec![first.report_id.clone()]);
  let missing=mrc_reporting::fresh_id();second.dependencies=Some(vec![ObservationRef{observation_id:missing.clone(),component:None,request_id:None}]);
  let first_id=first.report_id.clone();let second_id=second.report_id.clone();
  let first_observation=mrc_reporting::fresh_id();let second_observation=mrc_reporting::fresh_id();
  drop(a.emit(first).unwrap());drop(b.emit(second).unwrap());
  for(capture,observation,source_trace)in [(first_bytes,&first_observation,&trace),(second_bytes,&second_observation,&other)] {
   let bytes=capture.0.lock().unwrap();
   for (index,chunk) in bytes.chunks(APPEND_BYTES).enumerate(){
    let offset=index*APPEND_BYTES;let mut input=json!({"observation_id":observation,"offset":offset,"data_base64":STANDARD.encode(chunk)});
    if offset==0{input["descriptor"]=json!({"observer":{"component":"fixture","instance_id":mrc_reporting::fresh_id()},"boundary_kind":"mrc_process","expected":{"trace_id":source_trace}});}
    query(&mut store,"append",input).unwrap();
   }
  }
  let directory=std::env::temp_dir().join(format!("mrc-export-{}",mrc_reporting::fresh_id()));
  export_with(&trace,&directory,&mut |op,input|query(&mut store,op,input)).unwrap();
  for id in [&first_id,&second_id]{assert!(directory.join(format!("{id}.json")).is_file());}
  for id in [&first_observation,&second_observation]{assert!(directory.join(format!("{id}-stderr.bin")).is_file());}
  let facts:Value=serde_json::from_slice(&std::fs::read(directory.join(format!("{second_id}-attachment-0.bin"))).unwrap()).unwrap();assert_eq!(facts["large_causal_evidence"].as_str().unwrap().len(),100_000);
  assert!(std::fs::read_to_string(directory.join("unresolved.ndjson")).unwrap().contains(&missing));
  for line in std::fs::read_to_string(directory.join("MANIFEST.sha256")).unwrap().lines(){let(hash,name)=line.split_once("  ").unwrap();assert_eq!(hash,format!("{:x}",Sha256::digest(std::fs::read(directory.join(name)).unwrap())));}
  std::fs::remove_dir_all(directory).unwrap();
 }
 #[test]
 fn export_pages_raw_defects_and_unresolved_links_and_checksums(){
  let mut store=Store::memory().unwrap();let observation=mrc_reporting::fresh_id();let missing=mrc_reporting::fresh_id();
  let trace="12345678-1234-4234-8234-123456789abc";
  let context=mrc_reporting::Reporter::new("fixture","1").context(Some(trace.parse().unwrap()),None,None);
  let mut header=context.header(Level::Warning,Disposition::Observation,"fixture_warning","Export fixture",Default::default()).unwrap();
  header.related=Some(vec![missing.clone()]);
  let mut raw=serde_json::to_vec(&header).unwrap();raw.push(b'\n');for _ in 0..230{raw.extend_from_slice(b"invalid frame\n");}
  let descriptor=json!({"observer":{"component":"fixture","instance_id":mrc_reporting::fresh_id()},"boundary_kind":"mrc_process","expected":{"trace_id":trace}});
  for (i,chunk) in raw.chunks(APPEND_BYTES).enumerate(){let mut input=json!({"observation_id":observation,"offset":i*APPEND_BYTES,"data_base64":STANDARD.encode(chunk)});if i==0{input["descriptor"]=descriptor.clone();}query(&mut store,"append",input).unwrap();}
  let directory=std::env::temp_dir().join(format!("mrc-export-{}",mrc_reporting::fresh_id()));
  export_with(trace,&directory,&mut |op,input|query(&mut store,op,input)).unwrap();
  assert_eq!(std::fs::read(directory.join(format!("{observation}-stderr.bin"))).unwrap(),raw);
  let mut defect_count=0;
  for entry in std::fs::read_dir(&directory).unwrap(){let entry=entry.unwrap();if entry.file_name().to_string_lossy().contains("-observation-"){let v:Value=serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();defect_count+=v["defects"].as_array().unwrap().len();}}
  assert_eq!(defect_count,230);
  let unresolved=std::fs::read_to_string(directory.join("unresolved.ndjson")).unwrap();assert!(unresolved.contains(&missing));assert!(unresolved.contains("not_retained"));
  for line in std::fs::read_to_string(directory.join("MANIFEST.sha256")).unwrap().lines(){let(hash,name)=line.split_once("  ").unwrap();assert_eq!(hash,format!("{:x}",Sha256::digest(std::fs::read(directory.join(name)).unwrap())));}
  std::fs::remove_dir_all(directory).unwrap();
 }
}
