//! Resolve local schema selections at the CLI boundary. Downstream receives data only.
use protocol::interfaces::turn::OutputFormat;
use presentation_config::Error;
use std::path::{Path, PathBuf};

/// A bare name selects <config>/schemas/<name>.schema.json; other selections are paths.
/// Reading JSON is not schema validation: schema contents pass through unchanged.
pub fn load(selection: &str, config_directory: Option<&Path>) -> Result<OutputFormat, Error> {
    let (path, name) = resolve(selection, config_directory).map_err(|message|Error::validation(None,message))?;
    let bytes = std::fs::read(&path).map_err(|error| Error::native(Some(&path),error))?;
    let schema = serde_json::from_slice(&bytes)
        .map_err(|error| Error::native(Some(&path),error))?;
    Ok(OutputFormat::JsonSchema { name, schema, strict: true })
}

fn resolve(selection: &str, config_directory: Option<&Path>) -> Result<(PathBuf, String), String> {
    let path = Path::new(selection);
    if !selection.is_empty() && path.components().count() == 1 && path.extension().is_none() {
        let directory = config_directory.ok_or("cannot resolve schema name: user config directory unavailable")?;
        return Ok((directory.join("schemas").join(format!("{selection}.schema.json")), selection.into()));
    }
    let name = path.file_name().and_then(|name| name.to_str())
        .ok_or("schema selection must name a file")?;
    let name = name.strip_suffix(".schema.json").or_else(|| name.strip_suffix(".json")).unwrap_or(name);
    Ok((path.into(), name.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn named_schema_sends_contents_not_the_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("schemas")).unwrap();
        let schema = json!({"type":"object","properties":{"answer":{"type":"string"}},"required":["answer"],"additionalProperties":false});
        std::fs::write(dir.path().join("schemas/answer.schema.json"), schema.to_string()).unwrap();
        let value = serde_json::to_value(load("answer", Some(dir.path())).unwrap()).unwrap();
        assert_eq!(value, json!({"type":"json_schema","name":"answer","schema":schema,"strict":true}));
    }

    #[test]
    fn explicit_path_needs_no_config_directory_and_does_not_validate_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("custom.schema.json");
        // Deliberately not a valid JSON Schema: no capability or schema checks here.
        std::fs::write(&path, r#"{"type":"not-a-schema-type","provider_extension":17}"#).unwrap();
        let value = serde_json::to_value(load(path.to_str().unwrap(), None).unwrap()).unwrap();
        assert_eq!(value["name"], "custom");
        assert_eq!(value["schema"]["provider_extension"], 17);
    }

    #[test]
    fn file_and_json_errors_identify_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.json");
        assert!(load(path.to_str().unwrap(), None).unwrap_err().to_string().contains("broken.json"));
        std::fs::write(&path, "not JSON").unwrap();
        assert!(load(path.to_str().unwrap(), None).unwrap_err().to_string().contains("broken.json"));
    }
}
