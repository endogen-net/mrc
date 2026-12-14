//! One synchronous tool invocation. The operator owns the terminal and its I/O.
use mrc_wire_session::cli::{TerminalCommand, TerminalEndpoint, TerminalResult};
use protocol::{tools::Request, validation::Validate};
use serde::Deserialize;
use serde_json::{json,Value};
use std::{env,fs,io::{self,Read,Write},time::Duration};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const NAME:&str="mrc-tool-terminal";
const OP:&str="user_terminal_interaction";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments { cwd:String, argv:Vec<String> }

#[derive(Default,Deserialize)]
#[serde(default,deny_unknown_fields)]
struct Config {
    operator_terminal:bool,
    terminal_endpoint:Option<TerminalEndpoint>,
    terminal_default_target:Option<String>,
    terminal_target:Option<String>,
    terminal_route_unavailable:bool,
}

fn tools()->Vec<Value>{
    vec![json!({"version":1,"name":OP,
        "description":"Offer one command on the operator terminal for this submission. Provide the absolute working directory and exact argv on the configured host. The operator may decline. Returns exit status only. For an unknown outcome inspect effects before retrying. Never ask for passwords in chat.",
        "parameters":{"type":"object","additionalProperties":false,"properties":{"cwd":{"type":"string","minLength":1,"maxLength":4096,"x-max-utf8-bytes":4096},"argv":{"type":"array","description":"At most 16384 UTF-8 bytes in total, with a nonempty first argument.","minItems":1,"maxItems":128,"items":{"type":"string","maxLength":4096,"x-max-utf8-bytes":4096}}},"required":["cwd","argv"]}})]
}

