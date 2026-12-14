mod schema;
mod store;
mod compare;
mod route;
use protocol::{tools::Request,message::ErrorOutcome};
use serde_json::{json,Value};
use std::io;
use std::path::Path;
const LIMIT:usize=1_048_576;
const VERSION:&str=env!("CARGO_PKG_VERSION");
type Result<T>=std::result::Result<T,Fault>;

struct Fault {code:&'static str, message:String, facts:serde_json::Map<String,Value>, recoverable:bool, terminal:Option<Terminal>}
struct Terminal {code:String, outcome:ErrorOutcome, uncertain:bool, causes:Vec<String>, dependencies:Vec<protocol::report::ObservationRef>}
impl Fault{
    fn input(msg:&str)->Self{Self{code:"input_invalid",message:msg.into(),facts:Default::default(),recoverable:true,terminal:None}}
    fn binding()->Self{Self{code:"input_invalid",message:"Missing or invalid trusted Scratch binding".into(),facts:Default::default(),recoverable:false,terminal:None}}
    fn dependency(reply:Value)->Self{
        Self{code:"dependency_error",message:"Scratch dependency did not complete".into(),facts:Default::default(),recoverable:false,
            terminal:Some(Terminal{code:reply["error"]["code"].as_str().unwrap_or("dependency_error").into(),
                outcome:match reply["status"].as_str(){Some("cancelled")=>ErrorOutcome::Cancelled,Some("limit")=>ErrorOutcome::Limit,_=>ErrorOutcome::Failed},
                uncertain:reply["settlement"]=="uncertain",
                causes:serde_json::from_value(reply.get("causes").cloned().unwrap_or(json!([]))).unwrap_or_default(),
                dependencies:serde_json::from_value(reply.get("dependencies").cloned().unwrap_or(json!([]))).unwrap_or_default()})}
    }
    fn io(e:io::Error,path:&Path)->Self {
        let mut facts=mrc_reporting::io_facts(&e);
        facts.insert("database_path".into(),json!(path));
        Self{code:"database_error",message:"Could not open Scratch database".into(),facts,recoverable:false,terminal:None}
    }
}
impl From<mrc_reporting::sqlite::Failure> for Fault {
    fn from(e:mrc_reporting::sqlite::Failure)->Self{Self{code:"database_error",message:format!("Scratch database operation failed: {e}"),facts:e.facts,recoverable:false,terminal:None}}
}
fn bound_store(req:&Request,pad:&str,write:bool,ctx:&mrc_reporting::Context)->Result<store::Store>{
    let cfg=&req.config["scratch"];
    let key=if pad=="goal" {"goal_id"} else {"run_id"};
    let id=cfg[key].as_str().filter(|s|!s.is_empty()).ok_or_else(Fault::binding)?;
    let scope=format!("{pad}:{id}");
    let path=Path::new(cfg[format!("{pad}_database")].as_str().ok_or_else(Fault::binding)?);
    if write{store::Store::for_write(path,&scope,pad=="goal",ctx)}else{store::Store::open(path,&scope,pad=="goal",ctx)}
}
fn dispatch(component:&str,req:&Request,reporter:&mrc_reporting::Context)->Result<Value>{
    // Transport-only operation. Gate binds the store; the adapter supplies
    // trusted scope/provenance separately from model arguments.
    if component=="mrc-goal-scratch" && req.operation=="goal_scratch_invoke" {
        if req.config["scratch"]["owner"]!=true{return Err(Fault::binding());}
        let binding=req.input["binding"].as_object().ok_or_else(Fault::binding)?;
        if binding.keys().any(|key|!matches!(key.as_str(),"goal_id"|"run_id"|"turn"|"call_id"|"index")){return Err(Fault::binding());}
        let mut inner:Request=serde_json::from_value(serde_json::to_value(req).map_err(|_|Fault::binding())?).map_err(|_|Fault::binding())?;
        inner.operation=req.input["operation"].as_str().filter(|s|s.starts_with("goal_scratch_")&&*s!="goal_scratch_invoke").ok_or_else(Fault::binding)?.into();
        inner.input=req.input["input"].clone();
        let config=inner.config["scratch"].as_object_mut().ok_or_else(Fault::binding)?;
        for (key,value) in binding{config.insert(key.clone(),value.clone());}
        return dispatch(component,&inner,reporter);
    }
    let defs=schema::definitions(component);
    if req.operation=="describe_tools" && req.input==json!({}) {return Ok(json!({"tools":defs}));}
    let def=defs.iter().find(|d|d["name"]==req.operation).ok_or_else(||Fault::input("Unknown operation."))?;
    let fields=req.input.as_object().ok_or_else(||Fault::input("Expected an object."))?;
    let parameters=&def["parameters"];
    let bad_field = || Fault::input(&protocol::tools::argument_hint(&req.input, parameters)
        .unwrap_or_else(|| "Invalid Scratch argument type or field.".into()));
    for (name, value) in fields {
        if parameters["properties"].get(name.as_str()).is_none() { return Err(bad_field()); }
        if value.is_null() { return Err(Fault::input(&format!("{name} cannot be null."))); }
    }
    if parameters["required"].as_array().unwrap().iter().any(|k| !fields.contains_key(k.as_str().unwrap())) {
        return Err(bad_field());
    }
    if component=="mrc-tool-compare"{return compare::compare(req,reporter,parameters);}
    let goal=component=="mrc-goal-scratch";
    let pad=if goal {"goal"} else {"run"};
    let (_,op)=req.operation.rsplit_once('_').ok_or_else(Fault::binding)?;
    let a:store::Args=serde_json::from_value(req.input.clone()).map_err(|_|bad_field())?;
    if [a.id,a.revision,a.expected_revision,a.turn,a.pad_revision,a.before,a.before_revision].iter().flatten().any(|v|*v<=0){
        return Err(bad_field());
    }
    if op=="search" && a.query.as_deref().unwrap_or("").trim().is_empty(){return Err(Fault::input("Enter search terms."));}
    let write=matches!(op,"write"|"revise"|"retire"|"update");
    if goal && req.config["scratch"]["owner"]!=true {return route::goal(req,reporter);}
    let mut s=bound_store(req,pad,write,reporter)?;
    match op {
        "read"=>s.read(&a),"history"=>s.history(&a),"list"|"search"=>s.list(&a,req.config["scratch"]["index"]==true),
        "write"|"revise"|"retire"|"update"=>{
            let cfg=&req.config["scratch"];
            s.change(op,&a,cfg["run_id"].as_str().ok_or_else(Fault::binding)?,
                cfg["turn"].as_i64().filter(|n|*n>0).ok_or_else(Fault::binding)?,
                cfg["call_id"].as_str().filter(|s|!s.is_empty()).ok_or_else(Fault::binding)?)
        }
        _=>Err(Fault::input("Unknown operation.")),
    }
}
fn discover(component:&str)->Value{
    let mut requests=vec![];
    let config=json!({"type":"object"});
    let defs=schema::definitions(component);
    for (name,args) in std::iter::once(("describe_tools",json!({"type":"object","additionalProperties":false})))
        .chain(defs.iter().map(|d|(d["name"].as_str().unwrap(),d["parameters"].clone()))) {
        let mut schema=protocol::schemas::request();
        schema["properties"]["operation"]=json!({"const":name});
        schema["properties"]["input"]=args;schema["properties"]["config"]=config.clone();requests.push(schema);
    }
    json!({"discovery_version":2,"component":{"role":"tool","id":component,"executable":component,"version":VERSION,
        "description":"Scoped working notes and evidence comparison."},
        "contracts":[{"id":component,"owner":component,"version":1,"invocation":["invoke"],"transport":"json-lines",
        "max_input_bytes":LIMIT,"max_output_bytes":LIMIT,"configuration_location":"config","configuration":config,
        "request":{"oneOf":requests},"response":protocol::schemas::product(),
        "execution":{"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
        "messages":protocol::execution::ReportStream::new(),"budgets":{"required_delivery_ms":5000,
        "optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584,
        "lifecycle":{"delivery":"Bounded component reply; optional publication follows selected output targets."}}}}]})
}
fn mutates_scratch(operation:&str)->bool {
    operation=="run_progress_update" || ["_write","_revise","_retire"].iter().any(|suffix|operation.ends_with(*suffix))
}
fn run(component:&'static str)->i32{
    let args:Vec<_>=std::env::args().skip(1).collect();
    let reporter=mrc_reporting::Reporter::new(component,VERSION);
    let mut ctx=reporter.context(None,None,None);
    let mut committed=false;
    let mut code=0;
    let mut bytes=if args==["--help"]{format!("{component} describe --json | invoke").into_bytes()}
        else if args==["--version"]{format!("{component} {VERSION}").into_bytes()}
        else if args==["describe","--json"]{serde_json::to_vec(&discover(component)).unwrap()}
        else if args==["invoke"]{
            let Ok(req)=mrc_invocation::archive::read_frame(&mut io::stdin().lock(),LIMIT+1)
                .and_then(|b|protocol::codec::decode::<Request>(&b[..b.len()-1],LIMIT).map_err(io::Error::other)) else{
                let _=ctx.error("invalid_request","Expected one bounded component request",Default::default(),Some(ErrorOutcome::Rejected),false);
                return 2;
            };
            ctx=reporter.context(Some(req.trace_id),req.request_id.clone(),Some(req.operation.clone()));
            let result=match dispatch(component,&req,&ctx){
                Ok(result)=>{committed=mutates_scratch(&req.operation);result},
                Err(e) if e.recoverable=>json!({"is_error":true,"error":{"code":e.code,"message":e.message},"facts":e.facts}),
                Err(e)=>{
                    let uncertain=e.facts.get("statement").and_then(Value::as_str)==Some("COMMIT") && mutates_scratch(&req.operation);
                    let mut failure=json!({"result_complete":false,"status":"failed","error":{"code":e.code,"message":e.message}});
                    if let Some(terminal)=&e.terminal {
                        failure["error"]["code"]=json!(terminal.code);
                        failure["status"]=json!(terminal.outcome);
                        if terminal.uncertain{failure["settlement"]=json!("uncertain");}
                        if !terminal.causes.is_empty(){failure["causes"]=json!(terminal.causes);}
                        if !terminal.dependencies.is_empty(){failure["dependencies"]=json!(terminal.dependencies);}
                    }
                    if let Some(terminal)=e.terminal {
                        use protocol::component::{EXIT_PRODUCTION_FAILURE,EXIT_INPUT_REJECTION,EXIT_DELIVERY_FAILURE};
                        code=match terminal.outcome {
                            ErrorOutcome::Failed|ErrorOutcome::Cancelled|ErrorOutcome::Limit=>EXIT_PRODUCTION_FAILURE,
                            ErrorOutcome::Rejected=>EXIT_INPUT_REJECTION,
                            ErrorOutcome::DeliveryFailed=>EXIT_DELIVERY_FAILURE,
                        };
                        if let Ok(mut header)=ctx.header(protocol::report::Level::Error,protocol::report::Disposition::Terminal,
                            &terminal.code,&e.message,e.facts){
                            header.outcome=Some(terminal.outcome);
                            if terminal.uncertain{header.settlement=Some(protocol::message::Settlement::Uncertain);}
                            if !terminal.causes.is_empty(){header.causes=Some(terminal.causes);}
                            if !terminal.dependencies.is_empty(){header.dependencies=Some(terminal.dependencies);}
                            let _=ctx.emit(header);
                        }
                    }else{let _=ctx.error(e.code,&e.message,e.facts,Some(ErrorOutcome::Failed),uncertain);code=protocol::component::EXIT_PRODUCTION_FAILURE;}
                    failure
                }
            };
            let mut product=json!({"protocol":"mrc-component","version":1,"trace_id":req.trace_id,"result":result});
            if let Some(id)=&req.request_id{product["request_id"]=json!(id);}
            let publisher=mrc_output::Publisher::new(&req.output_targets,req.trace_id,component,mrc_reporting::instance_id());
            publisher.emit(protocol::output::Kind::Result,&product);
            if !req.result_delivery.is_stdout(){return code;}
            serde_json::to_vec(&product).unwrap()
        }else{
            let _=ctx.error("invalid_cli","Expected describe --json or invoke",Default::default(),Some(ErrorOutcome::Rejected),false);
            return 2;
        };
    bytes.push(b'\n');
    if write_fd(1,&bytes).is_err(){
        let _=ctx.error("output_delivery_failed","Could not deliver Scratch reply",Default::default(),Some(ErrorOutcome::DeliveryFailed),committed);
        return 3;
    }
    code
}
pub fn main_for(component:&'static str){
    if let Err(code)=mrc_invocation::observation::initialize(component,VERSION){std::process::exit(code);}
    if let Err(failure)=compare::select_cancellation(){
        let context=mrc_reporting::Reporter::new(component,VERSION).context(None,None,None);
        let _=context.error(failure.code,&failure.message,failure.facts,Some(ErrorOutcome::Failed),false);
        std::process::exit(1);
    }
    let code=run(component);
    std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});
}
fn write_fd(fd: i32, bytes: &[u8]) -> io::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 { return Err(io::Error::last_os_error()); }
    let result = (|| {
        let mut offset = 0;
        while offset < bytes.len() {
            if std::time::Instant::now() >= deadline { return Err(io::Error::other("delivery timeout")); }
            let n = unsafe { libc::write(fd, bytes[offset..].as_ptr().cast(), bytes.len()-offset) };
            if n > 0 { offset += n as usize; continue; }
            if n == 0 { return Err(io::Error::other("zero write")); }
            let error = io::Error::last_os_error();
            if !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) { return Err(error); }
            let mut poll = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
            unsafe { libc::poll(&mut poll, 1, 50); }
        }
        Ok(())
    })();
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags) } < 0 { return Err(io::Error::last_os_error()); }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejected_arguments_identify_the_field_before_opening_a_store() {
        for (component, op, args, field) in [
            ("mrc-run-scratch", "run_scratch_write", json!({"title":"private"}), "body"),
            ("mrc-run-scratch", "run_progress_update", json!({"prospect":42}), "prospect"),
            ("mrc-goal-scratch", "goal_scratch_read", json!({"id":0}), "id"),
            ("mrc-tool-compare", "compare", json!({"left":{"text":"private"},
                "right":{"scratch":{"pad":"run"}}}), "right operand: Missing required field scratch.id"),
        ] {
            let req: Request = serde_json::from_value(json!({
                "protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
                "operation":op,"input":args,"config":{}
            })).unwrap();
            let ctx = mrc_reporting::Reporter::new(component, VERSION).context(None, None, None);
            let e = dispatch(component, &req, &ctx).err().unwrap();
            assert!(e.recoverable && e.message.contains(field), "{}", e.message);
            assert!(!e.message.contains("private"));
        }
    }

    #[test]
    fn public_discovery_and_tool_catalogs_validate() {
        for component in ["mrc-run-scratch","mrc-goal-scratch","mrc-tool-compare"] {
            let bytes=serde_json::to_vec(&discover(component)).unwrap();
            protocol::codec::decode::<protocol::Discovery>(&bytes,LIMIT).unwrap();
            for description in schema::definitions(component) {
                let bytes=serde_json::to_vec(&description).unwrap();
                protocol::codec::decode::<protocol::tools::Description>(&bytes,LIMIT).unwrap();
            }
        }
    }
}
