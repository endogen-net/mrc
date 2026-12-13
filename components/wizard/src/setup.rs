use super::*;
use crate::{exchange, frame, product, reports};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Fixed built-in definition; user overrides are loaded separately.
const BUNDLED_PROFILE: &str = r###"{
  "auth_endpoint": {
    "command": "${auth}",
    "args": [
      "invoke"
    ]
  },
  "account": "${account}",
  "run_endpoint": {
    "command": "${bin}/mrc-run",
    "args": [
      "invoke"
    ]
  },
  "execution": {
    "artifact": {
      "binary": "${bin}/mrc-artifact",
      "store_root": {"resource": "artifact.store_root"}
    },
    "tool_call_bytes": 65536,
    "tool_interaction_window": 128,
    "tool_result_bytes": 98304,
    "assistant_message_window": 32,
    "reasoning_summary_window": 32,
    "encrypted_reasoning_window": 32,
    "settings": {
      "model": "gpt-6.2-sol",
      "instructions": "",
      "reasoning_effort": "medium",
      "reasoning_summary": "detailed",
      "reasoning_context": "all_turns"
    },
    "turn_endpoint": {
      "command": "${bin}/mrc-turn",
      "args": [
        "invoke"
      ]
    },
    "execute_endpoint": {
      "command": "${bin}/mrc-execute",
      "args": [
        "invoke"
      ]
    },
    "runtime": {
      "gate_sockets": {}
    },
    "request_timeout_seconds": 0,
    "tool_timeout_seconds": 0
  },
  "launch_cwd": "${cwd}",
  "recording": {
    "state_endpoint": {
      "command": "${bin}/mrc-state",
      "args": [
        "invoke"
      ]
    },
    "database_path": "${history}",
    "timeout_seconds": 30
  },
  "context": {
    "endpoint": {
      "command": "${bin}/mrc-context",
      "args": [
        "invoke"
      ]
    },
    "policies": [],
    "config": {
      "state": {
        "endpoint": {
          "command": "${bin}/mrc-state",
          "args": [
            "invoke"
          ]
        },
        "config": {
          "database_path": "${history}"
        }
      },
      "replay_format": "openai_responses_v1",
      "budget_bytes": 8388608,
      "max_source_bytes": 33554432,
      "history_page_size": 100,
      "max_history_interactions": 10000
    }
  }
}
"###;

#[derive(Debug)]
pub(super) struct SignInDeferred;
impl std::fmt::Display for SignInDeferred {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("Sign-in deferred") }
}
impl std::error::Error for SignInDeferred {}

