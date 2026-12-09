//! One-shot model tool. Output selection and Run identity come from the invocation.
use mrc_execute::records::deliver;
use mrc_wire_scratch::tool_inform as note;
use protocol::{message::ErrorOutcome, output::Kind, tools::Request};
use serde_json::{Value, json};
use std::io;

const LIMIT: usize = 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn discovery() -> Value {
    let empty = json!({"type":"object","additionalProperties":false});
    let request = |operation: &str, input: Value| {
        let mut schema = protocol::schemas::request();
        schema["properties"]["operation"] = json!({"const":operation});
        schema["properties"]["input"] = input;
        schema["properties"]["config"] = empty.clone();
        schema
    };
    json!({"discovery_version":2,"component":{"role":"tool","id":note::COMPONENT,
        "executable":note::COMPONENT,"version":VERSION,"description":"Publish a model note to Run observers."},
        "contracts":[{"owner":"inform","id":note::COMPONENT,"version":1,"invocation":["invoke"],
        "transport":"json-lines","max_input_bytes":LIMIT,"max_output_bytes":LIMIT,
        "request":{"oneOf":[request("describe_tools",empty.clone()),request("inform",note::description()["parameters"].clone())]},
        "response":protocol::schemas::product(),"configuration":empty,"configuration_location":"config",
        "execution":{"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
        "messages":protocol::execution::ReportStream::new(),
        "observations":{"schema":protocol::schemas::observation(),"max_record_bytes":65536,
        "max_records":1,"max_total_bytes":65536},
        "budgets":{"required_delivery_ms":5000,
        "optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584,
        "lifecycle":{"delivery":"Bounded best-effort publication to selected targets. No observer acknowledgement."}}}}]})
}

fn write_json(value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    deliver(1, &bytes)
}

fn report(req: Option<&Request>, code: &str, message: &str, outcome: ErrorOutcome) {
    let ctx = mrc_reporting::Reporter::new(note::COMPONENT, VERSION).context(
        req.map(|r| r.trace_id), req.and_then(|r| r.request_id.clone()), req.map(|r| r.operation.clone()));
    let _ = ctx.error(code, message, Default::default(), Some(outcome), false);
}

fn invoke(req: &Request, publisher: &mrc_output::Publisher) -> Result<Value, &'static str> {
    if req.config != json!({}) {
        return Err("Expected empty inform configuration");
    }
    match req.operation.as_str() {
        "describe_tools" if req.input == json!({}) => Ok(json!({"tools":[note::description()]})),
        "inform" => {
            note::message(&req.input).ok_or("Expected one nonblank message of at most 2048 characters without terminal controls")?;
            publisher.emit_surface(Kind::Diagnostic, note::SURFACE, &req.input);
            Ok(json!({"accepted":true}))
        }
        _ => Err("Invalid inform tool operation or input"),
    }
}

fn run() -> i32 {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let output = if args == ["describe", "--json"] {
        write_json(&discovery())
    } else if args == ["--help"] {
        deliver(1, b"mrc-tool-inform describe --json | invoke\n")
    } else if args == ["--version"] {
        deliver(1, format!("{} {VERSION}\n", note::COMPONENT).as_bytes())
    } else if args == ["invoke"] {
        let frame = mrc_invocation::archive::read_frame(&mut io::stdin().lock(), LIMIT + 1);
        let Some(req) = frame.ok().and_then(|b| protocol::codec::decode::<Request>(&b[..b.len()-1], LIMIT).ok()) else {
            report(None, "invalid_request", "Expected one bounded component request", ErrorOutcome::Rejected);
            return 2;
        };
        let publisher = mrc_output::Publisher::new(&req.output_targets, req.trace_id, note::COMPONENT, mrc_reporting::instance_id());
        let (result, code) = match invoke(&req, &publisher) {
            Ok(result) => (result, 0),
            Err(message) => {
                report(Some(&req), "invalid_request", message, ErrorOutcome::Rejected);
                (json!({"result_complete":false,"error":{"code":"invalid_request","message":message}}), 2)
            }
        };
        let mut product = json!({"protocol":"mrc-component","version":1,"trace_id":req.trace_id,"result":result});
        if let Some(id) = &req.request_id { product["request_id"] = json!(id); }
        publisher.emit(Kind::Result, &product);
        if req.result_delivery.is_stdout() && write_json(&product).is_err() {
            report(Some(&req), "output_delivery_failed", "Could not deliver the tool product", ErrorOutcome::DeliveryFailed);
            return 3;
        }
        return code;
    } else {
        report(None, "invalid_cli", "Expected describe --json or invoke", ErrorOutcome::Rejected);
        return 2;
    };
    if output.is_err() {
        report(None, "output_delivery_failed", "Could not write command output", ErrorOutcome::DeliveryFailed);
        return 3;
    }
    0
}

fn main() {
    let code = run();
    std::process::exit(if mrc_reporting::delivery_failed() { 3 } else { code });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_valid_notes_without_a_listener_and_rejects_bad_inputs() {
        let mut req: Request = serde_json::from_value(json!({
            "protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
            "operation":"inform","config":{},"input":{"message":"The previous build used 5 GiB."}
        })).unwrap();
        let publisher = mrc_output::Publisher::new(&[], req.trace_id, note::COMPONENT, "fixture");
        assert_eq!(invoke(&req, &publisher).unwrap(), json!({"accepted":true}));
        for input in [json!({"message":"  "}), json!({"message":"a".repeat(2049)}),
            json!({"message":"\u{1b}[2J"}), json!({"message":"text","kind":"assumption"}), json!({})] {
            req.input = input;
            assert!(invoke(&req, &publisher).is_err());
        }
    }

    #[test]
    fn both_descriptions_validate() {
        let bytes = serde_json::to_vec(&discovery()).unwrap();
        protocol::codec::decode::<protocol::Discovery>(&bytes, LIMIT).unwrap();
        let bytes = serde_json::to_vec(&note::description()).unwrap();
        protocol::codec::decode::<protocol::tools::Description>(&bytes, LIMIT).unwrap();
    }
}
