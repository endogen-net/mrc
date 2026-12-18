//! The executable input boundary: one contract validates, then wire values normalize.
use crate::{
    contract::{Failure, Request, Settings, ToolDefinition, WireEntry},
    credentials::{Credentials, NormalizeCredentials},
    definitions::{self, Constraint, Field, Rule},
};
use serde_json::{Value, json};

pub struct Input {
    pub output_mode: mrc_wire_provider::turn::OutputMode,
    pub trace_id: protocol::correlation::TraceId,
    pub credentials: Credentials,
    pub credential_source: Option<mrc_wire_provider::auth::CredentialSource>,
    pub request: Request,
    pub request_timeout_seconds: u64,
    pub compact_threshold: usize,
    pub request_id: Option<String>,
    pub output_targets:Vec<protocol::output::Target>,
    pub result_delivery:protocol::output::ResultDelivery,
    pub response_url: Option<String>,
}
fn valid_id(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 256)
}
fn request_id() -> Rule {
    Rule::string(1, "Caller correlation ID; 1..=256 UTF-8 bytes.", false).constrained(
        Constraint::Owned {
            metadata: json!({"id":"request-id-bytes","max_bytes":256}),
            check: valid_id,
            error: "input_invalid",
        },
    )
}

pub fn configuration() -> Rule {
    Rule::object(
        vec![
            Field::defaulted("output_mode", Rule::enumeration(vec!["single", "stream"], "Single terminal product, or newline text updates followed by the same terminal product."), json!("single")),
            Field::optional("response_url",Rule::string(1,"Explicit Responses endpoint; omission selects the documented OpenAI endpoint, never a retry/fallback.",true).constrained(Constraint::Owned {
                metadata:json!({"id":"responses-url","description":"Absolute http/https URL without userinfo or fragment; caller explicitly owns endpoint trust"}),
                check:|v|v.as_str().is_some_and(|s|reqwest::Url::parse(s).is_ok_and(|u|matches!(u.scheme(),"http"|"https")&&u.host_str().is_some()&&u.username().is_empty()&&u.password().is_none()&&u.fragment().is_none())),error:"input_invalid",
            })),
            Field::defaulted(
                "compact_threshold",
                Rule::integer(mrc_wire_provider::turn::MIN_COMPACT_THRESHOLD as u64, usize::MAX as u64,
                    "Provider input-token threshold for automatic Responses compaction.", false),
                json!(mrc_wire_provider::turn::default_compact_threshold()),
            ),
            Field::required("credentials", definitions::credentials()),
            Field::optional("credential_source", Rule::credential_source()),
            Field::required("settings", definitions::settings()),
            Field::defaulted(
                "request_timeout_seconds",
                definitions::timeout(),
                json!(definitions::REQUEST_TIMEOUT_SECONDS),
            ),
        ],
        false,
        "Transient credentials with an optional exact Auth renewal route; no ambient configuration.",
        true,
    )
}
fn valid_tool_choice_references(value: &Value) -> bool {
    let settings = serde_json::from_value::<Settings>(value["config"]["settings"].clone());
    let tools = serde_json::from_value::<Vec<ToolDefinition>>(value["input"]["tools"].clone());
    match (settings, tools) {
        (Ok(settings), Ok(tools)) => {
            protocol::validation::Validate::validate(&settings).is_ok()
                && mrc_wire_provider::turn::validate_tool_selection(settings.tool_choice.as_ref(), &tools).is_ok()
        }
        _ => false,
    }
}
pub fn definition() -> Rule {
    Rule::object(vec![
        Field::required("protocol", Rule::constant(json!("mrc-component"), "Component protocol.")),
        Field::required("version", Rule::constant(json!(1), "Protocol version.")),
        Field::required("trace_id", Rule::string(36, "Activity UUID.", false).constrained(Constraint::Owned {
            metadata: protocol::correlation::schema(),
            check: |v| v.as_str().is_some_and(|s| protocol::correlation::TraceId::parse(s).is_ok()),
            error: "input_invalid",
        })),
        Field::required("operation", Rule::constant(json!("turn"), "One prepared authenticated model turn.")),
        Field::required("input", Rule::object(vec![
            Field::optional("origin", Rule::object(vec![
                Field::required("initial_entries", Rule::integer(0, u64::MAX, "Number of initial context entries.", false)),
                Field::required("invocation", Rule::integer(1, u64::MAX, "Run model-invocation number.", false)),
            ], false, "Explicit input origin for measurement only; not sent to provider.", false)),
            Field::required("context", definitions::context()),
            Field::defaulted("tools", definitions::tools(), json!([])),
        ], false, "Prepared conversation and tool definitions. No execution or context assembly.", true)),
        Field::required("config", configuration()),
        Field::optional("request_id", request_id()),
        Field::defaulted("output_targets",Rule::outputs(),json!([])),
        Field::defaulted("result_delivery",Rule::enumeration(vec!["stdout","targets"],"Result transport."),json!("stdout")),
    ], false, "One bounded newline-terminated request on invoke. Validation precedes all adapter effects.", false)
        .constrained(Constraint::Owned {
            metadata: json!({"id":"tool-choice-references","description":"Specific and allowed function choices reference input.tools; allowed names are unique."}),
            check: valid_tool_choice_references,
            error: "input_invalid",
        })
}
#[derive(Debug)]
pub struct Rejected {
    pub trace_id: Option<protocol::correlation::TraceId>,
    pub failure: Failure,
    pub request_id: Option<String>,
}
pub fn decode(bytes: &[u8]) -> Result<Input, Rejected> {
    let mut value: Value = protocol::codec::decode_value_detailed(bytes, bytes.len()).map_err(|error| Rejected {
        failure: {let mut failure=Failure::new("input_invalid");failure.facts.insert("validation".into(),error.location());failure.facts.insert("source_exclusion".into(),json!("credential-bearing input"));failure},
        request_id: None, trace_id: None,
    })?;
    definition()
        .validate(&mut value)
        .map_err(|failure| Rejected {
            failure,
            request_id:None, trace_id:None,
        })?;
    // Decode the shared invocation shape after component endpoint/replay checks.
    let wire: mrc_wire_provider::turn::Request = serde_json::from_value(value)
        .map_err(|_| Rejected { failure: Failure::new("input_invalid"), request_id: None, trace_id:None })?;
    protocol::validation::Validate::validate(&wire)
        .map_err(|_| Rejected { failure: Failure::new("input_invalid"), trace_id:None,request_id:None })?;
    let wire = wire.0;
    Ok(Input { output_mode: wire.config.output_mode, trace_id: wire.trace_id,
        credentials: wire.config.credentials.normalize(),
        credential_source: wire.config.credential_source,
        request: Request {
            origin: wire.input.origin,
            context: wire
                .input
                .context
                .into_iter()
                .map(|entry| crate::contract::normalize_entry(match entry {
                    mrc_wire_provider::turn::Entry::Message { message } => WireEntry::Message { message },
                    mrc_wire_provider::turn::Entry::ToolResult { id, output } => WireEntry::ToolResult { id, output },
                    mrc_wire_provider::turn::Entry::Continuation { continuation } => WireEntry::Continuation {
                        continuation: serde_json::from_value(continuation).expect("validated provider replay"),
                    },
                }))
                .collect(),
            tools: wire.input.tools,
            settings: wire.config.settings,
        },
        request_timeout_seconds: wire.config.request_timeout_seconds,
        compact_threshold: wire.config.compact_threshold,
        request_id: wire.request_id,
        output_targets:wire.output_targets,result_delivery:wire.result_delivery,
        response_url: wire.config.response_url,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_compaction_has_a_validated_token_threshold() {
        let mut invocation = value();
        let parse = |v:&Value| decode(&serde_json::to_vec(v).unwrap());
        assert_eq!(parse(&invocation).unwrap().compact_threshold, 100_000);
        invocation["config"]["compact_threshold"] = json!(1_000);
        assert_eq!(parse(&invocation).unwrap().compact_threshold, 1_000);
        for bad in [json!(999), json!(0), json!(-10), json!(null), json!("100000")] {
            invocation["config"]["compact_threshold"] = bad;
            assert!(parse(&invocation).is_err());
        }
    }

    fn value() -> Value {
        json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"turn","input":{"context":[{"type":"message","message":{"role":"user","content":"hello"}}]},"config":{"credentials":{"access_token":"fixture","expires_at":u64::MAX},"settings":{"model":"fixture","instructions":"","reasoning_effort":"low","reasoning_summary":"none","reasoning_context":"current_turn"}}})
    }
    #[test]
    fn explicit_credential_source_decodes_without_entering_prepared_request() {
        use protocol::validation::Validate;
        let mut v=value();
        v["config"]["credential_source"]=json!({"directory":"/tmp/auth","account_id":"selected-account","endpoint":{"command":"/usr/bin/python3","args":["/tmp/auth.py"]}});
        definition().validate(&mut v).unwrap();
        let wire:mrc_wire_provider::turn::Request=serde_json::from_value(v.clone()).unwrap();
        wire.validate().unwrap();
        let decoded=decode(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(decoded.credential_source.is_some());
        assert!(!serde_json::to_string(&decoded.request).unwrap().contains("selected-account"));
    }
    #[test]
    fn output_modes_default_and_reject_invalid_selections() {
        let base = value();
        assert_eq!(decode(&serde_json::to_vec(&base).unwrap()).unwrap().output_mode, mrc_wire_provider::turn::OutputMode::Single);
        let mut stream = base.clone(); stream["config"]["output_mode"] = json!("stream");
        assert_eq!(decode(&serde_json::to_vec(&stream).unwrap()).unwrap().output_mode, mrc_wire_provider::turn::OutputMode::Stream);
        for invalid in [Value::Null, json!(true), json!("auto")] {
            let mut bad = base.clone(); bad["config"]["output_mode"] = invalid;
            assert!(decode(&serde_json::to_vec(&bad).unwrap()).is_err());
        }
    }
    #[test]
    fn output_format_is_advertised_and_decoded_without_changing_schema() {
        let schema = json!({"type":"object","properties":{"answer":{"type":"string"}},"required":["answer"],"additionalProperties":false});
        for format in [
            json!({"type":"text"}),
            json!({"type":"json_schema","name":"answer","schema":schema,"strict":true}),
            json!({"type":"json_schema","name":"answer","schema":schema,"strict":false}),
        ] {
            let mut request = value();
            request["config"]["settings"]["output_format"] = format.clone();
            let decoded = decode(&serde_json::to_vec(&request).unwrap()).unwrap();
            assert_eq!(serde_json::to_value(decoded.request.settings).unwrap()["output_format"], format);
        }
        let advertised = definition().schema();
        let format = &advertised["properties"]["config"]["properties"]["settings"]["properties"]["output_format"];
        assert!(format.to_string().contains("json_schema"));
        for invalid in [
            Value::Null,
            json!({"type":"json_schema","name":"answer","schema":schema}),
            json!({"type":"json_schema","name":"answer","schema":schema,"strict":"true"}),
            json!({"type":"text","extra":true}),
        ] {
            let mut request = value();
            request["config"]["settings"]["output_format"] = invalid;
            assert!(decode(&serde_json::to_vec(&request).unwrap()).is_err());
        }
    }
    #[test]
    fn duplicate_request_keys_reject_before_normalization() {
        let valid = serde_json::to_string(&value()).unwrap();
        for duplicate in [
            valid.replacen("{", "{\"protocol\":\"unsupported\",", 1),
            valid.replace("\"model\":\"fixture\"", "\"model\":\"other\",\"model\":\"fixture\""),
            valid.replace("\"content\":\"hello\"", "\"content\":\"first\",\"content\":\"hello\""),
        ] {
            let rejected = decode(duplicate.as_bytes()).err().expect("duplicate rejected");
            assert_eq!(rejected.failure.code, "input_invalid");
            assert!(rejected.request_id.is_none());
        }
    }
    #[test]
    fn tool_selection_validates_shapes_and_references_before_effects() {
        let mut v = value();
        v["input"]["tools"] = json!([
            {"name":"read_file","description":"Read","parameters":{"type":"object"}},
            {"name":"grep","description":"Search","parameters":{"type":"object"}}
        ]);
        for choice in [
            json!("auto"), json!("none"), json!("required"),
            json!({"function":"read_file"}),
            json!({"allowed":{"mode":"auto","tools":["read_file","grep"]}}),
            json!({"allowed":{"mode":"required","tools":["grep"]}}),
        ] {
            v["config"]["settings"]["tool_choice"] = choice.clone();
            let typed = decode(&serde_json::to_vec(&v).unwrap()).unwrap();
            assert_eq!(serde_json::to_value(typed.request.settings).unwrap()["tool_choice"], choice);
        }
        for choice in [
            json!({"function":"missing"}), json!({"function":""}),
            json!({"function":"read_file","extra":true}),
            json!({"function":"read_file","allowed":{"mode":"auto","tools":["grep"]}}),
            json!({"allowed":{"mode":"none","tools":["read_file"]}}),
            json!({"allowed":{"mode":"auto","tools":[]}}),
            json!({"allowed":{"mode":"auto","tools":["missing"]}}),
            json!({"allowed":{"mode":"auto","tools":["grep","grep"]}}),
            json!({"allowed":{"tools":["grep"]}}),
            json!({"allowed":{"mode":"auto","tools":["grep"],"extra":true}}),
            json!({"type":"function","name":"read_file"}),
        ] {
            v["config"]["settings"]["tool_choice"] = choice.clone();
            assert!(decode(&serde_json::to_vec(&v).unwrap()).is_err(), "{choice}");
        }
        v["input"]["tools"] = json!([]);
        v["config"]["settings"]["tool_choice"] = json!({"function":"read_file"});
        assert!(decode(&serde_json::to_vec(&v).unwrap()).is_err());
    }
    #[test]
    fn reasoning_choices_are_explicit_and_optional_mode_is_not_defaulted() {
        for context in ["current_turn", "all_turns"] {
            for mode in [None, Some("standard"), Some("pro")] {
                let mut v = value();
                v["config"]["settings"]["reasoning_context"] = json!(context);
                if let Some(mode) = mode {
                    v["config"]["settings"]["reasoning_mode"] = json!(mode);
                }
                let typed = decode(&serde_json::to_vec(&v).unwrap()).unwrap();
                let mut expected = v["config"]["settings"].clone();
                expected["parallel_tool_calls"] = json!(true);
                assert_eq!(serde_json::to_value(typed.request.settings).unwrap(), expected);
            }
        }
    }
    #[test]
    fn authoritative_definition_defaults_and_normalization_agree() {
        let mut v = value();
        definition().validate(&mut v).unwrap();
        let typed = decode(&serde_json::to_vec(&value()).unwrap()).unwrap();
        assert_eq!(
            typed.request_timeout_seconds,
            definitions::REQUEST_TIMEOUT_SECONDS
        );
        assert!(typed.request.tools.is_empty());
        assert_eq!(typed.request.settings.instructions, "");
        assert!(typed.output_targets.is_empty());
        let mut config_schema = configuration().schema();
        let definitions = config_schema.as_object_mut().unwrap().remove("$defs");
        assert_eq!(definition().schema()["properties"]["config"], config_schema);
        if let Some(definitions)=definitions {assert_eq!(definition().schema()["$defs"],definitions);}
        for (field, invalid) in [
            ("protocol", json!("wrong")),
            ("operation", json!("models")),
            ("request_id", json!("é".repeat(129))),
            ("observation", Value::Null),
        ] {
            let mut v = value();
            v[field] = invalid;
            assert!(decode(&serde_json::to_vec(&v).unwrap()).is_err());
        }
        assert!(decode(br#"{"version":1,"credentials":{},"request":{}}"#).is_err());
        for timeout in [3601] {
            let mut v = value();
            v["config"]["request_timeout_seconds"] = json!(timeout);
            assert!(decode(&serde_json::to_vec(&v).unwrap()).is_err());
        }
        for observation in [
            Value::Null,
            json!({"socket_path":"relative"}),
            json!({"socket_path":""}),
            json!({"socket_path":"/bad\0path"}),
        ] {
            let mut v = value();
            v["observation"] = observation;
            assert!(decode(&serde_json::to_vec(&v).unwrap()).is_err());
        }
    }
    #[test]
    fn provider_specific_selection_is_rejected() {
        let mut v=value();v["config"]["observations"]=json!({});
        assert!(decode(&serde_json::to_vec(&v).unwrap()).is_err());
    }
    #[test]
    fn context_replaces_history_and_extended_efforts_are_accepted() {
        let mut v = value();
        for effort in ["max","ultra"] {
            v["config"]["settings"]["reasoning_effort"] = json!(effort);
            assert!(decode(&serde_json::to_vec(&v).unwrap()).is_ok());
        }
        let context = v["input"].as_object_mut().unwrap().remove("context").unwrap();
        v["input"]["history"] = context;
        assert_eq!(decode(&serde_json::to_vec(&v).unwrap()).err().unwrap().failure.code, "input_invalid");
    }
    #[test]
    fn required_values_are_never_invented() {
        for (parent, name) in [
            ("", "protocol"),
            ("", "version"),
            ("", "operation"),
            ("", "input"),
            ("", "config"),
            ("input", "context"),
            ("config", "credentials"),
            ("config", "settings"),
            ("config/settings", "model"),
            ("config/credentials", "access_token"),
            ("config/credentials", "expires_at"),
        ] {
            let mut v = value();
            let object = if parent.is_empty() {
                &mut v
            } else {
                v.pointer_mut(&format!("/{parent}")).unwrap()
            };
            object.as_object_mut().unwrap().remove(name);
            assert!(
                decode(&serde_json::to_vec(&v).unwrap()).is_err(),
                "missing {parent}/{name}"
            );
        }
    }
    #[test]
    fn prepared_values_normalize_without_losing_opaque_data() {
        let mut v = value();
        let replay = json!({"version":1,"provider":"openai_responses","output":[
            {"type":"reasoning","encrypted_content":"opaque","extra":{"keep":true}},
            {"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"answer"}]}
        ]});
        v["input"]["context"].as_array_mut().unwrap().extend([
            json!({"type":"continuation","continuation":replay}),
            json!({"type":"tool_result","id":"call","output":null}),
        ]);
        v["config"]["settings"]["instructions"] = json!("");
        v["config"]["settings"]["reasoning_effort"] = json!("high");
        let normalized = decode(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&normalized.request.context).unwrap(),
            v["input"]["context"]
        );
        assert_eq!(
            normalized.request.settings.instructions,
            ""
        );
        assert!(matches!(
            normalized.request.settings.reasoning_effort,
            crate::contract::Effort::High
        ));
    }
}
