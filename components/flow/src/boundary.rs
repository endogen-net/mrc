pub const OPERATIONS: &[&str] = &["validate", "execute"];
// This executable's input, product and record delivery boundary.
use serde_json::{Value, json};
use std::{io::{self, BufRead}, time::{Duration, Instant}};
pub const MAX_PRODUCT_BYTES: usize = 16 * 1024 * 1024;
pub fn read_frame(max: usize) -> io::Result<Result<Vec<u8>, &'static str>> {
    let stdin = io::stdin(); let mut input = stdin.lock(); let mut bytes = Vec::new();
    loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() { return Ok(Err("invalid_request")); }
        let n = buf.iter().position(|b| *b == b'\n').map(|p| p+1).unwrap_or(buf.len());
        if bytes.len()+n > max+1 { return Ok(Err("invalid_request")); }
        let done = buf[n-1] == b'\n'; bytes.extend_from_slice(&buf[..n]); input.consume(n);
        if done { bytes.pop(); return Ok(Ok(bytes)); }
    }
}
pub fn correlation(value: &Value) -> Option<&str> {
    value.get("request_id").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len()<=256)
}
pub fn validate_outer(value: &Value) -> Result<(), &'static str> {
    mrc_discovery_protocol::TraceId::parse(value["trace_id"].as_str().ok_or("invalid_request")?).map_err(|_|"invalid_request")?;
    let map=value.as_object().ok_or("invalid_request")?;
    if map.keys().any(|k| !matches!(k.as_str(),"trace_id"|"protocol"|"version"|"operation"|"input"|"config"|"request_id"|"output_targets"|"result_delivery"))
        || value["protocol"]!="mrc-component" || value["version"].as_u64()!=Some(1)
        || !value["operation"].is_string() || !value["input"].is_object() || !value["config"].is_object() { return Err("invalid_request"); }
    if map.contains_key("request_id") && correlation(value).is_none() { return Err("invalid_request"); }
    if let Some(v)=map.get("output_targets"){if !mrc_discovery_protocol::output::valid_value(v){return Err("invalid_request");}}
    if let Some(v)=map.get("result_delivery"){serde_json::from_value::<mrc_discovery_protocol::output::ResultDelivery>(v.clone()).map_err(|_|"invalid_request")?;}
    Ok(())
}
fn write_fd(fd: i32, bytes: &[u8]) -> io::Result<()> {
    let flags=unsafe { libc::fcntl(fd,libc::F_GETFL) };
    if flags<0 || unsafe { libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK) }<0 { return Err(io::Error::last_os_error()); }
    let result=(|| {
        let deadline=Instant::now()+Duration::from_secs(1); let mut sent=0;
        while sent<bytes.len() {
            let n=unsafe { libc::write(fd,bytes[sent..].as_ptr().cast(),bytes.len()-sent) };
            if n>0 { sent+=n as usize; continue; }
            if n==0 { return Err(io::Error::other("delivery stopped")); }
            let e=io::Error::last_os_error();
            if !matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted) { return Err(e); }
            if Instant::now()>=deadline { return Err(io::Error::new(io::ErrorKind::TimedOut,"delivery deadline")); }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    })();
    if unsafe{libc::fcntl(fd,libc::F_SETFL,flags)}<0{return Err(io::Error::last_os_error());}
    result
}
pub fn output(value: &Value) -> io::Result<()> {
    let mut bytes=serde_json::to_vec(value)?;
    if bytes.len()>MAX_PRODUCT_BYTES { return Err(io::Error::other("product bound")); }
    bytes.push(b'\n'); write_fd(libc::STDOUT_FILENO,&bytes)
}
pub fn product(result: Value, id: Option<&str>,trace:mrc_discovery_protocol::TraceId) -> Value {
    let mut value=json!({"protocol":"mrc-component","version":1,"trace_id":trace,"result":result});
    if let Some(id)=id { value["request_id"]=json!(id); } value
}
pub fn report(code: &str, outcome: &str, id: Option<&str>, operation: Option<&str>, publisher: Option<&crate::publication::Publisher>, uncertain: bool, details: Option<Value>,trace:Option<mrc_discovery_protocol::TraceId>) -> u8 {
    let context=mrc_reporting::Reporter::new("mrc-flow",env!("CARGO_PKG_VERSION")).context(trace,id.map(str::to_owned),operation.map(str::to_owned));
    let result=(||->io::Result<()>{
        let outcome: mrc_discovery_protocol::message::ErrorOutcome=serde_json::from_value(json!(outcome))?;
        let mut facts=details.and_then(|v|v.as_object().cloned()).unwrap_or_default();
        let causes=facts.remove("report_refs").and_then(|v|serde_json::from_value::<Vec<String>>(v).ok()).filter(|v|!v.is_empty());
        let mut header=context.header(mrc_discovery_protocol::report::Level::Error,mrc_discovery_protocol::report::Disposition::Terminal,code,message(code),facts)?;
        header.outcome=Some(outcome);header.settlement=uncertain.then_some(mrc_discovery_protocol::message::Settlement::Uncertain);header.causes=causes;
        let report=context.emit(header)?;
        if let Some(publisher)=publisher{publisher.emit(mrc_discovery_protocol::output::Kind::Error,&mrc_reporting::projection(report.header()));}Ok(())
    })();
    if result.is_err()||mrc_reporting::delivery_failed()||outcome=="delivery_failed"{3}else if outcome=="rejected"{2}else{1}
}
fn message(code: &str) -> &'static str {
    match code {
        "invalid_request"=>"Request or executable arguments are invalid",
        "input_io_failed"=>"Request could not be read",
        "output_delivery_failed"=>"Required output could not be delivered",
        "output_limit"=>"Required product exceeds the declared bound",
        "cancelled"=>"Execution was cancelled and cleanup confirmed",
        "limit"=>"Execution reached a declared limit",
        _=>"Required operation did not complete",
    }
}
pub fn execution() -> mrc_discovery_protocol::execution::ExecutionContract {
    use mrc_discovery_protocol::execution::*;
    ExecutionContract { requests_per_process:1, exits:Exits {success:0,production_failure:1,input_rejection:2,delivery_failure:3},
        messages:mrc_discovery_protocol::execution::ReportStream::new(),
        observations:Some(Records {schema:mrc_discovery_protocol::schemas::component_observations("mrc-flow",json!({"type":"object","properties":{"event":{"enum":["started","completed","failed","result_write_failed"]}},"required":["event"],"additionalProperties":false})),max_record_bytes:2048,max_records:4,max_total_bytes:8196}),
        budgets:Budgets {required_delivery_ms:1000,cleanup_ms:Some(1000),optional_connect_ms:0,optional_write_ms:200,optional_buffer_bytes:35651584+65536,lifecycle:json!({"partial_product":"Explicit incomplete Flow execution only; Queue emits no partial product","cancellation":"Entry requests stopping; uncertain dependency effects never imply rollback"})}}
}
pub fn request_schema(input: Value, config: Value) -> Value {
    let mut schema=json!({"type":"object","properties":{"trace_id":mrc_discovery_protocol::correlation::schema(),"protocol":{"const":"mrc-component"},"version":{"const":1},"operation":{"enum":OPERATIONS},"input":input,"config":config,"request_id":{"type":"string","minLength":1,"maxLength":256}},"required":["trace_id","protocol","version","operation","input","config"],"additionalProperties":false});
    schema["properties"]["output_targets"]=mrc_discovery_protocol::output::targets_schema();schema["properties"]["result_delivery"]=mrc_discovery_protocol::schemas::generated::<mrc_discovery_protocol::output::ResultDelivery>();
    // Generated nested types reference root definitions.
    for key in ["input","config"] {
        if let Some(defs)=schema["properties"][key].as_object_mut().unwrap().remove("$defs") {
            let all=schema.as_object_mut().unwrap().entry("$defs").or_insert(json!({})).as_object_mut().unwrap();
            all.extend(defs.as_object().unwrap().clone());
        }
    }
    schema
}

pub fn text(bytes: &[u8]) -> io::Result<()> { write_fd(libc::STDOUT_FILENO,bytes) }
