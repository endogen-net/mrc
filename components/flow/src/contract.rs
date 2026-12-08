use mrc_discovery_protocol::{Component, Contract, Discovery};
use mrc_flow::{
    run_endpoint::{Credentials, Endpoint},
    template::Template,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Validate,
    Execute,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub op: Operation,
    pub trace_id:mrc_discovery_protocol::TraceId,
    pub template: Template,
    pub bindings: Map<String, Value>,
    pub run_endpoint: Option<Endpoint>,
    pub credentials: Option<Credentials>,
    #[serde(skip)] pub output_targets:Vec<mrc_discovery_protocol::output::Target>,
    #[serde(skip)] pub result_delivery:mrc_discovery_protocol::output::ResultDelivery,
    #[serde(skip)] pub request_id: Option<String>,
}
pub fn parse(bytes: &[u8]) -> Result<Request, &'static str> {
    let value:Value=serde_json::from_slice(bytes).map_err(|_|"invalid_request")?;
    crate::boundary::validate_outer(&value)?;
    let op=value["operation"].as_str().unwrap();
    if !crate::boundary::OPERATIONS.contains(&op) {return Err("invalid_request");}
    let input=value["input"].as_object().unwrap();
    if input.keys().any(|k|!matches!(k.as_str(),"template"|"bindings")) {return Err("invalid_request");}
    let config=value["config"].as_object().unwrap();
    if config.keys().any(|k|!matches!(k.as_str(),"run_endpoint"|"credentials")) || config.values().any(Value::is_null) {return Err("invalid_request");}
    let mut fields=input.clone(); fields.extend(config.clone()); fields.insert("op".into(),json!(op));fields.insert("trace_id".into(),value["trace_id"].clone());
    let mut request:Request=serde_json::from_value(Value::Object(fields)).map_err(|_|"invalid_request")?;
    request.request_id=crate::boundary::correlation(&value).map(str::to_string);
    request.output_targets=serde_json::from_value(value.get("output_targets").cloned().unwrap_or(json!([]))).expect("validated targets");
    request.result_delivery=serde_json::from_value(value.get("result_delivery").cloned().unwrap_or(json!("stdout"))).expect("validated delivery");
    // Validate template and required executable/credential composition before sockets or effects.
    mrc_flow::template::validate_template(&request.template,&request.bindings).map_err(|_|"invalid_request")?;
    if let Some(endpoint)=&request.run_endpoint {endpoint.validate().map_err(|_|"invalid_request")?;}
    if matches!(request.op,Operation::Execute) && contains_run(&request.template.root)
        && (request.run_endpoint.is_none() || request.credentials.as_ref().is_none_or(|c|c.access_token.is_empty())) {return Err("invalid_request");}
    Ok(request)
}
fn contains_run(node:&mrc_flow::template::Node)->bool {
    use mrc_flow::template::Node;
    match node {Node::Operation {..}=>true,Node::Sequence {steps,..}=>steps.iter().any(contains_run),Node::Branch {then,r#else,..}=>contains_run(then)||contains_run(r#else),Node::ForEach {body,..}=>contains_run(body),Node::Stop {..}=>false}
}
pub fn discovery() -> Discovery {
    let mut input=serde_json::to_value(schemars::schema_for!(Request)).unwrap();
    let props=input["properties"].as_object_mut().unwrap();
    props.remove("op");props.remove("trace_id"); let endpoint=props.remove("run_endpoint").unwrap(); let credentials=props.remove("credentials").unwrap();
    let required=input["required"].as_array_mut().unwrap();required.retain(|v|v!="op"&&v!="trace_id");
    let mut config=json!({"type":"object","properties":{"run_endpoint":endpoint,"credentials":credentials},"additionalProperties":false});
    for key in ["run_endpoint","credentials"] {
        let choices=config["properties"][key].get("anyOf").and_then(Value::as_array).cloned();
        if let Some(choices)=choices {config["properties"][key]=choices.into_iter().find(|v|v["type"]!="null").unwrap();}
    }
    if let Some(defs)=input.get("$defs") {config["$defs"]=defs.clone();}
    let mut execution_result=serde_json::to_value(schemars::schema_for!(mrc_flow::driver::Execution)).unwrap();
    execution_result["properties"]["result_complete"]=json!({"type":"boolean"});
    execution_result["required"].as_array_mut().unwrap().push(json!("result_complete"));
    let defs=execution_result.as_object_mut().unwrap().remove("$defs");
    let mut response=json!({"type":"object","properties":{"trace_id":mrc_discovery_protocol::correlation::schema(),"protocol":{"const":"mrc-component"},"version":{"const":1},"request_id":{"type":"string","minLength":1,"maxLength":256},"result":{"oneOf":[{"type":"object","properties":{"template_id":{"type":"string"},"valid":{"const":true}},"required":["template_id","valid"],"additionalProperties":false},execution_result]}},"required":["trace_id","protocol","version","result"],"additionalProperties":false});
    if let Some(defs)=defs {response["$defs"]=defs;}
    Discovery {live_interfaces: vec![], discovery_version:2,component:Component { role: Some(mrc_discovery_protocol::ComponentRole::Flow),id:"mrc-flow".into(),executable:"mrc-flow".into(),version:env!("CARGO_PKG_VERSION").into(),description:"Finite sequential coordination; no storage, scheduling or retries".into()},contracts:vec![Contract {owner: Some("flow".into()), id:"mrc-component".into(),version:1,invocation:vec!["invoke".into()],transport:"stdin-json-line".into(),max_input_bytes:MAX_REQUEST_BYTES as u64,max_output_bytes:Some(crate::boundary::MAX_PRODUCT_BYTES as u64),request:crate::boundary::request_schema(input,config.clone()),configuration:config,configuration_location:"request.config".into(),response:Some(response),execution:Some(crate::boundary::execution())}]}
}
