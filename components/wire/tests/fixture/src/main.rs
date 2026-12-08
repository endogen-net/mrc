//! Test-only representative executable, not a component or a reusable runner.
//! No shell/model/storage effects. Operations deliberately exercise wire outcomes.
use mrc_discovery_protocol::{component::*, message::*, schemas};
extern crate mrc_discovery_protocol as protocol;
mod publication;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{io::{AsyncBufReadExt, AsyncWriteExt}, time::timeout};

const MAX_FRAME: usize = 16_384;
const MAX_RECORD: usize = 2048;
const OPERATIONS: &[&str] = &["report", "warn", "fail", "partial", "large"];
const CODES: &[&str] = &["invalid_request", "socket_invalid", "invalid_cli", "input_io_failed", "execution_failed", "dependency_warning", "output_delivery_failed"];
const REQUIRED: Duration = Duration::from_millis(1000);

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut exit = EXIT_SUCCESS;
    if args == ["describe", "--json"] {
        if !product_bytes(&line(&discovery())).await { exit = EXIT_DELIVERY_FAILURE; }
    } else if args != ["invoke"] {
        let bytes = record(None, None, None, None, "invalid_cli", Some(ErrorOutcome::Rejected));
        exit = if stderr_bytes(&bytes).await { EXIT_INPUT_REJECTION } else { EXIT_DELIVERY_FAILURE };
    } else {
        exit = invoke().await;
    }
    std::process::exit(exit);
}

async fn frame() -> Result<Vec<u8>, &'static str> {
    let mut input = tokio::io::BufReader::new(tokio::io::stdin());
    let mut bytes = Vec::new();
    loop {
        let chunk = input.fill_buf().await.map_err(|_| "input_io_failed")?;
        if chunk.is_empty() { return Err("invalid_request"); }
        let lf = chunk.iter().position(|b| *b == b'\n');
        let n = lf.unwrap_or(chunk.len());
        if bytes.len() + n > MAX_FRAME { return Err("invalid_request"); }
        bytes.extend_from_slice(&chunk[..n]);
        input.consume(n + usize::from(lf.is_some()));
        if lf.is_some() { return Ok(bytes); }
    }
}
fn valid_id(v: &Value) -> Option<String> {
    v.get("request_id").and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= MAX_REQUEST_ID_BYTES).map(str::to_owned)
}
fn decode(v: Value) -> Result<Request<Value, Value>, &'static str> {
    if v.get("request_id").is_some() && valid_id(&v).is_none() { return Err("invalid_request"); }
    let request: Request<Value, Value> = serde_json::from_value(v).map_err(|_| "invalid_request")?;
    mrc_discovery_protocol::validation::Validate::validate(&request).map_err(|_|"invalid_request")?;
    if request.version != 1 || !OPERATIONS.contains(&request.operation.as_str())
        || request.config != json!({}) { return Err("invalid_request"); }
    if request.operation == "report" {
        if request.input.as_object().is_none_or(|o| o.len() != 1)
            || request.input.get("command_exit").and_then(Value::as_i64).is_none_or(|n| !(0..=255).contains(&n)) {
            return Err("invalid_request");
        }
    } else if request.input != json!({}) { return Err("invalid_request"); }
    Ok(request)
}

async fn product_bytes(bytes: &[u8]) -> bool {
    let mut out = tokio::io::stdout();
    matches!(timeout(REQUIRED, async { out.write_all(bytes).await?; out.flush().await }).await, Ok(Ok(())))
}
async fn stderr_bytes(bytes: &[u8]) -> bool {
    let mut out = tokio::io::stderr();
    matches!(timeout(REQUIRED, async { out.write_all(bytes).await?; out.flush().await }).await, Ok(Ok(())))
}
fn line(value: &impl serde::Serialize) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap(); bytes.push(b'\n'); bytes
}

