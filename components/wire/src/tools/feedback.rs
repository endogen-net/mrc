//! Explain a rejected input using the owner's public field names. Only for
//! rejection paths. No admission decisions, defaults or caller values here.
use serde_json::Value;

/// Use only the selected operation's public input schema. Keep the native
/// reason even if a separate input issue can also be located.
pub fn rejection_message<D>(
    request: &super::Request,
    definitions: Vec<(&str, Value, Value, D)>,
    reason: &str,
) -> String {
    let hint = definitions.into_iter()
        .find(|(name, ..)| *name == request.operation.as_str())
        .and_then(|(_, parameters, ..)| argument_hint(&request.input, &parameters));
    match hint {
        Some(text) => format!("{reason}. {text}"),
        None => reason.to_owned(),
    }
}

/// Report the first unambiguous field problem. Leave cross-field constraints,
/// variant selection and domain-specific messages with the owning tool.
pub fn argument_hint(input: &Value, parameters: &Value) -> Option<String> {
    field(input, parameters, "").filter(|s| s.len() <= 1024)
}

fn field(value: &Value, spec: &Value, path: &str) -> Option<String> {
    let name = if path.is_empty() { "arguments" } else { path };
    // Schemars may express an optional field as a type plus null, or
    // leave a one-element array after removing null.
    let kind = match spec.get("type") {
        Some(Value::Array(types)) => {
            if value.is_null() && types.iter().any(|t| t == "null") { return None; }
            let mut candidates = types.iter().filter_map(Value::as_str).filter(|t| *t != "null");
            let first = candidates.next();
            if candidates.next().is_none() { first } else { None }
        }
        other => other.and_then(Value::as_str),
    };
    let mismatch = match kind {
        Some("object") => !value.is_object(),
        Some("array") => !value.is_array(),
        Some("integer") => !(value.is_u64() || value.is_i64()),
        Some("number") => !value.is_number(),
        Some("string") => !value.is_string(),
        Some("boolean") => !value.is_boolean(),
        _ => false,
    };
    if mismatch {
        return Some(format!("{name} must be of type {}.", kind?));
    }
    if spec.get("enum").and_then(Value::as_array).is_some_and(|choices| !choices.contains(value)) {
        return Some(format!("{name} must be one of the listed choices."));
    }
    if let Some(fields) = value.as_object() {
        let properties = spec.get("properties")?.as_object()?;
        let prefix = if path.is_empty() { String::new() } else { format!("{path}.") };
        if let Some(required) = spec.get("required").and_then(Value::as_array) {
            for key in required.iter().filter_map(Value::as_str) {
                if !fields.contains_key(key) {
                    return Some(format!("Missing required field {prefix}{key}."));
                }
            }
        }
        if spec.get("additionalProperties") == Some(&Value::Bool(false))
            && fields.keys().any(|k| !properties.contains_key(k))
        {
            // Unexpected keys may themselves contain arbitrary input.
            let names = properties.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
            return Some(if names.is_empty() {
                format!("{name} must be an empty object.")
            } else {
                format!("Unexpected field in {name}. Allowed fields are {names}.")
            });
        }
        for (key, child) in properties {
            if let Some(v) = fields.get(key) {
                if let Some(issue) = field(v, child, &format!("{prefix}{key}")) {
                    return Some(issue);
                }
            }
        }
    } else if let Some(items) = value.as_array() {
        if let Some(max) = spec.get("maxItems").and_then(Value::as_u64) {
            if items.len() as u64 > max { return Some(format!("{name} accepts at most {max} items.")); }
        }
        if let Some(min) = spec.get("minItems").and_then(Value::as_u64) {
            if (items.len() as u64) < min { return Some(format!("{name} needs at least {min} items.")); }
        }
        let item = spec.get("items")?;
        for (index, v) in items.iter().enumerate() {
            if let Some(issue) = field(v, item, &format!("{path}[{index}]")) { return Some(issue); }
        }
    } else if let Some(s) = value.as_str() {
        if let Some(max) = spec.get("x-max-utf8-bytes").and_then(Value::as_u64) {
            if s.len() as u64 > max { return Some(format!("{name} accepts at most {max} UTF-8 bytes.")); }
        }
        if s.is_empty() && spec.get("minLength").and_then(Value::as_u64).is_some_and(|n| n > 0) {
            return Some(format!("{name} must be nonempty."));
        }
    } else if let Some(n) = value.as_i64() {
        if let Some(min) = spec.get("minimum").and_then(Value::as_i64) {
            if n < min { return Some(format!("{name} must be at least {min}.")); }
        }
        if let Some(max) = spec.get("maximum").and_then(Value::as_i64) {
            if n > max { return Some(format!("{name} must be at most {max}.")); }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn optional_and_present_fields_follow_the_public_type() {
        let optional = json!({"type":["integer","null"]});
        assert_eq!(argument_hint(&Value::Null, &optional), None);
        assert!(argument_hint(&json!("private"), &optional).is_some());
        assert!(argument_hint(&Value::Null, &json!({"type":["integer"]})).is_some());
    }

    #[test]
    fn public_path_includes_the_item_and_never_echoes_user_text() {
        let spec = json!({"properties":{"items":{"items":{
            "properties":{"offset":{"type":"integer"}},"required":["offset"],"additionalProperties":false
        }}}});
        for (item, expected) in [
            (json!({}), "Missing required field items[1].offset."),
            (json!({"offset":"private"}), "items[1].offset must be of type integer."),
            (json!({"offset":2,"private":true}), "Unexpected field in items[1]. Allowed fields are offset."),
        ] {
            let input = json!({"items":[{"offset":1},item]});
            assert_eq!(argument_hint(&input, &spec).as_deref(), Some(expected));
        }
        assert_eq!(argument_hint(&json!({"items":[{"offset":1}]}), &spec), None);
    }
}
