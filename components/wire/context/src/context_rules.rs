use serde_json::{Value,json};
use super::{MAX_INPUT,MAX_OUTPUT};
fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object", "properties":properties, "required":required,
        "additionalProperties":false})
}
fn text(min: usize, max: usize, format: Option<&str>) -> Value {
    let mut value = json!({"type":"string", "minLength":min, "x-max-utf8-bytes":max});
    if let Some(format) = format { value["format"] = json!(format); }
    value
}
fn integer(min: u64, max: u64, default: Option<u64>) -> Value {
    let mut value = json!({"type":"integer", "minimum":min, "maximum":max,
        "x-integer-token":true});
    if let Some(default) = default { value["default"] = json!(default); }
    value
}
fn source_schema() -> Value {
    // Context historically permits cwd-relative local source executables. Reuse
    // the address shape without changing that operation's existing path policy.
    let mut endpoint = crate::schemas::generated::<super::super::invocation::Endpoint>();
    endpoint["properties"]["command"] = text(1, MAX_INPUT, Some("no_nul"));
    endpoint["properties"]["args"] = json!({"type":"array", "items":text(0, MAX_INPUT, Some("no_nul"))});
    object(json!({
        "endpoint": endpoint,
        "config": object(json!({"database_path":text(1, MAX_INPUT, Some("absolute_path"))}),
            &["database_path"])
    }), &["endpoint", "config"])
}

