//! Match Context references to the selected State tool family before Run takes ownership.
use crate::adapter::Failure;
use mrc_wire_context::context;
use mrc_wire_session::submit as api;
use mrc_wire_provider::turn;
use serde_json::json;

pub(super) fn select(
    runtime: &api::RuntimeDefinition,
    ctx: &api::ContextSelection,
    tools: &api::ToolDefinition,
    scope: &str,
) -> Result<Option<(context::WindowRequest, std::path::PathBuf)>, Failure> {
    let context::HistoryPolicy::Windowed { recent, notes } = ctx.history else {
        return Ok(None);
    };
    let state = &ctx.config.state;
    if runtime
        .execution
        .tool_less_targets
        .iter()
        .any(|t| t == "state")
    {
        return Err(Failure::invalid(
            "history_projection",
            "tool_less_targets",
            "Windowed interaction history requires model access to State",
        ));
    }

    let error = |reason| Failure::invalid("history_projection", "runtime.context.history", reason);
    let state_ssh: Vec<_> = ctx
        .endpoint
        .ssh
        .iter()
        .chain(state.endpoint.ssh.iter())
        .collect();
    let (name, binary) = if let Some(reader) = &tools.history_reader {
        if reader.scope_id.as_deref().is_some_and(|s| s != scope)
            || reader.database_path != state.config.database_path
            || !reader.state_ssh.iter().eq(state_ssh.iter().copied())
        {
            return Err(error(
                "History reader authority, scope or database differs from Context State",
            ));
        }
        if reader
            .binary
            .file_name()
            .is_some_and(|n| n == "mrc-tool-state")
        {
            let configured = reader
                .binary
                .to_str()
                .and_then(|key| tools.tool_config.get(key));
            if !configured.is_some_and(|cfg| {
                cfg["state"]["database_path"].as_str() == Some(&reader.database_path)
            }) || !runtime.execution.runtime.gate_sockets.contains_key("state")
            {
                return Err(error(
                    "Declared State reader differs from its tool configuration or lacks a State route",
                ));
            }
        }
        (reader.name.clone(), reader.binary.clone())
    } else {
        if !state_ssh.is_empty()
            || runtime.run_endpoint.ssh.is_some()
            || runtime.execution.execute_endpoint.ssh.is_some()
        {
            return Err(error(
                "Select a history_reader declaring the remote State authority; a database path alone is ambiguous across hosts",
            ));
        }
        let mut matching = tools.tool_binaries.iter().filter(|p| {
            p.file_name().is_some_and(|n| n == "mrc-tool-state")
                && p.to_str()
                    .and_then(|k| tools.tool_config.get(k))
                    .is_some_and(|c| {
                        c["state"]["database_path"].as_str() == Some(&state.config.database_path)
                    })
        });
        let binary=matching.next().filter(|p|p.is_absolute()).ok_or_else(||error("Windowed history requires mrc-tool-state configured for the Context database or a scope-bound history_reader"))?;
        if matching.next().is_some()
            || !runtime.execution.runtime.gate_sockets.contains_key("state")
        {
            return Err(error(
                "Select one State tool family with a State gate route",
            ));
        }
        ("state_interaction_get".into(), binary.clone())
    };
    Ok(Some((
        context::WindowRequest {
            recent,
            notes,
            reader: name,
        },
        binary,
    )))
}

pub(super) fn note_format(settings: &mut turn::Settings) -> Result<(), Failure> {
    let description = "Write a nonempty note. Summarize the user's request and the confirmed outcome or open question for future history lookup. A paragraph is fine.";
    match &mut settings.output_format {
        Some(turn::OutputFormat::Text) => {
            return Err(Failure::invalid(
                "history_projection",
                "output_format",
                "Windowed history needs a structured answer. Select an answer schema with history_note or omit the explicit text format",
            ));
        }
        None => {
            settings.output_format = Some(turn::OutputFormat::JsonSchema {
                name: "interaction_answer".into(),
                strict: true,
                schema: json!({
                 "type":"object","properties":{"answer":{"type":"string","title":"Answer"},"history_note":{"type":"string","title":"History note","description":description}},
                 "required":["answer","history_note"],"additionalProperties":false
                }),
            });
        }
        Some(turn::OutputFormat::JsonSchema { schema, .. }) => {
            if schema["properties"]["history_note"]["type"] != "string"
                || !schema["required"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|k| k == "history_note"))
            {
                return Err(Failure::invalid(
                    "history_projection",
                    "output_format.schema",
                    "Windowed history needs a required string property history_note in the selected custom answer schema",
                ));
            }
            let field = &mut schema["properties"]["history_note"];
            let existing = field["description"].as_str().unwrap_or("").trim();
            if existing.is_empty() {
                field["description"] = json!(description);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_note_description_is_supplied_once_or_kept_exactly() {
        let mut settings:turn::Settings=serde_json::from_value(json!({
            "model":"fixture","instructions":"","reasoning_effort":"none",
            "reasoning_summary":"none","reasoning_context":"current_turn"
        })).unwrap();
        assert!(note_format(&mut settings).is_ok());
        let Some(turn::OutputFormat::JsonSchema{schema,..})=&mut settings.output_format else {panic!()};
        let field=&mut schema["properties"]["history_note"];
        assert!(!field["description"].as_str().unwrap().is_empty());
        field["description"]=json!("Operator description");
        assert!(note_format(&mut settings).is_ok());
        assert!(note_format(&mut settings).is_ok());
        let Some(turn::OutputFormat::JsonSchema{schema,..})=&settings.output_format else {panic!()};
        assert_eq!(schema["properties"]["history_note"]["description"],"Operator description");
    }
}
