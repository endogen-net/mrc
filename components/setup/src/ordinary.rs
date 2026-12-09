//! Fresh local working configuration. No account login, unit installation or service control.
//! Profiles are Setup's, while the three database owners create their own stores.
use crate::{
    Failure, defaults, operator_terminal as terminal, profiles, runtime, setup, tool_profiles,
};
use mrc_entry_config::Entry;
use mrc_wire_session::{
    goal,
    setup::{BuiltinBindings, Config, Input},
    state, submit,
};
use protocol::{interfaces::runtime_gate, validation::Validate};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
};

const TOOLS: &str = "ordinary-tools";
const GOAL: &str = "/main";
type Result<T> = std::result::Result<T, Failure>;

fn invalid(reason: impl ToString) -> Failure {
    Failure::new("input_invalid", false).context("reason", reason.to_string())
}
fn owner_error(reason: String) -> Failure {
    Failure::new("dependency_error", true).context("reason", reason)
}
fn directory(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| {
            Failure::new("output_delivery_failed", false)
                .native(&e)
                .context("directory", path)
        })
}

// Resolve from this installed suite even when invoked from an isolated Witch PATH.
fn installed(bin: &Path, name: &str) -> Result<PathBuf> {
    let path = bin.join(name);
    if !path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    {
        return Err(Failure::new("endpoint_spawn_failed", false).context("executable", path));
    }
    Ok(path)
}

struct Local {
    bin: PathBuf,
    entry: Entry,
    state: PathBuf,
    goals: PathBuf,
    understanding: PathBuf,
    workdir: PathBuf,
    runtime: submit::RuntimeDefinition,
    tools: submit::ToolDefinition,
    operator: submit::ToolDefinition,
    gate: runtime_gate::Config,
    services: Value,
}

impl Local {
    fn resolve(bin: PathBuf, entry: Entry, account: &str, workdir: &Path) -> Result<Self> {
        if !workdir.is_absolute() || !workdir.is_dir() || workdir.to_str().is_none() {
            return Err(invalid(
                "workdir must be an existing absolute UTF-8 directory",
            ));
        }
        let exe = |name: &str| installed(&bin, name);
        let path = |key: &str| entry.resource_path(key).map_err(invalid);
        let state = path("state.database_path")?;
        let goals = path("goal.database_path")?;
        let understanding = path("understanding.database_path")?;
        let host = path("host.socket_path")?;
        let broker = path("broker.socket_path")?;
        let broker_dir = path("broker.directory")?;
        let error = path("error.socket_path")?;
        if broker != broker_dir.join("control.sock") {
            return Err(invalid(
                "local Broker requires broker.directory/control.sock",
            ));
        }
        let bindings = BuiltinBindings {
            host: host.clone(),
            broker,
            goal_database: goals.clone(),
            runtime_directory: entry.paths.runtime_profile_dir.clone(),
        };
        let config = Config {
            resources: entry.resources.clone(),
            builtin: Some(bindings.clone()),
            ..Default::default()
        };
        config.validate().map_err(invalid)?;
        let mut tools = tool_profiles::builtin(
            &entry.paths.tool_profile_dir,
            &bindings,
            &config,
            &state,
            exe,
        )?;
        for name in ["files", "git", "code", "tmux", "exec"] {
            let key = bin.join(format!("mrc-tool-{name}"));
            let t = tools
                .tool_config
                .get_mut(key.to_str().ok_or_else(|| invalid("invalid tool path"))?)
                .ok_or_else(|| invalid(format!("default-tools is missing {name}")))?;
            t[if name == "exec" { "default_cwd" } else { "cwd" }] = json!(workdir);
        }
        let reader = exe("mrc-tool-state")?;
        tools.tool_binaries.push(reader.clone());
        tools.tool_config.insert(
            reader.display().to_string(),
            json!({"state":{"database_path":state}}),
        );
        tools.history_reader = Some(submit::HistoryReader {
            binary: reader,
            name: "state_interaction_get".into(),
            database_path: state.display().to_string(),
            scope_id: None,
            state_ssh: vec![],
        });
        tools.validate().map_err(invalid)?;
        let operator: submit::ToolDefinition =
            serde_json::from_value(terminal::definition(&exe("mrc-tool-terminal")?)?)
                .map_err(invalid)?;
        operator.validate().map_err(invalid)?;

        let socket = path("gate.socket_path")?;
        let mut targets = json!({});
        let mut routes = json!({});
        for (target, name) in [
            ("goal", "mrc-goal"),
            ("host", "mrc-host-client"),
            ("broker", "mrc-broker-client"),
            ("setup", "mrc-setup"),
            ("artifact", "mrc-artifact"),
            ("state", "mrc-state"),
            ("understanding", "mrc-understanding"),
            ("goal_scratch", "mrc-goal-scratch"),
        ] {
            targets[target] = json!({"command":exe(name)?,"args":["invoke"],"cwd":workdir});
            routes[target] = json!(socket);
        }
        targets["goal_scratch"]["config"] = mrc_wire_scratch::scratch::owner_config(&state);
        let gate:runtime_gate::Config=serde_json::from_value(json!({"socket_path":socket,
            "control_socket_path":path("gate.control_socket_path")?,"targets":targets,"max_connections":8,"exports":[]})).map_err(invalid)?;
        gate.validate().map_err(invalid)?;

        let mut doc = json!(runtime::builtin_with(
            account,
            workdir,
            &exe("mrc-auth")?,
            exe
        )?);
        let endpoint =
            |name: &str| -> Result<Value> { Ok(json!({"command":exe(name)?,"args":["invoke"]})) };
        doc["auth_directory"] = json!(path("auth.directory")?);
        doc["error_socket"] = json!(error);
        doc["tool_directory"] = json!(entry.paths.tool_profile_dir);
        doc["tool_profiles"] = json!([{"name":TOOLS},{"name":terminal::TOOL}]);
        doc["execution"]["workdir"] = json!(workdir);
        doc["execution"]["artifact"] =
            json!({"binary":exe("mrc-artifact")?,"store_root":path("artifact.store_root")?});
        doc["execution"]["runtime"]["gate_sockets"] = routes;
        doc["recording"] = json!({"state_endpoint":endpoint("mrc-state")?,"database_path":state,"timeout_seconds":30});
        doc["context"] = json!({"endpoint":endpoint("mrc-context")?,"policies":[],"config":{
            "state":{"endpoint":endpoint("mrc-state")?,"config":{"database_path":state}},
            "understanding":{"endpoint":endpoint("mrc-understanding")?,"config":{"database_path":understanding}},
            "replay_format":"openai_responses_v1","budget_bytes":8388608,"max_source_bytes":33554432,
            "history_page_size":100,"max_history_interactions":10000}});
        let runtime = runtime::from_document(doc, terminal::RUNTIME, None, None)?;

        // argv only. Witch uses the operator's service manager and verifies the live path.
        let observe = exe("mrc-observe")?;
        let services = json!({
            "error":[exe("mrc-error")?,"serve","--socket",error,"--directory",path("error.directory")?],
            "host":[observe,"--error-socket",error,"--",exe("mrcd")?,"--socket",host,
                "--units-path",path("host.units_path")?,"--queue-database",path("host.queue_database_path")?,
                "--mailbox-bin",exe("mrc-mailbox")?],
            "broker":[observe,"--error-socket",error,"--",exe("mrc-broker")?,"--directory",broker_dir],
            "gate":[observe,"--error-socket",error,"--",exe("mrc-runtime-gate")?,"serve","--config",entry.paths.config.join("gate.json")]
        });
        Ok(Self {
            bin,
            entry,
            state,
            goals,
            understanding,
            workdir: workdir.to_owned(),
            runtime,
            tools,
            operator,
            gate,
            services,
        })
    }