async fn invoke() -> i32 {
    let bytes = match frame().await {
        Ok(bytes) => bytes,
        Err(code) => {
            let outcome = if code == "input_io_failed" { ErrorOutcome::Failed } else { ErrorOutcome::Rejected };
            let exit = if outcome == ErrorOutcome::Rejected { EXIT_INPUT_REJECTION } else { EXIT_PRODUCTION_FAILURE };
            return if stderr_bytes(&record(None, None, None, None, code, Some(outcome))).await { exit } else { EXIT_DELIVERY_FAILURE };
        }
    };
    let value = serde_json::from_slice::<Envelope>(&bytes).map(|e| e.0).unwrap_or(Value::Null);
    let id = valid_id(&value);
    let trace_id = value.get("trace_id").and_then(Value::as_str).and_then(|s|mrc_discovery_protocol::TraceId::parse(s).ok());
    let request = match decode(value) {
        Ok(r) => r,
        Err(code) => return if stderr_bytes(&record(None, None, None, None, code, Some(ErrorOutcome::Rejected))).await { EXIT_INPUT_REJECTION } else { EXIT_DELIVERY_FAILURE },
    };
    let op = request.operation.clone();
    // Identity is created only after owned validation; no dependency/relay exists.
    let instance=mrc_reporting::instance_id().to_owned();
    let publisher=publication::Publisher::new(&request.output_targets,request.trace_id,"mrc-contract-fixture",&instance);
    publisher.emit(protocol::output::Kind::Diagnostic,&json!({"event":"accepted"}));
    let result = match op.as_str() {
        "report" => Some(json!({"complete":true,"command_exit":request.input["command_exit"],"command_success":request.input["command_exit"] == 0})),
        "warn" => Some(json!({"complete":true})),
        "partial" => Some(json!({"complete":false,"bytes_received":7})),
        "large" => Some(json!({"complete":true,"text":"x".repeat(8192)})),
        "fail" => None,
        _ => unreachable!("validated fixture operation"),
    };
    if let Some(result) = result {
        let bytes = line(&Product { trace_id:request.trace_id, protocol:ComponentProtocol::Component, version:1, request_id:id.clone(), result });
        assert!(bytes.len() <= MAX_FRAME + 1);
        publisher.emit(protocol::output::Kind::Result,&serde_json::from_slice::<Value>(&bytes).unwrap());
        if request.result_delivery==protocol::output::ResultDelivery::Stdout && !product_bytes(&bytes).await {
            let bytes = record(trace_id, id, Some(op), Some(instance), "output_delivery_failed", Some(ErrorOutcome::DeliveryFailed));
            let _ = stderr_bytes(&bytes).await;
            publisher.emit(protocol::output::Kind::Error,&mrc_reporting::projection(&serde_json::from_slice::<protocol::report::Report>(&bytes).unwrap()));
            return EXIT_DELIVERY_FAILURE;
        }
    }
    let (exit, code, outcome) = match op.as_str() {
        "warn" => (EXIT_SUCCESS, "dependency_warning", None),
        "fail" | "partial" => (EXIT_PRODUCTION_FAILURE, "execution_failed", Some(ErrorOutcome::Failed)),
        _ => return EXIT_SUCCESS,
    };
    let bytes = record(trace_id, id, Some(op), Some(instance), code, outcome);
    // Direct independent attempts of the already constructed record, not stderr capture.
    let delivered = stderr_bytes(&bytes).await;
    publisher.emit(if outcome.is_some(){protocol::output::Kind::Error}else{protocol::output::Kind::Warning},&mrc_reporting::projection(&serde_json::from_slice::<protocol::report::Report>(&bytes).unwrap()));
    if delivered { exit } else { EXIT_DELIVERY_FAILURE }
}
fn record(trace_id: Option<mrc_discovery_protocol::TraceId>, id: Option<String>, operation: Option<String>, instance_id: Option<String>, code: &str, outcome: Option<ErrorOutcome>) -> Vec<u8> {
    assert!(CODES.contains(&code));
    let partial = operation.as_deref() == Some("partial");
    let context=mrc_reporting::Reporter::new("mrc-contract-fixture",env!("CARGO_PKG_VERSION")).context(trace_id,id,operation);
    let _=instance_id;
    let facts=if code=="execution_failed"&&partial{json!({"bytes_received":7,"complete":false})}else{json!({})};
    let mut message=context.header(if outcome.is_some(){protocol::report::Level::Error}else{protocol::report::Level::Warning},if outcome.is_some(){protocol::report::Disposition::Terminal}else{protocol::report::Disposition::Observation},code,"Fixture operation report",facts.as_object().unwrap().clone()).unwrap();message.outcome=outcome;
    let bytes=line(&message);assert!(bytes.len()<=protocol::report::FRAME_BYTES);bytes
}
fn discovery() -> Value {
    let mut request: Value = serde_json::from_str(schemas::REQUEST).unwrap();
    request["properties"]["operation"] = json!({"enum":OPERATIONS});
    request["allOf"] = json!([
        {"if":{"properties":{"operation":{"const":"report"}}},"then":{"properties":{"input":{"type":"object","additionalProperties":false,"required":["command_exit"],"properties":{"command_exit":{"type":"integer","minimum":0,"maximum":255}}}}},
         "else":{"properties":{"input":{"type":"object","additionalProperties":false}}}}
    ]);
    request["properties"]["config"] = json!({"type":"object","additionalProperties":false});
    let mut messages: Value = mrc_discovery_protocol::report::header_schema();
    messages["properties"]["code"] = json!({"enum":CODES});
    messages["properties"]["details"] = json!({"type":"object","additionalProperties":false,"required":["bytes_received","complete"],"properties":{"bytes_received":{"const":7},"complete":{"const":false}}});
    json!({"discovery_version":2,"component":{"id":"mrc-contract-fixture","executable":"mrc-contract-fixture","version":"0.1.0","description":"Test-only wire fixture; no shell/model/storage effects"},"contracts":[{
        "id":"fixture","version":1,"invocation":["invoke"],"transport":"json-lines","max_input_bytes":MAX_FRAME,"max_output_bytes":MAX_FRAME,
        "request":request,"configuration":{"type":"object","additionalProperties":false},"configuration_location":"config","response":product_schema(),
        "execution":{"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},
        "messages":protocol::execution::ReportStream::new(),
        "observations":{"schema":serde_json::from_str::<Value>(schemas::OBSERVATION).unwrap(),"max_record_bytes":MAX_RECORD,"max_records":2,"max_total_bytes":2*(MAX_RECORD+1)},
        "budgets":{"required_delivery_ms":1000,"cleanup_ms":1000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":34*1024*1024+65536,
        "lifecycle":{"effects":"none; synthetic receipts only","partial":"complete:false on production failure","cancellation":"No persistent resources/children; OS signals may prevent final reporting"}}}
    }]})
}