pub fn request_schema() -> Value {
    let mut schema = object(json!({
        "protocol":{"type":"string", "const":"mrc-component"},
        "version":{"type":"integer", "const":1, "x-integer-token":true},
        "operation":{"type":"string", "enum":["build"]},
        "request_id":text(1, 256, None),

        "input":object(json!({
            "window":crate::schemas::generated::<super::WindowRequest>(),
            "scope_id":text(1, 256, Some("no_nul")),
            "prompt":text(0, MAX_INPUT, None),
            "additional_instructions":text(0, MAX_INPUT, None),
            "paths":{"type":"array","maxItems":crate::location::MAX_LOCATIONS,"items":crate::schemas::generated::<crate::location::Location>()},
            "instructions":text(0, MAX_INPUT, None),
            "policies":{"type":"array", "items":object(json!({
                "document_id":text(1, 256, Some("no_nul")),
                "revision":integer(1, i64::MAX as u64, None)
            }), &["document_id", "revision"])}
        }), &["scope_id", "policies"]),
        "config":object(json!({
            "state":source_schema(), "understanding":source_schema(), "policy":source_schema(),
            "replay_format":{"type":"string", "const":"openai_responses_v1"},
            "history_projection":{"type":"string", "enum":["execution_replay_v1","conversation_v1"], "default":"conversation_v1"},
            "budget_bytes":integer(1, MAX_OUTPUT as u64, None),
            "max_source_bytes":integer(1, 128 * 1024 * 1024, Some(32 * 1024 * 1024)),
            "history_page_size":integer(1, 1000, Some(100)),
            "max_history_interactions":integer(1, 100000, Some(10000)),
            "source_timeout_seconds":integer(0, 3600, Some(0)),
            "build_timeout_seconds":integer(0, 3600, Some(0))
        }), &["state", "replay_format", "budget_bytes"])
    }), &["trace_id", "protocol", "version", "operation", "input", "config"]);
    // Common fields are projected from the shared envelope. Context only narrows
    // the host socket capacity; its operation/input/config rules stay local here.
    let common = crate::schemas::request();
    for field in ["trace_id", "protocol", "version", "request_id", "output_targets", "result_delivery"] {
        schema["properties"][field] = common["properties"][field].clone();
    }

    schema["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    schema["x-supported-operations"] = json!(["build"]);
    schema["x-implementation"] = json!("bounded source selection and prepared assembly");
    schema["x-replay"] = json!({"execution_replay_v1":"Legacy canonical continuation replay; completed nonempty interactions only",
        "conversation_v1":"Settled user messages and Run-confirmed final answer only; failed user input retained with outcome notice; pending interactions excluded; no historical tool bodies or provider continuations"});
    schema["x-instructions"] = json!("Explicit instructions, pinned policies in supplied order, then additional_instructions under a Goal instructions heading and paths under Goal locations; omitted text means empty strings; paths are not conversation messages");
    schema["x-budget"] = json!("compact serialized UTF-8 JSON bytes of {instructions,history}, including escaping and punctuation; no provider token guarantee");
    schema["x-source-operations"] = json!({"policy":{"component":"mrc-policy","protocol":"mrc-component", "operations":["document_get"]},
        "understanding":{"component":"mrc-understanding","protocol":"mrc-component", "operations":["current"]},
        "state":{"component":"mrc-state","protocol":"mrc-component", "operations":["interaction_get","history_read","history_window"]}});
    schema["x-source-bounds"] = json!({"aggregate_unit":"sum of reply JSON bytes excluding LF",
        "policy_reply_bytes":16777216,"understanding_reply_bytes":16777216,"state_reply_bytes":134217728,
        "completion":"complete sources and untruncated prepared instructions/history"});
    schema["x-framing"] = json!("newline-terminated UTF-8 JSON; bounds exclude newline");
    schema["x-modes"] = json!(["invoke"]);
    schema["x-exits"] = json!({"0":"production success", "1":"production failure", "2":"input rejection", "3":"delivery failure"});
    schema["x-duplicate-keys"] = json!("rejected at every object");
    schema["x-observation"] = json!({"protocol":"observation/1", "optional":true,
        "deadline_ms":100, "max_frame_bytes":65536, "payload":"settled status and code only"});
    schema["x-lifetime"] = json!({"signals":["SIGINT", "SIGTERM"], "poll_interval_ms":50,
        "output_deadline_seconds":5, "owned_children":"sequential selected executable process groups", "term_grace_seconds":2, "kill_reap_seconds":1, "stderr_bytes":65536});
    schema
}

pub fn result_schema() -> Value { crate::schemas::generated::<super::ResultData>() }

pub fn response_schema() -> Value {
    let mut schema = crate::schemas::product();
    schema["properties"]["result"] = result_schema();
    schema
}

// Keep errors fixed and free of user data, including object field names.
pub fn conforms(value: &Value, schema: &Value) -> bool {
    if let Some(v)=schema.as_bool() {return v;}
    if let Some(rules)=schema.get("allOf") && !rules.as_array().unwrap().iter().all(|s|conforms(value,s)) {return false;}
    if let Some(condition)=schema.get("if") {
        let branch=if conforms(value,condition) {"then"} else {"else"};
        if let Some(rule)=schema.get(branch) && !conforms(value,rule) {return false;}
    }
    if schema.as_object().is_some_and(|m| m.is_empty()) { return true; }
    if let Some(options) = schema.get("oneOf") {
        return options.as_array().expect("owned oneOf").iter().filter(|s| conforms(value, s)).count() == 1;
    }
    if let Some(options) = schema.get("anyOf") {
        return options.as_array().expect("owned anyOf").iter().any(|s| conforms(value, s));
    }
    if let Some(expected) = schema.get("const") && value != expected { return false; }
    if let Some(options) = schema.get("enum")
        && !options.as_array().expect("owned schema enum").contains(value) { return false; }
    if schema.get("type").is_none() {
        if let Some(min)=schema.get("minLength") && !value.as_str().is_some_and(|s|s.chars().count()>=min.as_u64().unwrap() as usize) {return false;}
        if let Some(required)=schema.get("required") && !value.as_object().is_some_and(|o|required.as_array().unwrap().iter().all(|k|o.contains_key(k.as_str().unwrap()))) {return false;}
        if let Some(properties)=schema.get("properties")
            && !value.as_object().is_some_and(|o|properties.as_object().unwrap().iter().all(|(k,s)|o.get(k).is_none_or(|v|conforms(v,s)))) {return false;}
        return true;
    }
    if let Some(types) = schema["type"].as_array() {
        return types.iter().any(|kind| {
            let mut alternative = schema.clone();
            alternative["type"] = kind.clone();
            conforms(value, &alternative)
        });
    }
    let kind = schema["type"].as_str().expect("owned schema type");
    match kind {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "object" => {
            let Some(fields) = value.as_object() else { return false; };
            let empty_properties = serde_json::Map::new();
            let properties = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty_properties);
            let empty = Vec::new();
            let required = schema["required"].as_array().unwrap_or(&empty);
            if required.iter().any(|key| !fields.contains_key(key.as_str().expect("owned key"))) {
                return false;
            }
            fields.iter().all(|(key, field)| {
                if let Some(rule) = properties.get(key) { return conforms(field, rule); }
                match schema.get("additionalProperties") {
                    Some(Value::Bool(allowed)) => *allowed,
                    Some(rule) => conforms(field, rule),
                    None => true,
                }
            })
        }
        "array" => value.as_array().is_some_and(|a| a.iter().all(|v| conforms(v, &schema["items"]))),
        "integer" => value.as_u64().is_some_and(|n| {
            schema.get("minimum").is_none_or(|min| n >= min.as_u64().expect("owned minimum"))
                && schema.get("maximum").is_none_or(|max| n <= max.as_u64().expect("owned maximum"))
        }),
        "string" => value.as_str().is_some_and(|s| {
            if schema.get("format").and_then(Value::as_str) == Some("uuid") {
                return crate::TraceId::parse(s).is_ok();
            }
            if schema.get("minLength").is_some_and(|n| s.chars().count() < n.as_u64().unwrap() as usize)
                || schema.get("x-max-utf8-bytes").or_else(|| schema.get("x-mrc-max-bytes")).is_some_and(|n| s.len() > n.as_u64().unwrap() as usize) {
                return false;
            }
            if schema.get("pattern").is_some_and(|pattern| match pattern.as_str() {
                Some("^/[^\\u0000]*$") => !s.starts_with('/') || s.contains('\0'),
                Some("^[A-Za-z0-9_.-]+$") => crate::output::identifier(s).is_err(),
                _ => panic!("unknown owned schema pattern"),
            }) { return false; }
            match schema.get("format").and_then(Value::as_str) {
                None => true,
                Some("no_nul") => !s.contains('\0'),
                Some("absolute_path" | "unix_socket_path") => !s.contains('\0') && std::path::Path::new(s).is_absolute(),
                _ => panic!("unknown owned schema format"),
            }
        }),
        _ => panic!("unknown owned schema type"),
    }
}


#[cfg(test)]
mod remote_output_tests {
    use super::*;

    #[test]
    fn context_accepts_and_validates_producer_socket_maps() {
        let schema = request_schema();
        let targets = &schema["properties"]["output_targets"];
        let mut value = json!([{
            "id":"client.progress",
            "socket_path":"/tmp/local.sock",
            "select":{"components":[],"kinds":[]},
            "producer_sockets":{"mrc-execute":"/tmp/remote/socket.sock"}
        }]);
        assert!(conforms(&value, targets));
        value[0]["producer_sockets"]["mrc-execute"] = json!(42);
        assert!(!conforms(&value, targets));
        value[0]["producer_sockets"] = json!({});
        assert!(conforms(&value, targets));
        value[0]["unexpected"] = json!(true);
        assert!(!conforms(&value, targets));
    }

    #[test]
    fn object_maps_honor_additional_property_rules() {
        assert!(conforms(&json!({"key":"value"}), &json!({"type":"object","additionalProperties":{"type":"string"}})));
        assert!(!conforms(&json!({"key":42}), &json!({"type":"object","additionalProperties":{"type":"string"}})));
        assert!(!conforms(&json!({"key":"value"}), &json!({"type":"object","additionalProperties":false})));
    }
}