    fn runtime_file(&self) -> PathBuf {
        self.entry
            .paths
            .runtime_profile_dir
            .join(format!("{}.json", terminal::RUNTIME))
    }

    async fn create(&self) -> Result<Value> {
        let paths = &self.entry.paths;
        let error = self
            .entry
            .resource_path("error.socket_path")
            .map_err(invalid)?;
        if self.entry.resource_path("cli.error_socket").as_ref().ok() != Some(&error) {
            return Err(invalid(
                "select resources.cli.error_socket = resources.error.socket_path before fresh creation",
            ));
        }
        // Reject collisions before any mutation. Each publisher also uses create-only semantics.
        let mut distinct = std::collections::BTreeSet::new();
        for dest in [
            self.runtime_file(),
            paths.tool_profile_dir.join(format!("{TOOLS}.json")),
            paths
                .tool_profile_dir
                .join(format!("{}.json", terminal::TOOL)),
            paths.config.join("gate.json"),
            self.goals.clone(),
            self.state.clone(),
            self.understanding.clone(),
        ] {
            if !distinct.insert(dest.clone())
                || !matches!(dest.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                return Err(Failure::new("conflict", false)
                    .context("path", dest)
                    .context("reason", "fresh setup requires unoccupied destinations"));
            }
        }
        let mut all = submit::ToolComposition::default();
        for (name, t) in [(TOOLS, &self.tools), (terminal::TOOL, &self.operator)] {
            all.add(name, t.clone())
                .map_err(|e| Failure::new(e.code, false).context("details", e.details))?;
        }
        let count = setup::check_default(&self.runtime, &all.definition).await?;
        let receipt = self.publish().await.map_err(|mut f| {
            f.uncertain = true;
            f.context("phase", "fresh_setup").context(
                "reason_for_inspection",
                "Some new files may already exist. Inspect before retrying.",
            )
        })?;
        Ok(json!({"discovered_tools":count,"scope_id":receipt}))
    }