pub fn account(bin: &Path, dir: &Path, setup: bool, title: &str) -> Result<String> {
    let config = json!({"directory":dir});
    let call = |op, input| invoke(bin, op, input, &config);
    let known = call("status", json!({}))?;
    let accounts = known["accounts"]
        .as_array()
        .context("invalid account list")?;
    let default = call("default_get", json!({}))?["default_account"].clone();
    let usable = accounts
        .iter()
        .filter(|a| {
            a["method"].as_str().unwrap_or("dynamic") == "dynamic"
                && matches!(
                    a["state"].as_str(),
                    Some("authenticated" | "refresh_required")
                )
        })
        .collect::<Vec<_>>();
    let mut selected = None;
    if !setup && usable.iter().any(|a| a["account_id"] == default) {
        selected = default.as_str()
    } else if usable.len() == 1 {
        let id = usable[0]["account_id"]
            .as_str()
            .context("missing account ID")?;
        if !setup || confirm(&format!("Use saved {title} account {id}?"), true)? {
            selected = Some(id)
        }
    } else if !usable.is_empty() {
        for (i, a) in usable.iter().enumerate() {
            let label = ["name", "email", "account_id"]
                .iter()
                .find_map(|k| a[*k].as_str().filter(|s| !s.is_empty()))
                .context("missing account ID")?;
            println!(
                "{}. {}{}",
                i + 1,
                label,
                if a["account_id"] == default {
                    " (default)"
                } else {
                    ""
                }
            );
        }
        println!("N. Sign in with a new account");
        loop {
            let s = prompt(&format!("Choose a {title} account: "))?;
            if s == "n" {
                break;
            }
            if s.is_empty() && usable.iter().any(|a| a["account_id"] == default) {
                selected = default.as_str();
                break;
            }
            if let Some(a) = s
                .parse::<usize>()
                .ok()
                .and_then(|i| i.checked_sub(1))
                .and_then(|i| usable.get(i))
            {
                selected = Some(a["account_id"].as_str().context("missing account ID")?);
                break;
            }
        }
    }
    let id = if let Some(id) = selected {
        id.to_owned()
    } else {
        if !confirm(&format!("Sign in with ChatGPT to use {title}?"), true)? {
            println!("Sign-in deferred. Start {title} again to sign in.");
            return Err(SignInDeferred.into());
        }
        ensure!(
            Command::new(bin)
                .args(["login", "--directory"])
                .arg(dir)
                .args(["--method", "dynamic", "--enable-plan"])
                .status()?
                .success(),
            "{title} sign-in failed"
        );
        let after = call("status", json!({}))?;
        let mut added = after["accounts"]
            .as_array()
            .context("invalid account list")?
            .iter()
            .filter(|a| {
                !accounts
                    .iter()
                    .any(|old| old["account_id"] == a["account_id"])
            });
        let id = added
            .next()
            .and_then(|a| a["account_id"].as_str())
            .context("Login completed. Run setup again to select the saved account.")?;
        ensure!(
            added.next().is_none(),
            "Login completed. Run setup again to select the saved account."
        );
        id.to_owned()
    };
    if default != id {
        call("default_set", json!({"default_account":id}))?;
    }
    Ok(id)
}
pub fn bundled_profile() -> Result<Value> {
    Ok(serde_json::from_str(BUNDLED_PROFILE)?)
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn bundled_profile_expands_and_saved_override_remains_authoritative() {
        let cfg = tempfile::tempdir().unwrap();
        let bundled = bundled_profile().unwrap();
        assert_eq!(profile(cfg.path()).unwrap(), bundled);
        let expanded = expand(bundled.clone(), &json!({"bin":"/test/bin","account":"test-account"}));
        assert_eq!(expanded["run_endpoint"]["command"], "/test/bin/mrc-run");
        assert_eq!(expanded["account"], "test-account");
        assert_eq!(expanded["execution"]["artifact"], json!({
            "binary":"/test/bin/mrc-artifact",
            "store_root":{"resource":"artifact.store_root"}
        }));

        let path = cfg.path().join("runtime.json");
        let mut custom = bundled.clone();
        custom["execution"]["settings"]["model"] = json!("custom-model");
        custom["execution"].as_object_mut().unwrap().remove("artifact");
        std::fs::write(&path, serde_json::to_vec(&custom).unwrap()).unwrap();
        assert_eq!(profile(cfg.path()).unwrap(), custom);
        assert_eq!(bundled_profile().unwrap(), bundled);

        custom["execution"]["settings"]["model"] = json!("");
        std::fs::write(&path, serde_json::to_vec(&custom).unwrap()).unwrap();
        assert!(profile(cfg.path()).is_err());
        std::fs::write(&path, "{").unwrap();
        assert!(profile(cfg.path()).is_err());
    }
}

