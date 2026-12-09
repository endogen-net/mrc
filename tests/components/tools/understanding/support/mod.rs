//! Test-owned real Gate process. Explicit executable selection, no sibling imports.
use serde_json::{Value,json};
use std::{process::{Child,Command,Stdio},io::{Write,BufRead,BufReader},time::{Duration,Instant},os::unix::net::UnixStream};
pub struct Gate {child:Child,_dir:tempfile::TempDir,pub socket:std::path::PathBuf,pub adapter:String}
impl Gate {
 pub fn new(binary:&str)->Self{
  let gate=std::env::var("MRC_RUNTIME_GATE_BINARY").expect("select freshly built MRC_RUNTIME_GATE_BINARY");
  let adapter=std::env::var("MRC_RUNTIME_INVOKE_BINARY").expect("select freshly built MRC_RUNTIME_INVOKE_BINARY");
  let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("gate.sock");let config=dir.path().join("config.json");
  std::fs::write(&config,json!({"socket_path":socket,"targets":{"understanding":{"command":binary,"args":["invoke"],"cwd":null}},"max_connections":8,"max_timeout_seconds":10}).to_string()).unwrap();
  let child=Command::new(gate).args(["serve","--config"]).arg(config).stdout(Stdio::null()).stderr(Stdio::inherit()).spawn().unwrap();
  let mut result=Self{child,_dir:dir,socket,adapter};
  let until=Instant::now()+Duration::from_secs(5);
  loop{if let Ok(mut s)=UnixStream::connect(&result.socket){
    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    writeln!(s,"{}",json!({"protocol":"mrc-runtime-gate","version":3,"id":"ready","target":"absent","timeout_seconds":1,"request":{"protocol":"mrc-component","version":1,"trace_id":"00000000-0000-0000-0000-000000000001","operation":"unused","input":{},"config":{}}})).unwrap();
    let mut line=String::new();BufReader::new(s).read_line(&mut line).unwrap();assert!(line.contains("unknown_target"));break;
  }assert!(result.child.try_wait().unwrap().is_none());assert!(Instant::now()<until);std::thread::sleep(Duration::from_millis(5));}result
 }
 pub fn binding(&self)->Value{json!({"socket_path":self.socket,"adapter_binary":self.adapter})}
}
impl Drop for Gate{fn drop(&mut self){unsafe{libc::kill(self.child.id() as i32,libc::SIGTERM);};assert!(self.child.wait().unwrap().success());}}
pub fn bind(raw:&[u8])->(Vec<u8>,Option<Gate>){
 let value:Value=match serde_json::from_slice(raw){Ok(v)=>v,Err(_)=>return(raw.to_vec(),None)};
 let Some(binary)=value["config"]["test_target_binary"].as_str()else{return(raw.to_vec(),None)};
 let gate=Gate::new(binary);
 // Replace only the test-owned configuration token. Keep duplicate input keys/framing intact.
 let token=format!("\"test_target_binary\":{}",json!(binary));
 let bound=String::from_utf8(raw.to_vec()).unwrap().replace(&token,&format!("\"runtime_gate\":{}",gate.binding())).into_bytes();
 (bound,Some(gate))
}
pub fn bound(v:&Value)->(Value,Option<Gate>){let (bytes,g)=bind(v.to_string().as_bytes());(serde_json::from_slice(&bytes).unwrap(),g)}