// This fixture owns envelope decoding. No general parser/runtime is exported.
struct Envelope(Value);
impl<'de> serde::Deserialize<'de> for Envelope {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> serde::de::Visitor<'de> for Object {
            type Value = Envelope;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("request object") }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Envelope, A::Error> {
                let mut fields = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if fields.contains_key(&key) { return Err(serde::de::Error::custom("duplicate object key")); }
                    fields.insert(key, map.next_value::<UniqueValue>()?.0);
                }
                Ok(Envelope(Value::Object(fields)))
            }
        }
        decoder.deserialize_map(Object)
    }
}

// Test-local raw JSON boundary: Values must not erase ambiguous nested keys.
struct UniqueValue(Value);
impl<'de> serde::Deserialize<'de> for UniqueValue {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct Json;
        impl<'de> serde::de::Visitor<'de> for Json {
            type Value = UniqueValue;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("unambiguous JSON") }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if fields.contains_key(&key) { return Err(serde::de::Error::custom("duplicate object key")); }
                    fields.insert(key, map.next_value::<UniqueValue>()?.0);
                }
                Ok(UniqueValue(Value::Object(fields)))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<UniqueValue>()? { values.push(value.0); }
                Ok(UniqueValue(Value::Array(values)))
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> { Ok(UniqueValue(Value::Bool(v))) }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> { Ok(UniqueValue(v.into())) }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> { Ok(UniqueValue(v.into())) }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(v).map(|n| UniqueValue(Value::Number(n))).ok_or_else(|| E::custom("invalid JSON number"))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> { Ok(UniqueValue(Value::String(v.into()))) }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> { Ok(UniqueValue(Value::String(v))) }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(UniqueValue(Value::Null)) }
        }
        decoder.deserialize_any(Json)
    }
}

fn product_schema() -> Value {
    let mut product: Value = serde_json::from_str(schemas::PRODUCT).unwrap();
    let complete = json!({"type":"object","additionalProperties":false,"required":["complete"],"properties":{"complete":{"const":true}}});
    let report = json!({"type":"object","additionalProperties":false,"required":["complete","command_exit","command_success"],"properties":{"complete":{"const":true},"command_exit":{"type":"integer","minimum":0,"maximum":255},"command_success":{"type":"boolean"}}});
    let large = json!({"type":"object","additionalProperties":false,"required":["complete","text"],"properties":{"complete":{"const":true},"text":{"type":"string","maxLength":8192}}});
    let partial = json!({"type":"object","additionalProperties":false,"required":["complete","bytes_received"],"properties":{"complete":{"const":false},"bytes_received":{"const":7}}});
    product["properties"]["result"] = json!({"oneOf":[complete,report,large,partial]});
    product["x-mrc-operation-results"] = json!({"report":report,"warn":complete,"large":large,"partial":partial,"fail":"no stdout"});
    product
}