pub fn profile(cfg: &Path) -> Result<Value> {
    let path = cfg.join("runtime.json");
    let value = if present(&path) {
        load(&path)?
    } else {
        bundled_profile()?
    };
    ensure!(
        value["execution"]["settings"]["model"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty()),
        "{}: expected a nonempty execution.settings.model",
        if present(&path) {
            path.display().to_string()
        } else {
            "bundled runtime.json".into()
        }
    );
    Ok(value)
}
pub fn expand(mut value: Value, vars: &Value) -> Value {
    fn walk(v: &mut Value, vars: &Value) {
        match v {
            Value::Object(m) => m.values_mut().for_each(|v| walk(v, vars)),
            Value::Array(a) => a.iter_mut().for_each(|v| walk(v, vars)),
            Value::String(s) => {
                let mut out = String::new();
                let mut rest = s.as_str();
                while let Some(i) = rest.find("${") {
                    out.push_str(&rest[..i]);
                    rest = &rest[i..];
                    if let Some((key, tail)) = rest[2..].split_once('}') {
                        if let Some(repl) = vars[key].as_str() {
                            out.push_str(repl);
                            rest = tail;
                            continue;
                        }
                    }
                    out.push_str("${");
                    rest = &rest[2..];
                }
                out.push_str(rest);
                *s = out;
            }
            _ => (),
        }
    }
    walk(&mut value, vars);
    value
}
pub fn resolved_profile(
    template: Value,
    auth_directory: &Path,
    state: &Path,
    b: &Path,
    id: &str,
) -> Result<Value> {
    let mut profile=expand(
        template,
        &json!({"bin":b,"auth":b.join("mrc-auth"),"cwd":env::current_dir()?,"history":state,"account":id}),
    );
    if profile.get("auth_directory").is_none() {profile["auth_directory"]=json!(auth_directory);}
    Ok(profile)
}
fn show(label: &str, v: &Value, token: &str) -> Result<()> {
    fn scrub(v: &Value, t: &str) -> Value {
        match v {
            Value::String(s) => s.replace(t, "<redacted>").into(),
            Value::Array(a) => Value::Array(a.iter().map(|v| scrub(v, t)).collect()),
            Value::Object(o) => Value::Object(
                o.iter()
                    .map(|(k, v)| {
                        let value = if matches!(
                            k.to_ascii_lowercase().as_str(),
                            "access_token"
                                | "refresh_token"
                                | "id_token"
                                | "authorization"
                                | "client_secret"
                        ) {
                            "<redacted>".into()
                        } else {
                            scrub(v, t)
                        };
                        (k.replace(t, "<redacted>"), value)
                    })
                    .collect(),
            ),
            _ => v.clone(),
        }
    }
    let text = serde_json::to_string_pretty(&scrub(v, token))?;
    println!("{}", styled(label, "1;36"));
    if !io::stdout().is_terminal() {
        println!("{text}");
        return Ok(());
    }
    // Pretty JSON uses a colon immediately after each object key.
    let tokens = regex::Regex::new(
        r#""(?:\\.|[^"\\])*"|-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?|\b(?:null|true|false)\b"#,
    )?;
    let mut end = 0;
    for token in tokens.find_iter(&text) {
        let color = if text[token.end()..].starts_with(':') {
            "36"
        } else if token.as_str().starts_with('"') {
            "32"
        } else {
            "35"
        };
        print!(
            "{}{}",
            &text[end..token.start()],
            styled(token.as_str(), color)
        );
        end = token.end();
    }
    println!("{}", &text[end..]);
    Ok(())
}
fn verify(b: &Path, directory: &Path, id: &str, settings: &Value) -> Result<()> {
    let model = &settings["model"];
    let label = model.as_str().context("missing model")?;
    line(
        "Checking",
        &format!("Model access with the selected Wizard account · {label}"),
        "36",
    );
    let auth = frame(
        "credentials",
        json!({"account_id":id}),
        json!({"directory":directory}),
    );
    let credentials = (|| -> Result<Value> {
        let out = exchange(&b.join("mrc-auth"), &auth, Some(Duration::from_secs(60)))?;
        if !out.status.success() {
            let code = reports(&out.stderr)
                .filter_map(|r| r["code"].as_str().map(str::to_owned))
                .filter(|s| {
                    s.len() <= 80
                        && s.bytes()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                })
                .last();
            bail!("{}", code.as_deref().unwrap_or("credentials unavailable"))
        }
        let result = product(&auth, &out.stdout)?;
        ensure!(
            result["account_id"] == id
                && result["access_token"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
                && result["expires_at"].as_u64().unwrap_or(0)
                    > SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
            "unusable credentials"
        );
        Ok(result)
    })()
    .map_err(|e| {
        anyhow!("Could not obtain Wizard credentials ({e}). No model request was sent.")
    })?;
    let token = credentials["access_token"].as_str().unwrap();
    let mut probe = json!({"model":model,"instructions":"","reasoning_effort":settings["reasoning_effort"],"reasoning_summary":"none","reasoning_context":"current_turn"});
    if let Some(mode) = settings.get("reasoning_mode") {
        probe["reasoning_mode"] = mode.clone()
    }
    let req = frame(
        "turn",
        json!({"context":[{"type":"message","message":{"role":"user","content":"Reply OK."}}],"tools":[]}),
        json!({"credentials":{"access_token":token,"expires_at":credentials["expires_at"]},"request_timeout_seconds":45,"settings":probe}),
    );
    show("Request → mrc-turn", &req, token)?;
    let out = exchange(&b.join("mrc-turn"), &req, Some(Duration::from_secs(55)))?;
    if let Ok(v) = serde_json::from_slice(&out.stdout) {
        show("Reply ← mrc-turn", &v, token)?
    }
    if !out.status.success() {
        for r in reports(&out.stderr) {
            show("Error ← mrc-turn", &r, token)?
        }
        bail!("Model verification failed (mrc-turn {}).", out.status)
    }
    let evidence = product(&req, &out.stdout)?;
    let turn = &evidence["turn"];
    ensure!(
        evidence["result_complete"] == true
            && turn["text"].is_string()
            && turn["calls"].is_array()
            && !turn["continuation"].is_null(),
        "Turn did not return a correlated, completed model response."
    );
    line("Verified", &format!("{label} responded."), "32");
    Ok(())
}
pub fn validate_auth(raw:&Value,entry:&mrc_entry_config::Entry)->Result<()> {
    if let Some(value)=raw.get("auth_directory") {
        let path=if let Some(name)=value.get("resource").and_then(Value::as_str){ensure!(value.as_object().is_some_and(|m|m.len()==1),"Malformed Wizard Auth resource reference");entry.resource_path(name)?}
            else{PathBuf::from(value.as_str().context("Invalid Wizard Auth path")?)};
        ensure!(path==entry.auth()?,"Wizard runtime Auth path disagrees with resources.auth.directory");
    }Ok(())
}
pub fn commission(b: &Path, entry:&mrc_entry_config::Entry, command: &str) -> Result<()> {
    let cfg=&entry.paths.config; let history=entry.resource_path("state.database_path")?;let state=history.as_path();
    let raw = profile(cfg)?;
    let path = cfg.join("runtime.json");
    line(
        "Profile",
        &format!(
            "{} · {}",
            if present(&path) {
                path.display().to_string()
            } else {
                "Bundled default".into()
            },
            raw["execution"]["settings"]["model"].as_str().unwrap()
        ),
        "36",
    );
    if state.is_dir() {
        line(
            "Reusing",
            &format!(
                "{}/ · Wizard goals and interaction history",
                state.display()
            ),
            "36",
        )
    }

    let auth=entry.auth()?;
    validate_auth(&raw,entry)?;
    let id = account(&b.join("mrc-auth"), &auth, true, "Wizard")?;
    let resolved = resolved_profile(raw, &auth, state, &b, &id)?;
    let tmp = tempfile::tempdir()?;
    write(
        &tmp.path().join("verification.json"),
        &serde_json::to_vec_pretty(&resolved)?,
    )?;
    invoke(
        &b.join("mrc-setup"),
        "profile_get",
        json!({"name":"verification","directory":tmp.path(),"account":id}),
        &json!({"runtime_directory":entry.paths.runtime_profile_dir,"tool_directory":entry.paths.tool_profile_dir,"resources":entry.resources}),
    )
    .context("Invalid Wizard profile")?;
    verify(&b, &auth, &id, &resolved["execution"]["settings"])?;
    line(
        "Complete",
        &format!("To start the wizard:\n    {}", styled(command, "36")),
        "32",
    );
    Ok(())
}
