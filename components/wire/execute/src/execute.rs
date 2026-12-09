//! Execute executable interface. Paths refer to the execution host.
#[path = "execute_rules.rs"]
mod rules;
pub use rules::{MAX_INPUT_BYTES, DEFAULT_TIMEOUT_SECONDS, MAX_TIMEOUT_SECONDS,
    DISCOVERY_ARGUMENTS, HELP_ARGUMENTS, VERSION_ARGUMENTS, TOOL_REQUEST_BYTES,
    TOOL_DISCOVERY_OUTPUT_BYTES, TOOL_OUTPUT_BYTES,
    normalize_request, valid_name, request_schema, empty_schema};
// Caller-neutral, versioned execution contracts. Paths are on the execution host.
pub use crate::tools::Description;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Execute's terminal fact: owned invocations settled after cancellation,
/// independently of uncertainty about effects already performed.
pub use crate::report::CANCEL_WORK_STOPPED;
use std::path::PathBuf;
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Failure {
    pub code: String,
    pub effects_uncertain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}
impl Failure {
    pub fn new(code: &str) -> Self {
        Self {
            code: code.into(),
            effects_uncertain: false,
            details: None,
        }
    }
    /// Uncertainty takes precedence over cancellation or a known limit.
    pub fn status(&self) -> &'static str {
        if self.effects_uncertain { "failed" }
        else if self.code == "cancelled" { "cancelled" }
        else if matches!(self.code.as_str(), "tool_limit" | "tool_request_limit" | "artifact_request_limit" | "artifact_limit" | "subprocess_output_limit" | "subprocess_timeout") { "limit" }
        else { "failed" }
    }
    pub fn uncertain(code: &str) -> Self {
        Self {
            code: code.into(),
            effects_uncertain: true,
            details: None,
        }
    }
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Process {
    pub pid: Option<u32>,
    pub settled: bool,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout_eof: bool,
    pub stderr_eof: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Evidence {
    pub directory: PathBuf,
    pub request: PathBuf,
    pub stdout: PathBuf,
    pub metadata: PathBuf,
    pub errors: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Exchange {
    pub executable: PathBuf,
    pub arguments: Vec<String>,
    pub request_base64: String,
    pub stdout_base64: String,
    pub observed_reports: Option<crate::observation::ObservedReports>,
    pub stdout_truncated: bool,
    pub process: Process,
    pub evidence: Option<Evidence>,
    pub failure: Option<Failure>,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CallResult {
    pub id: String,
    pub name: String,
    pub status: String,
    pub response: Option<Value>,
    /// Execute-owned model delivery; present only after authoritative completion.
    pub delivery: Option<Value>,
    pub exchange: Exchange,
    pub failure: Option<Failure>,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Registration {
    pub path: PathBuf,
    pub description: Description,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub registrations: Vec<Registration>,
}
impl crate::validation::Validate for Catalog {
    fn validate(&self)->Result<(),crate::validation::Invalid> {
        use crate::validation::Invalid;
        let mut names=std::collections::HashSet::new();
        if self.registrations.len()>4096 {return Err(Invalid("catalog too large"));}
        for r in &self.registrations {
            if r.path.to_str().is_none_or(|p|super::invocation::absolute(p).is_err())||!names.insert(&r.description.name) {return Err(Invalid("invalid catalog registration"));}
            r.description.validate()?;
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Discovery {
    pub descriptions: Vec<Description>,
    pub catalog: Catalog,
    pub exchanges: Vec<Exchange>,
    pub failure: Option<Failure>,
}
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Batch {
    pub status: String,
    pub results: Vec<CallResult>,
    pub failure: Option<Failure>,
}
// The owned rule model validates structure/semantics and inserts defaults before
// typed wire conversion. Serde is not a separate source of option policy.
#[derive(Debug)]
pub struct Request {
    pub trace_id: crate::TraceId,
    pub request_id: Option<String>,
    pub output_targets: Vec<crate::output::Target>, pub result_delivery: crate::output::ResultDelivery,
    pub tool_config: std::collections::BTreeMap<String, Value>,
    pub runtime: super::runtime_gate::Routes,
    pub workdir: Option<String>,
    /// Explicit Host execution-session reference, passed only through declared tool bindings.
    pub session_id: Option<String>,
    pub operation: Operation,
}
impl Request {
    pub fn parse(raw: &[u8]) -> Result<Self, Failure> {
        Self::parse_invocation(raw).0
    }
    pub fn parse_invocation(raw: &[u8]) -> (Result<Self, Failure>, Option<String>) {
        let value = match crate::codec::decode_value(raw, rules::MAX_INPUT_BYTES as usize) {
            Ok(value) => value,
            Err(_) => return (Err(Failure::new("input_invalid")), None),
        };
        let result = Self::from_value(value);
        let request_id = match &result {
            Ok(request) => request.request_id.clone(),
            Err(_) => None,
        };
        (result, request_id)
    }
    pub fn from_value(mut value: Value) -> Result<Self, Failure> {
        rules::normalize_request(&mut value)?;
        let request_id = value["request_id"].as_str().map(str::to_owned);
        let output_targets=serde_json::from_value(value["output_targets"].take()).expect("validated targets");
        let result_delivery=serde_json::from_value(value["result_delivery"].take()).expect("validated delivery");
        let operation = value["operation"].as_str().unwrap().to_owned();
        let mut config = value["config"].take();
        fn take<T: serde::de::DeserializeOwned>(config: &mut Value, key: &str) -> T {
            serde_json::from_value(config.as_object_mut().unwrap().remove(key).unwrap())
                .expect("Execute definition/conversion mismatch")
        }
        let runtime=config.as_object_mut().unwrap().remove("runtime").map(|v|serde_json::from_value(v).expect("validated routes")).unwrap_or_default();
        let workdir=config.as_object_mut().unwrap().remove("workdir").and_then(|v|v.as_str().map(str::to_owned));
        let session_id=config.as_object_mut().unwrap().remove("session_id").and_then(|v|v.as_str().map(str::to_owned));
        let tool_config=config.as_object_mut().unwrap().remove("tool_config").map(|v|serde_json::from_value(v).expect("validated map")).unwrap_or_default();
        let operation = match operation.as_str() {
            "describe" => Operation::Describe {
                catalog_only: take(&mut config, "catalog_only"),
                capture: take(&mut config, "capture"),
                paths: take(&mut config, "paths"), timeout_seconds: take(&mut config, "timeout_seconds"),
            },
            "execute" => Operation::Execute {
                catalog: take(&mut config, "catalog"),
                capture: take(&mut config, "capture"),
                paths: take(&mut config, "paths"), timeout_seconds: take(&mut config, "timeout_seconds"),
                calls: take(&mut value["input"], "calls"),
            },
            _ => unreachable!("validated operation"),
        };
        Ok(Self { trace_id: crate::correlation::required_trace(&value).map_err(|_|Failure::new("input_invalid"))?, request_id, output_targets, result_delivery, tool_config, runtime, workdir, session_id, operation })
    }
}
impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_value(crate::codec::StrictValue::deserialize(deserializer)?.0)
            .map_err(|f| serde::de::Error::custom(f.code))
    }
}
#[derive(Debug)]
pub enum Operation {
    Describe {
        /// Discover descriptions without claiming that runtime bindings are valid.
        catalog_only: bool,
        capture: bool,
        paths: Vec<PathBuf>,
        timeout_seconds: u64,
    },
    Execute {
        catalog: Option<Catalog>,
        capture: bool,
        paths: Vec<PathBuf>,
        calls: Vec<Call>,
        timeout_seconds: u64,
    },

}
impl Serialize for Request {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde_json::json;
        let (operation, input, config) = match &self.operation {
            Operation::Describe { catalog_only, capture, paths, timeout_seconds } => {
                let mut config=json!({"capture":capture,"paths":paths,"timeout_seconds":timeout_seconds});
                if *catalog_only {config["catalog_only"]=json!(true);}
                ("describe",json!({}),config)
            },
            Operation::Execute { capture, paths, catalog, calls, timeout_seconds } => ("execute", json!({"calls":calls}), json!({"capture":capture,"paths":paths,"timeout_seconds":timeout_seconds,"catalog":catalog})),
        };
        let mut value = json!({"protocol":"mrc-component","version":1,"operation":operation,"input":input,"config":config});
        if matches!(operation, "describe" | "execute") {
            value["config"]["tool_config"] = json!(self.tool_config);
            value["config"]["runtime"] = json!(self.runtime);
            if let Some(path)=&self.workdir {value["config"]["workdir"]=json!(path);}
            if let Some(id)=&self.session_id {value["config"]["session_id"]=json!(id);}
        }
        value["trace_id"] = json!(self.trace_id);
        if let Some(id) = &self.request_id { value["request_id"] = json!(id); }
        value["output_targets"]=json!(self.output_targets);
        value["result_delivery"]=json!(self.result_delivery);
        value.serialize(serializer)
    }
}

impl Request {
    /// Check a caller-built request with the same structural rules used by input decoding.
    pub fn validate_shape(&self) -> Result<(), Failure> {
        let mut value = serde_json::to_value(self).map_err(|_| Failure::new("request_encode_failed"))?;
        rules::normalize_request(&mut value)
    }
}
impl crate::validation::Validate for Request {
    fn validate(&self) -> Result<(), crate::validation::Invalid> {
        self.validate_shape().map_err(|_| crate::validation::Invalid("invalid Execute request"))
    }
}
/// Required product shapes, including explicitly omitted payload evidence.
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResultData {
 pub status:String,pub result_complete:bool,
 #[serde(default,skip_serializing_if="Option::is_none")] pub discovery:Option<Discovery>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub batch:Option<Batch>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub failure:Option<Failure>,
}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Omitted {
 pub status:String,#[schemars(extend("const" = false))] pub result_complete:bool,#[schemars(extend("const" = false))] pub payloads_complete:bool,pub operation_status:String,
 pub calls_attempted:usize,pub calls_completed:usize,pub storage_selected:bool,pub failure:Failure,
}
#[derive(Debug,Serialize,Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum ResultProduct {Evidence(Box<ResultData>),Omitted(Omitted)}
pub type Product=crate::component::Product<ResultProduct>;
impl crate::validation::Validate for ResultProduct {
 fn validate(&self)->Result<(),crate::validation::Invalid> {
  use crate::validation::Invalid;
  let valid_status=|s:&str|matches!(s,"completed"|"failed"|"cancelled"|"limit");
  match self {
   Self::Evidence(result) if !valid_status(&result.status) || result.result_complete!=(result.status=="completed")=>Err(Invalid("invalid Execute result status")),
   Self::Evidence(result)=>{
    if let Some(d)=&result.discovery {d.catalog.validate()?;if d.failure.is_none()&&d.descriptions.len()!=d.catalog.registrations.len(){return Err(Invalid("invalid Execute catalog"));}}
    if let Some(b)=&result.batch {
     if b.status!=result.status || (b.status=="completed"&&b.failure.is_some()){return Err(Invalid("inconsistent Execute batch"));}
     let mut ids=std::collections::HashSet::new();
     for call in &b.results {
      if !ids.insert(&call.id)||call.id.is_empty()||!valid_name(&call.name)||!valid_status(&call.status)
       || (call.status=="completed")!=(call.failure.is_none()&&call.delivery.as_ref().is_some_and(|d|d.is_object()&&d.get("output").is_some()&&d.get("reference").is_some())) {return Err(Invalid("invalid Execute delivery"));}
     }
    }
    Ok(())
   },
   Self::Omitted(result) if !matches!(result.status.as_str(),"failed"|"limit") || result.result_complete || result.payloads_complete || !valid_status(&result.operation_status)=>Err(Invalid("invalid Execute omission product")),
   _=>Ok(()),
  }
 }
}

pub fn product_schema() -> Value { crate::schemas::generated::<Product>() }

#[cfg(test)]
mod session_tests {
    use super::*;
    use serde_json::json;

    fn request(operation: &str) -> Value {
        json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc",
            "operation":operation,"input":if operation=="describe" {json!({})} else {json!({"calls":[]})},
            "config":{"paths":[]}})
    }

    #[test]
    fn optional_session_roundtrips_for_both_operations() {
        for operation in ["describe","execute"] {
            let empty=Request::from_value(request(operation)).unwrap();
            assert!(empty.session_id.is_none());
            assert!(serde_json::to_value(empty).unwrap()["config"].get("session_id").is_none());
            for id in ["opaque-session-not-a-goal".to_owned(),"é".repeat(128)] {
                let mut value=request(operation);
                value["config"]["session_id"]=json!(id);
                let parsed=Request::from_value(value).unwrap();
                assert_eq!(parsed.session_id.as_deref(),Some(id.as_str()));
                let encoded=crate::codec::encode(&parsed,MAX_INPUT_BYTES as usize).unwrap();
                let decoded=Request::parse(&encoded).unwrap();
                assert_eq!(decoded.session_id.as_deref(),Some(id.as_str()));
            }
        }
    }

    #[test]
    fn session_validation_is_shared_by_decode_and_caller_built_request() {
        for invalid in [json!(""),json!("x".repeat(257)),json!("é".repeat(129)),json!("a\0b"),json!(42),json!({})] {
            let mut value=request("describe");
            value["config"]["session_id"]=invalid;
            assert!(Request::from_value(value).is_err());
        }
        let mut parsed=Request::from_value(request("describe")).unwrap();
        parsed.session_id=Some("".into());
        assert!(parsed.validate_shape().is_err());
        let mut value=request("describe");
        value["config"]["session_id"]=Value::Null;
        assert!(Request::from_value(value).unwrap().session_id.is_none());
    }
}

/// Ordered execution evidence on required stdout, before the final component product.
/// No store identity, durable path, executable or retention policy crosses this boundary.
pub const CAPTURE_CHUNK_BYTES: usize = 32 * 1024;
pub const CAPTURE_FRAME_BYTES: usize = 48 * 1024;
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureFrame {
    pub protocol: String,
    pub version: u8,
    pub trace_id: crate::TraceId,
    pub request_id: Option<String>,
    pub path: String,
    pub offset: u64,
    pub data: String,
    pub eof: bool,
}
impl crate::validation::Validate for CaptureFrame {
    fn validate(&self) -> Result<(), crate::validation::Invalid> {
        if self.protocol != "mrc-execute-capture" || self.version != 1
            || self.path.len() > 4096 || self.path.is_empty()
            || self.path.split('/').any(|p| p.is_empty() || p == "." || p == ".." || p.bytes().any(|b| !b.is_ascii_alphanumeric() && !b"-_.".contains(&b)))
            || self.data.len() > CAPTURE_CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(crate::validation::Invalid("invalid execution capture frame"));
        }
        Ok(())
    }
}
