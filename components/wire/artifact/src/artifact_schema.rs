//! Public Artifact product projection, including partial publication evidence.
use serde_json::{Value,json};
use super::{Allocation,IndexResult,RetrievalResult,artifact_id,offset,retrieval_arguments};
use super::rules::{MAX_READ_BYTES,TOOL_MAX_READ_BYTES,TOOL_DESCRIPTION};
const MAX_RESPONSE_BYTES:usize=16_777_216;
const OPS:[&str;8]=["append","allocate","index","refresh","retrieve","artifact_retrieve","artifact_retrieve_many","describe_tools"];
// Output definitions live beside the request definitions. They describe owned
// wire payloads, including partial effects; they do not validate Core again.
pub fn response_schema(operation: Option<&str>) -> Value {
    schema_for(operation, false)
}
pub(crate) fn schema_for(operation: Option<&str>, model: bool) -> Value {
    let error = json!({"type":"object","additionalProperties":false,"required":["code","message"],
        "properties":{"code":crate::schemas::generated::<crate::error_code::ErrorCode>(),
            "message":{"type":"string"}}});
    let path = crate::schemas::generated::<super::PathValue>();
    let allocation = crate::schemas::generated::<Allocation>();
    let index_result = crate::schemas::generated::<IndexResult>();
    let mut retrieval = crate::schemas::generated::<RetrievalResult>();
    if model {
        retrieval["properties"]["encoding"] = json!({"enum":["base64","utf8"]});
    }
    retrieval["properties"]["bytes_read"]["maximum"] = json!(if operation == Some("artifact_retrieve") { TOOL_MAX_READ_BYTES } else { MAX_READ_BYTES });
    let description = json!({"type":"object","additionalProperties":false,"required":["version","name","description","parameters"],
        "properties":{"version":{"const":1},"name":{"const":"artifact_retrieve"},"description":{"const":TOOL_DESCRIPTION},
            "parameters":{"const":retrieval_arguments(true).schema()}}});
    let batch_description = json!({"type":"object","additionalProperties":false,"required":["version","name","description","parameters"],
        "properties":{"version":{"const":1},"name":{"const":"artifact_retrieve_many"},"description":{"const":super::BATCH_TOOL_DESCRIPTION},
            "parameters":{"const":super::retrieval_many_arguments().schema()}}});
    let tools = json!({"type":"object","additionalProperties":false,"required":["tools"],"properties":{
        "tools":{"type":"array","minItems":2,"maxItems":2,"prefixItems":[description,batch_description],"items":false}}});
    let mut batch = crate::schemas::generated::<super::RetrievalManyResult>();
    batch["properties"]["requested_items"]["minimum"] = json!(1);
    batch["properties"]["requested_items"]["maximum"] = json!(super::TOOL_MAX_BATCH_ITEMS);
    batch["properties"]["items"]["minItems"] = json!(0);
    batch["properties"]["items"]["maxItems"] = json!(super::TOOL_MAX_BATCH_ITEMS);
    batch["properties"]["items"]["items"]["properties"]["bytes_read"]["maximum"] = json!(TOOL_MAX_READ_BYTES);
    batch["properties"]["items"]["items"]["properties"]["position"]["maximum"] = json!(super::TOOL_MAX_BATCH_ITEMS-1);
    batch["properties"]["items"]["items"]["properties"]["offset"] = offset().schema();
    let mut completed_batch = batch.clone();
    completed_batch["properties"]["items"]["minItems"] = json!(1);
    let mut effect_properties = json!({"artifact_id":artifact_id().schema(),"cleanup_error":{"$ref":"#/$defs/error"},
        "metadata_name":{"enum":["index.json","symlinks.json"]}});
    for name in ["root_creation_attempted","root_created","allocation_initialized","allocation_removed",
        "index_published","symlink_metadata_published","metadata_published",
        "metadata_durable","temporary_removed"] {
        effect_properties[name] = json!({"type":"boolean"});
    }
    for name in ["entries_observed","symlink_operations_completed"] {
        effect_properties[name] = json!({"type":"integer","minimum":0});
    }
    let effects = json!({"type":"object","additionalProperties":false,"properties":effect_properties});
    let mut overflow_properties = effect_properties;
    overflow_properties["result_complete"] = json!({"const":false});
    overflow_properties["omitted_payloads"] = json!({"const":["operation_result"]});
    overflow_properties["operation"] = json!({"enum":OPS});
    overflow_properties["operation_status"] = json!({"enum":["completed","failed","cancelled","limit"]});
    overflow_properties["operation_error"] = json!({"$ref":"#/$defs/error"});
    for name in ["index_complete","read_failed","truncated"] { overflow_properties[name] = json!({"type":"boolean"}); }
    for name in ["issues_observed","symlinks_observed","bytes_read"] {
        overflow_properties[name] = json!({"type":"integer","minimum":0});
    }
    overflow_properties["offset"] = offset().schema();
    overflow_properties["eof"] = json!({"type":["boolean","null"]});
    let overflow = json!({"type":"object","additionalProperties":false,
        "required":["result_complete","omitted_payloads","operation_status"],"properties":overflow_properties});
    let mut completed_index = index_result.clone();
    completed_index["properties"]["index"]["properties"]["complete"] = json!({"const":true});
    let mut completed_read = retrieval.clone();
    completed_read["properties"]["read_error"] = json!({"type":"null"});
    completed_read["properties"]["eof"] = json!({"type":"boolean"});
    let (normal, completed) = match operation {
        Some("append") => {let s=crate::schemas::generated::<super::AppendResult>();(s.clone(),s)},
        Some("allocate") => (allocation.clone(), allocation),
        Some("index" | "refresh") => (index_result, completed_index),
        Some("retrieve" | "artifact_retrieve") => (retrieval, completed_read),
        Some("artifact_retrieve_many") => (batch, completed_batch),
        Some("describe_tools") => (tools.clone(), tools),
        None => (json!({"anyOf":[crate::schemas::generated::<super::AppendResult>(),allocation,index_result,retrieval,batch,tools]}),
            json!({"anyOf":[crate::schemas::generated::<super::AppendResult>(),allocation,completed_index,completed_read,completed_batch,tools]})),
        _ => panic!("response schema requires a declared operation"),
    };
    let mut partials = [normal, effects, overflow];
    for schema in &mut partials {
        schema["properties"]["result_complete"] = json!({"const":false});
        if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
            if !required.contains(&json!("result_complete")) { required.push(json!("result_complete")); }
        }
        else { schema["required"] = json!(["result_complete"]); }
    }
    let mut product = crate::schemas::product();
    product["$defs"] = json!({"error":error,"path":path});
    product["properties"]["result"] = json!({"anyOf":[completed,{"anyOf":partials}]});
    product["x-mrc-max-bytes"] = json!(MAX_RESPONSE_BYTES);
    product["x-mrc-partial-product"] = json!("result_complete:false on nonzero exit identifies retained evidence; never a successful answer.");
    product
}
