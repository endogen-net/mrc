//! Explicit read-only Artifact tool exposure via generic Runtime Gate transport.
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
pub use crate::tools::storage::AbsolutePath;
pub use crate::tools::storage::RejectedResult;
pub const COMPONENT:&str="mrc-tool-artifact";
pub const MAX_REQUEST:usize=1_048_576;
pub const MAX_RESPONSE:usize=16_777_216;
pub const CLEANUP_SECONDS:u64=2;
pub const DELIVERY_SECONDS:u64=5;
#[derive(Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub runtime_gate:super::runtime_gate::Binding}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub store_root:String,pub artifact_id:String,pub relative_path:super::artifact::PathValue,
    #[serde(default)] pub offset:u64,#[serde(default="default_max")] pub max_bytes:u64,
}
pub enum Operation {Describe,Retrieve(Input,Config),RetrieveMany(super::artifact::RetrievalMany,Config)}
pub struct Request {pub trace_id:crate::TraceId,pub operation:Operation,pub request_id:Option<String>,pub output_targets:Vec<crate::output::Target>,pub result_delivery:crate::output::ResultDelivery}
impl Request {
    pub fn parse(value:Value)->Result<Self,crate::validation::Invalid> {
        use crate::validation::{Invalid,Validate};
        let e:crate::tools::Request=serde_json::from_value(value).map_err(|_|Invalid("invalid Artifact tool request"))?;e.validate()?;
        let operation=match e.operation.as_str() {
            "describe_tools" if e.input==json!({})&&e.config==json!({})=>Operation::Describe,
            "artifact_retrieve"|"artifact_retrieve_many"=>{
                super::artifact::parse(json!({"protocol":"mrc-component","version":1,"trace_id":e.trace_id,"operation":e.operation,"input":e.input,"config":{}}))?;
                let cfg:Config=serde_json::from_value(e.config).map_err(|_|Invalid("invalid Artifact tool configuration"))?;cfg.runtime_gate.validate()?;
                if e.operation=="artifact_retrieve" {Operation::Retrieve(serde_json::from_value(e.input).map_err(|_|Invalid("invalid Artifact retrieval input"))?,cfg)}
                else {Operation::RetrieveMany(serde_json::from_value(e.input).map_err(|_|Invalid("invalid Artifact batch retrieval input"))?,cfg)}
            },
            _=>return Err(Invalid("unknown Artifact tool operation")),
        };
        Ok(Self{trace_id:e.trace_id,operation,request_id:e.request_id,output_targets:e.output_targets,result_delivery:e.result_delivery})
    }
}
impl Operation {
    pub fn schema_definitions()->Vec<(&'static str,Value,Value,&'static str)> {
        vec![("describe_tools",json!({"type":"object","additionalProperties":false}),json!({"type":"object","additionalProperties":false}),"Describe the read-only Artifact tool."),
            ("artifact_retrieve",super::artifact::retrieval_arguments(true).schema(),crate::schemas::generated::<Config>(),"Read a retained Artifact range as UTF-8 when valid, otherwise base64. Pass reference.retrieve_response for a tool reply or reference.retrieve_stdout / retrieve_stderr for captured bytes beyond a shell excerpt. Check eof and read_error. Advance offset by bytes_read."),
            ("artifact_retrieve_many",super::artifact::retrieval_many_arguments().schema(),crate::schemas::generated::<Config>(),super::artifact::BATCH_TOOL_DESCRIPTION)]
    }
}
pub fn response_schema()->Value {super::artifact::schema_for(None,true)}
pub fn request_schema()->Value {
    json!({"oneOf":Operation::schema_definitions().into_iter().map(|(name,input,config,_)|{let mut s=crate::schemas::request();s["properties"]["operation"]=json!({"const":name});s["properties"]["input"]=input;s["properties"]["config"]=config;s}).collect::<Vec<_>>()})
}

fn default_max()->u64{4096}

#[test]
fn rejected_batch_names_the_missing_field_in_the_second_range() {
    let range = json!({"store_root":"/evidence","artifact_id":"12345678-1234-4234-8234-123456789abc",
        "relative_path":"entry.txt","offset":0,"max_bytes":512});
    let mut batch = json!({"items":[range,range]});
    batch["items"][1].as_object_mut().unwrap().remove("offset");
    let schema = super::artifact::retrieval_many_arguments().schema();
    assert_eq!(crate::tools::argument_hint(&batch, &schema).as_deref(),
        Some("Missing required field items[1].offset."));
}
