//! Human-facing Goal authoring. TUI is a read-only consumer.
use std::io::{self, Write};
use mrc_wire_session::goal::{GoalDefinition, GoalResult, Location, Operation, Selector};
use crate::{contract::Request, error::{Error, Result}};
fn ask(label: &str, current: &str) -> Result<String> {
    let shown: String = current.chars().map(|c| if c.is_control() { '�' } else { c }).collect();
    write!(io::stdout().lock(), "{label} [{shown}]: ").and_then(|_| io::stdout().flush())
        .map_err(|_| Error::new("output_delivery_failed", "Goal prompt could not be delivered"))?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line).map_err(|e| Error::invalid(e.to_string()).native(e))? == 0 { return Err(Error::invalid("Goal editing cancelled")); }
    let text = line.trim_end_matches(['\r', '\n']);
    Ok(if text.is_empty() { current.into() } else if text == "-" { String::new() } else { text.into() })
}
fn execute(path: &str, operation: Operation) -> Result<serde_json::Value> {
    operation.validate()?;
    crate::storage::execute(Request { trace_id: uuid::Uuid::new_v4().to_string().parse().expect("UUID"), database_path: path.into(), operation, output_targets: vec![], result_delivery: Default::default() }, &|| false)
}
use crate::accounts::auth_accounts;
fn select_account(accounts: &[mrc_wire_provider::auth::AccountStatus], current: Option<&str>, reader: &mut impl io::BufRead, writer: &mut impl Write) -> Result<Option<String>> {
    writeln!(writer, "0. None (use Auth default when submitting)").map_err(|e| Error::invalid(e.to_string()).native(e))?;
    for (i, account) in accounts.iter().enumerate() {
        let label = account.name.as_deref().unwrap_or(&account.account_id);
        let shown: String = label.chars().map(|c| if c.is_control() { '�' } else { c }).collect();
        writeln!(writer, "{}. {} — {}", i + 1, shown, account.account_id).map_err(|e| Error::invalid(e.to_string()).native(e))?;
    }
    let selected = match current {
        None => 0,
        Some(id) => accounts.iter().position(|a| a.account_id == id).map(|i| i + 1)
            .ok_or_else(|| Error::invalid("Goal account is not listed by Auth"))?,
    };
    write!(writer, "Account number [{selected}]: ").and_then(|_| writer.flush()).map_err(|e| Error::invalid(e.to_string()).native(e))?;
    let mut line = String::new();
    if reader.read_line(&mut line).map_err(|e| Error::invalid(e.to_string()).native(e))? == 0 { return Err(Error::invalid("Account selection cancelled")); }
    let text = line.trim_end_matches(['\r', '\n']);
    let index = if text.is_empty() { selected } else { text.parse::<usize>().map_err(|_| Error::invalid("Select a listed account number"))? };
    if index == 0 { return Ok(None); }
    accounts.get(index - 1).map(|a| Some(a.account_id.clone())).ok_or_else(|| Error::invalid("Select a listed account number"))
}
fn delete(args: &[String]) -> Result<()> {
    use std::io::IsTerminal;
    let yes = args.len() == 3 && args[2] == "--yes";
    if args.len() != 2 && !yes || args[1] == "--yes" || args[1].starts_with("--") && args[1] != "--all" {
        return Err(Error::invalid("Usage: mrc-goal delete <name> [--yes] | mrc-goal delete --all [--yes]"));
    }
    if !yes && (!io::stdin().is_terminal() || !io::stdout().is_terminal()) {
        return Err(Error::invalid("Goal deletion requires terminal confirmation or --yes"));
    }
    let operation = if args[1] == "--all" {
        let path = std::env::current_dir().map_err(|e| Error::invalid(e.to_string()).native(e))?
            .into_os_string().into_string().map_err(|_| Error::invalid("Current directory must be UTF-8"))?;
        Operation::GoalDeleteDirectory { path }
    } else { Operation::GoalDelete { goal: Selector::Name { name: args[1].clone() } } };
    operation.validate()?;
    if !yes {
        let label = match &operation {
            Operation::GoalDeleteDirectory { path } => format!("Delete ALL goals associated with {path}, including their other locations? (y/N)"),
            _ => format!("Delete goal {}? (y/N)", args[1]),
        };
        if ask(&label, "N")? != "y" {
            writeln!(io::stdout().lock(), "Cancelled; nothing deleted.")
                .map_err(|error| Error::new("output_delivery_failed", "Cancellation report could not be delivered").native(error))?;
            return Ok(());
        }
    }
    let result = execute(&crate::configuration::database_path()?, operation)?;
    writeln!(io::stdout().lock(), "{result}")
        .map_err(|_| Error::new("output_delivery_failed", "Goal deletion result could not be delivered"))?;
    Ok(())
}
fn run(args: &[String]) -> Result<()> {
    if args[0] == "delete" { return delete(args); }
    use std::io::IsTerminal;
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() { return Err(Error::invalid("Goal authoring requires terminal stdin/stdout; use invoke for structured requests")); }
    if args[0] == "make" && args.len() != 1 || args[0] == "edit" && args.len() != 2 { return Err(Error::invalid("Usage: mrc-goal make | mrc-goal edit <name>")); }
    let path = crate::configuration::database_path()?;
    let mut goal = if args[0] == "edit" {
        let result: GoalResult = serde_json::from_value(execute(&path, Operation::GoalGet { goal: Selector::Name { name: args[1].clone() } })?).map_err(|e| Error::invalid(e.to_string()))?;
        Some(result.goal)
    } else { None };
    let mut definition = if let Some(goal) = &goal { goal.definition.clone() } else {
        GoalDefinition { name: String::new(), instructions: String::new(), runtime_ref: "default".into(), scope_id: uuid::Uuid::new_v4().to_string(), locations: vec![Location { host: crate::configuration::hostname()?, path: std::env::current_dir().map_err(|e| Error::invalid(e.to_string()).native(e))?.into_os_string().into_string().map_err(|_| Error::invalid("Current directory must be UTF-8"))? }], model: None, reasoning_effort: None, account: None, inline_tool_profiles: vec![], policies: vec![] }
    };
    writeln!(io::stdout().lock(), "Goal settings. Enter keeps the shown value; '-' clears an optional value.")
        .map_err(|error| Error::new("output_delivery_failed", "Goal instructions could not be delivered").native(error))?;
    definition.name = ask("Name (absolute internal path, e.g. /projects/mrc/development)", &definition.name)?;
    definition.instructions = ask("Goal instructions", &definition.instructions)?;
    definition.runtime_ref = ask("Runtime profile", &definition.runtime_ref)?;
    let pins = serde_json::to_string(&definition.policies).expect("policy pins serialize");
    let pins = ask("Policy pins (JSON array of {document_id, revision}; '-' clears)", &pins)?;
    definition.policies = if pins.is_empty() { vec![] } else {
        serde_json::from_str(&pins).map_err(|e| Error::invalid(format!("Invalid policy pins: {e}")))?
    };
    let model = ask("Model", definition.model.as_deref().unwrap_or(""))?;
    if model.is_empty() { return Err(Error::invalid("Set a model on the goal")); }
    definition.model = Some(model);
    let effort = definition.reasoning_effort.as_ref().map(|e| serde_json::to_value(e).expect("effort").as_str().expect("string").to_owned()).unwrap_or_default();
    let effort = ask("Reasoning effort (none/minimal/low/medium/high/xhigh/max)", &effort)?;
    definition.reasoning_effort = Some(serde_json::from_value(effort.into()).map_err(|_| Error::invalid("Select a reasoning effort"))?);
    definition.account = select_account(&auth_accounts(std::ffi::OsStr::new("mrc-auth"),&mrc_entry_config::ordinary().map_err(|e|Error::invalid(e.to_string()))?.auth().map_err(|e|Error::invalid(e.to_string()))?)?, definition.account.as_deref(), &mut io::stdin().lock(), &mut io::stdout().lock())?;
    definition.validate()?;
    if ask("Save? (y/N)", "N")? != "y" { writeln!(io::stdout().lock(), "Cancelled; nothing saved.").map_err(|error| Error::new("output_delivery_failed", "Cancellation report could not be delivered").native(error))?; return Ok(()); }
    let operation = if let Some(goal) = goal.take() { Operation::GoalUpdate { goal: Selector::Id { id: goal.id }, definition, expected_revision: Some(goal.revision) } } else {
        if let Some(parent) = std::path::Path::new(&path).parent() { std::fs::create_dir_all(parent).map_err(|e| Error::invalid(e.to_string()).native(e))?; }
        execute(&path, Operation::DatabaseInit { create_only: false })?;
        Operation::GoalCreate { definition }
    };
    let result = execute(&path, operation)?;
    writeln!(io::stdout().lock(), "{result}").map_err(|error| Error::new("output_delivery_failed", "Goal save result could not be delivered").native(error))?; Ok(())
}
pub fn serve(args: &[String]) -> i32 {
    match run(args) { Ok(()) => 0, Err(error) => crate::session::report_cli(error) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn fixture(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        (dir, path)
    }
    #[test]
    fn account_picker_lists_aliases_and_none_without_using_default() {
        let accounts = vec![serde_json::from_value(serde_json::json!({"account_id":"selected-account","name":"Work","client_id":"client","subject":"subject","email":null,"state":"authenticated","expires_at":null})).unwrap()];
        let mut output = Vec::new();
        assert_eq!(select_account(&accounts, None, &mut &b"\n"[..], &mut output).unwrap(), None);
        let shown = String::from_utf8(output).unwrap();
        assert!(shown.contains("0. None"));
        assert!(shown.contains("1. Work — selected-account"));
        assert_eq!(select_account(&accounts, None, &mut &b"1\n"[..], &mut Vec::new()).unwrap().as_deref(), Some("selected-account"));
        assert_eq!(select_account(&accounts, Some("selected-account"), &mut &b"0\n"[..], &mut Vec::new()).unwrap(), None);
        assert_eq!(select_account(&accounts, Some("selected-account"), &mut &b"\n"[..], &mut Vec::new()).unwrap().as_deref(), Some("selected-account"));
        assert_eq!(select_account(&[], None, &mut &b"\n"[..], &mut Vec::new()).unwrap(), None);
        for input in ["2\n", "-1\n", "invalid\n", ""] {
            assert!(select_account(&accounts, None, &mut input.as_bytes(), &mut Vec::new()).is_err());
        }
    }
    #[test]
    fn accounts_are_queried_through_auth_protocol() {
        for accounts in ["[]", r#"[{"account_id":"selected-account","name":"Work","client_id":"client","subject":"subject","email":null,"state":"authenticated","expires_at":null}]"#] {
            let (dir, path) = fixture(&format!(r#"
[ "$1" = invoke ] || exit 2
IFS= read -r request
printf '%s' "$request" > "$(dirname "$0")/request"
trace=$(printf '%s' "$request" | sed 's/.*"trace_id":"\([^"]*\)".*/\1/')
id=$(printf '%s' "$request" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
printf '{{"protocol":"mrc-component","version":1,"trace_id":"%s","request_id":"%s","result":{{"accounts":{accounts}}}}}\n' "$trace" "$id"
"#));
            let result = auth_accounts(path.as_os_str(),path.parent().unwrap()).unwrap();
            let request: mrc_wire_provider::auth::Request = mrc_discovery_protocol::codec::decode(&std::fs::read(dir.path().join("request")).unwrap(), mrc_wire_provider::auth::MAX_REQUEST_BYTES).unwrap();
            assert_eq!(request.operation().unwrap(), mrc_wire_provider::auth::Operation::Status);
            assert_eq!(result.len(), if accounts == "[]" { 0 } else { 1 });
            drop(dir);
        }
    }
    #[test]
    fn auth_failure_and_invalid_product_are_not_account_lists() {
        for body in ["exit 1", "cat >/dev/null; printf 'broken\\n'", "cat >/dev/null; printf '{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"result\":{\"default_account\":null}}\\n'"] {
            let (_dir, path) = fixture(body);
            assert!(auth_accounts(path.as_os_str(),path.parent().unwrap()).is_err());
        }
    }
}
