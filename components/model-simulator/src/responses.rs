//! External Responses representation and SSE framing stop here.
use crate::scenario::Reply;
use serde_json::{Value, json};

pub(crate) fn encode(reply: &Reply, exchange: usize) -> Vec<u8> {
    let response_id = format!("resp_sim_{exchange}");
    let item_id = format!("item_sim_{exchange}");
    let mut events = vec![json!({"type":"response.created","response":{
        "id":response_id,"object":"response","status":"in_progress","output":[]
    }})];
    let item = match reply {
        Reply::Text { text } => {
            events.push(json!({"type":"response.output_item.added","output_index":0,
                "item":{"id":item_id,"type":"message","role":"assistant","status":"in_progress","content":[]}}));
            events.push(json!({"type":"response.content_part.added","item_id":item_id,
                "output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}));
            events.push(json!({"type":"response.output_text.delta","item_id":item_id,
                "output_index":0,"content_index":0,"delta":text}));
            events.push(json!({"type":"response.output_text.done","item_id":item_id,
                "output_index":0,"content_index":0,"text":text}));
            let part = json!({"type":"output_text","text":text,"annotations":[]});
            events.push(json!({"type":"response.content_part.done","item_id":item_id,
                "output_index":0,"content_index":0,"part":part}));
            json!({"id":item_id,"type":"message","role":"assistant","status":"completed","content":[part]})
        }
        Reply::FunctionCall { call_id, name, arguments, namespace } => {
            let arguments = arguments.to_string();
            let mut added = json!({"id":item_id,"type":"function_call","call_id":call_id,
                "name":name,"arguments":"","status":"in_progress"});
            if let Some(namespace) = namespace { added["namespace"] = json!(namespace); }
            events.push(json!({"type":"response.output_item.added","output_index":0,
                "item":added}));
            events.push(json!({"type":"response.function_call_arguments.delta","item_id":item_id,
                "output_index":0,"delta":arguments}));
            events.push(json!({"type":"response.function_call_arguments.done","item_id":item_id,
                "output_index":0,"arguments":arguments}));
            let mut completed = json!({"id":item_id,"type":"function_call","call_id":call_id,
                "name":name,"arguments":arguments,"status":"completed"});
            if let Some(namespace) = namespace { completed["namespace"] = json!(namespace); }
            completed
        }
    };
    events.push(json!({"type":"response.output_item.done","output_index":0,"item":item}));
    events.push(json!({"type":"response.completed","response":{
        "id":response_id,"object":"response","status":"completed","output":[item]
    }}));
    let mut bytes = Vec::new();
    for (sequence, mut event) in events.into_iter().enumerate() {
        event["sequence_number"] = json!(sequence);
        bytes.extend_from_slice(b"event: ");
        bytes.extend_from_slice(event["type"].as_str().unwrap().as_bytes());
        bytes.extend_from_slice(b"\ndata: ");
        serde_json::to_writer(&mut bytes, &event).expect("provider event is serializable");
        bytes.extend_from_slice(b"\n\n");
    }
    bytes
}

pub(crate) fn decode(bytes: &[u8]) -> Result<Value, String> {
    let value = crate::json::decode(bytes, crate::scenario::MAX_REQUEST_BYTES)
        .map_err(|e| format!("provider request: {e}"))?;
    if !value.is_object() { return Err("provider request must be an object".into()); }
    // Supported transport mode, not expectations silently supplied by a test.
    if value.get("stream") != Some(&Value::Bool(true)) {
        return Err("simulator requires stream:true".into());
    }
    Ok(value)
}
