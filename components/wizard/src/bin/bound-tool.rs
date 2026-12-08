use anyhow::{Context, Result};
use mrc_wizard::load;
use serde_json::Value;
use std::{
    env,
    io::{self, Seek, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn run() -> Result<()> {
    let mut sidecar = env::args_os().next().context("missing binding path")?;
    sidecar.push(".json");
    let binding = load(&PathBuf::from(sidecar))?;
    let owner = Path::new(binding["binary"].as_str().context("missing owner")?);
    let prefix = binding["prefix"].as_str().context("missing prefix")?;
    let ops = binding["operations"]
        .as_object()
        .context("missing operations")?;
    let mut req: Value = serde_json::from_reader(io::stdin().lock())?;
    let op = req["operation"].as_str().context("missing operation")?;
    let describe = op == "describe_tools";
    if !describe {
        let name = op
            .strip_prefix(prefix)
            .context("unbound operation")?
            .to_owned();
        let fixed = ops
            .get(&name)
            .and_then(Value::as_object)
            .context("unbound operation")?;
        req["operation"] = name.into();
        req["input"]
            .as_object_mut()
            .context("invalid input")?
            .extend(fixed.clone());
        req["config"] = binding["config"].clone();
    }
    let mut input = tempfile::tempfile()?;
    serde_json::to_writer(&input, &req)?;
    input.write_all(b"\n")?;
    input.rewind()?;
    let mut cmd = Command::new(owner);
    cmd.arg("invoke").stdin(input);
    if !describe {
        return Err(cmd.exec().into());
    }
    let out = cmd.stderr(Stdio::inherit()).output()?;
    if !out.status.success() {
        std::process::exit(out.status.code().unwrap_or(1))
    }
    let mut reply: Value = serde_json::from_slice(&out.stdout)?;
    let tools = reply["result"]["tools"]
        .as_array_mut()
        .context("invalid descriptions")?;
    tools.retain_mut(|d| {
        let name = d["name"].as_str().unwrap_or("").to_owned();
        let Some(fields) = ops.get(&name).and_then(Value::as_object) else {
            return false;
        };
        d["name"] = format!("{prefix}{name}").into();
        d["description"] = format!(
            "{} {}",
            binding["description"].as_str().unwrap_or(""),
            d["description"].as_str().unwrap_or("")
        )
        .into();
        for k in [
            "runtime_target",
            "host_session_config",
            "working_directory_config",
        ] {
            d.as_object_mut().unwrap().remove(k);
        }
        if let Some(schema) = d.get_mut("parameters") {
            if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
                properties.retain(|key, _| !fields.contains_key(key));
            }
            if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
                required.retain(|key| !fields.contains_key(key.as_str().unwrap_or("")));
            }
        }
        true
    });
    println!("{}", serde_json::to_string(&reply)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("bound-tool: {e:#}");
        std::process::exit(1)
    }
}