fn config_schema()->Value{
    json!({"type":"object","additionalProperties":false,"properties":{
        "operator_terminal":{"const":true},"terminal_endpoint":protocol::schemas::generated::<TerminalEndpoint>(),
        "terminal_default_target":{"type":"string"},"terminal_target":{"type":"string"},
        "terminal_route_unavailable":{"type":"boolean"}},"required":["operator_terminal"]})
}
fn discovery() -> Value {
    let empty = json!({"type":"object","additionalProperties":false});
    let mut definitions = tools();
    definitions.push(json!({"name":"describe_tools","parameters":empty}));
    let requests: Vec<_> = definitions
        .iter()
        .map(|d| {
            let mut s = protocol::schemas::request();
            s["properties"]["operation"] = json!({"const":d["name"]});
            s["properties"]["input"] = d["parameters"].clone();
            s["properties"]["config"] = if d["name"] == "describe_tools" {
                empty.clone()
            } else {
                config_schema()
            };
            s
        })
        .collect();
    json!({"discovery_version":2,"component":{"role":"tool","id":NAME,"version":env!("CARGO_PKG_VERSION"),"executable":NAME,"description":"Offer a foreground command to the originating terminal."},
 "contracts":[{"owner":"terminal","id":NAME,"version":1,"invocation":["invoke"],"transport":"json-lines","max_input_bytes":1048576,"max_output_bytes":2097152,
 "request":{"oneOf":requests},"configuration":{"anyOf":[config_schema(),empty]},"configuration_location":"config","response":protocol::schemas::product(),"execution":{"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},"messages":protocol::execution::ReportStream::new(),"budgets":{"required_delivery_ms":5000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584,"lifecycle":{"cancellation":"Unaccepted offers expire. Loss after acceptance leaves effects uncertain.","partial_output":"Only a correlated final status is returned."}}}}]})
}

fn invalid(message:impl ToString)->io::Error {io::Error::new(io::ErrorKind::InvalidInput,message.to_string())}

async fn invoke(req:&Request)->Result<Value>{
    if req.operation=="describe_tools" && req.input==json!({}) && req.config==json!({}) {
        return Ok(json!({"tools":tools()}));
    }
    if req.operation!=OP {return Err(invalid("unsupported operation").into());}
    let config:Config=serde_json::from_value(req.config.clone()).map_err(invalid)?;
    let args:Arguments=serde_json::from_value(req.input.clone()).map_err(|_| {
        invalid(protocol::tools::argument_hint(&req.input, &tools()[0]["parameters"])
            .unwrap_or_else(|| "Expected cwd and argv.".into()))
    })?;
    let command=TerminalCommand{target:config.terminal_target.or(config.terminal_default_target).unwrap_or_else(||"local".into()),cwd:args.cwd,argv:args.argv};
    command.validate().map_err(invalid)?;
    let outcome=match (config.operator_terminal,config.terminal_route_unavailable,config.terminal_endpoint){
        (_,true,_)=>TerminalResult::RouteUnavailable,
        (true,false,Some(endpoint))=>{protocol::interfaces::runtime_gate::socket(&endpoint.socket_path).map_err(invalid)?;mrc_cli::operator_terminal::request(&endpoint,command).await},
        _=>TerminalResult::NoAttachedCli,
    };
    Ok(json!(outcome))
}
fn report(req: Option<&Request>, error: &str, rejected: bool) {
    let ctx = mrc_reporting::Reporter::new(NAME, env!("CARGO_PKG_VERSION")).context(
        req.map(|r| r.trace_id),
        req.and_then(|r| r.request_id.clone()),
        req.map(|r| r.operation.clone()),
    );
    let _ = ctx.error(
        if rejected {
            "invalid_request"
        } else {
            "dependency_error"
        },
        "Operator terminal request could not complete",
        json!({"detail":error}).as_object().unwrap().clone(),
        Some(if rejected {
            protocol::message::ErrorOutcome::Rejected
        } else {
            protocol::message::ErrorOutcome::Failed
        }),
        false,
    );
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(code) = mrc_invocation::observation::initialize(NAME, env!("CARGO_PKG_VERSION")) {
        std::process::exit(code)
    }
    let args: Vec<String> = env::args().skip(1).collect();
    if args == ["describe", "--json"] {
        println!("{}", discovery());
        return;
    }
    if args == ["--help"] {
        println!("mrc-tool-terminal describe --json | invoke");
        return;
    }
    if args == ["--version"] {
        println!("{NAME} {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if args != ["invoke"] {
        report(None, "invalid arguments", true);
        std::process::exit(2)
    }
    let mut bytes = Vec::new();
    use io::BufRead;
    let read = io::stdin().lock().take(1048577).read_until(b'\n', &mut bytes);
    let req = match read
        .ok()
        .map(|_| bytes.strip_suffix(b"\n").unwrap_or(&bytes))
        .and_then(|frame| protocol::codec::decode::<Request>(frame, 1048576).ok())
    {
        Some(req) => req,
        None => {
            report(None, "invalid request", true);
            std::process::exit(2)
        }
    };
    let (result, status) = match invoke(&req).await {
        Ok(val) => (val, 0),
        Err(e) => {
            let rejected = e
                .downcast_ref::<io::Error>()
                .is_some_and(|err| err.kind() == io::ErrorKind::InvalidInput);
            let code = if rejected {
                "invalid_request"
            } else {
                "dependency_error"
            };
            report(Some(&req), &e.to_string(), rejected);
            (
                json!({"result_complete":false,"error":{"code":code,"message":e.to_string()}}),
                if rejected { 2 } else { 1 },
            )
        }
    };
    let mut product =
        json!({"protocol":"mrc-component","version":1,"trace_id":req.trace_id,"result":result});
    if let Some(id) = req.request_id {
        product["request_id"] = json!(id);
    }
    let publisher = mrc_output::Publisher::new(
        &req.output_targets,
        req.trace_id,
        NAME,
        mrc_reporting::instance_id(),
    );
    publisher.emit(protocol::output::Kind::Result, &product);
    if req.result_delivery.is_stdout() {
        // Own a duplicate descriptor; a stalled reader cannot hold up this one-shot process.
        use std::os::fd::AsFd;
        let (sent, received) = std::sync::mpsc::sync_channel(1);
        let Ok(fd) = io::stdout().as_fd().try_clone_to_owned() else {
            std::process::exit(3)
        };
        std::thread::spawn(move || {
            let _ = sent.send(writeln!(fs::File::from(fd), "{product}"));
        });
        if !matches!(received.recv_timeout(Duration::from_secs(5)), Ok(Ok(()))) {
            std::process::exit(3)
        }
    }
    drop(publisher);
    std::process::exit(if mrc_reporting::delivery_failed() {
        3
    } else {
        status
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_contract_and_model_tools_decode() {
        let bytes = serde_json::to_vec(&discovery()).unwrap();
        protocol::codec::decode::<protocol::Discovery>(&bytes, bytes.len()).unwrap();
        for d in tools() {
            protocol::codec::decode::<protocol::tools::Description>(
                &serde_json::to_vec(&d).unwrap(),
                16384,
            )
            .unwrap();
        }
    }

}