    async fn publish(&self) -> Result<String> {
        let paths = &self.entry.paths;
        for key in [
            "host.socket_path",
            "gate.socket_path",
            "gate.control_socket_path",
            "error.socket_path",
            "broker.socket_path",
            "host.queue_database_path",
            "host.units_path",
            "goal.database_path",
            "state.database_path",
            "understanding.database_path",
        ] {
            let path = self.entry.resource_path(key).map_err(invalid)?;
            directory(path.parent().ok_or_else(|| invalid(key))?)?;
        }
        directory(&paths.config)?;
        runtime::ensure_default(&paths.runtime_profile_dir)?;
        tool_profiles::ensure_default(&paths.tool_profile_dir)?;
        for (name, doc) in [(TOOLS, &self.tools), (terminal::TOOL, &self.operator)] {
            tool_profiles::operate(
                "tool_profile_create",
                Input::Create {
                    directory: paths.tool_profile_dir.clone(),
                    name: name.into(),
                    document: json!(doc),
                },
            )?;
        }
        profiles::operate(
            "profile_create",
            Input::Create {
                directory: paths.runtime_profile_dir.clone(),
                name: terminal::RUNTIME.into(),
                document: json!(self.runtime),
            },
        )?;
        profiles::publish_new(
            &paths.config,
            "gate.json",
            &serde_json::to_vec_pretty(&self.gate).map_err(invalid)?,
        )?;

        let goal_bin = self.bin.join("mrc-goal");
        defaults::goal_operation(
            &goal_bin,
            &self.goals,
            goal::Operation::DatabaseInit { create_only: true },
        )
        .await
        .map_err(owner_error)?;
        for (name, db) in [
            ("mrc-state", &self.state),
            ("mrc-understanding", &self.understanding),
        ] {
            let product = defaults::call_owner(
                &self.bin.join(name),
                name,
                db,
                "database_init",
                json!({"create_only":true}),
            )
            .await
            .map_err(owner_error)?;
            let info: state::DatabaseResult = serde_json::from_value(product).map_err(invalid)?;
            if info.format != name || info.schema_version == 0 {
                return Err(owner_error(format!(
                    "invalid initialization receipt from {name}"
                )));
            }
        }
        let scope = defaults::call_owner(
            &self.bin.join("mrc-state"),
            "mrc-state",
            &self.state,
            "scope_create",
            json!({}),
        )
        .await
        .map_err(owner_error)?;
        let scope: state::ScopeResult = serde_json::from_value(scope).map_err(invalid)?;
        scope.validate().map_err(invalid)?;
        let selector = goal::Selector::Name { name: GOAL.into() };
        let path = self.workdir.display().to_string();
        let settings = &self.runtime.execution.settings;
        let definition = goal::GoalDefinition {
            name: GOAL.into(),
            scope_id: scope.scope_id.clone(),
            instructions: String::new(),
            locations: vec![goal::Location {
                host: "localhost".into(),
                path: path.clone(),
            }],
            runtime_ref: terminal::RUNTIME.into(),
            account: Some(self.runtime.account.clone()),
            model: Some(settings.model.clone()),
            reasoning_effort: Some(settings.reasoning_effort.clone()),
            inline_tool_profiles: vec![],
        };
        for op in [
            goal::Operation::GoalCreate { definition },
            goal::Operation::GoalPathAdd {
                goal: selector.clone(),
                definition: goal::PathDefinition {
                    path,
                    description: None,
                    working_directory: true,
                },
            },
            goal::Operation::DefaultSet {
                goal: Some(selector),
            },
        ] {
            defaults::goal_operation(&goal_bin, &self.goals, op)
                .await
                .map_err(owner_error)?;
        }
        Ok(scope.scope_id)
    }
}

pub async fn ordinary_default(
    file: &Path,
    account: &str,
    workdir: &Path,
    create: bool,
) -> Result<Value> {
    let (entry_path, entry) = mrc_entry_config::selected(None, Some(file)).map_err(invalid)?;
    let bin = std::env::current_exe()
        .map_err(invalid)?
        .parent()
        .ok_or_else(|| invalid("missing installation directory"))?
        .to_owned();
    if bin.to_str().is_none() {
        return Err(invalid("expected UTF-8 executable directory"));
    }
    let local = Local::resolve(bin, entry, account, workdir)?;
    let mut result = json!({"created":create,"environment_config":entry_path,"goal":GOAL,"workdir":workdir,
        "runtime_file":local.runtime_file(),"gate_file":local.entry.paths.config.join("gate.json"),"services":local.services,
        "auth_directory":local.runtime.auth_directory,"account":account,"model":local.runtime.execution.settings.model,
        "cli_error_socket":local.entry.resource_path("cli.error_socket").ok()});
    if create {
        result["creation"] = local.create().await?;
    } else {
        result["runtime"] = json!(local.runtime);
        result["tool_profiles"] = json!({(TOOLS):local.tools,(terminal::TOOL):local.operator});
        result["gate"] = json!(local.gate);
    }
    Ok(result)
}
