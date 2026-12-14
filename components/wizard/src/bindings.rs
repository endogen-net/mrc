use super::*;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, os::unix::fs::symlink};

fn local(ep: &Value) -> bool {
    ep["ssh"].is_null() && ep["client"].is_null()
}
pub fn installation(entry_path:&Path)->Result<Value>{
    let entry=mrc_entry_config::Entry::load(entry_path)?;
    let paths=&entry.paths;
    let path=paths.config.join("installation.json");
    let mut v=match fs::symlink_metadata(&path){
      Ok(_)=>{let v=load(&path)?;ensure!(v["version"]==2 && v.as_object().is_some_and(|m|m.keys().all(|k|matches!(k.as_str(),"version"|"bindings"))),"{}: legacy installation; explicitly migrate resources to environment configuration",path.display());v},
      Err(e) if e.kind()==io::ErrorKind::NotFound=>json!({"version":2,"bindings":{}}),Err(e)=>return Err(e.into()),
    };
    v["config_directory"]=json!(paths.config);
    v["runtime_directory"]=json!(paths.runtime_profile_dir);
    v["tool_directory"]=json!(paths.tool_profile_dir);
    v["host"]=json!(entry.resource_path("host.socket_path")?);
    v["broker"]=json!(entry.resource_path("broker.socket_path")?);
    v["goal_database"]=json!(entry.installed_goal()?);
    // The installed entry supplies the same owner paths needed to resolve
    // compiled tool profiles when there is no CLI handoff.
    v["setup_config"]=json!({"runtime_directory":paths.runtime_profile_dir,
        "tool_directory":paths.tool_profile_dir,"resources":entry.resources,
        "builtin":{"host":v["host"],"broker":v["broker"],"goal_database":v["goal_database"],
            "runtime_directory":paths.runtime_profile_dir}});
    Ok(v)
}
pub fn ordinary(args: &Args, entry_path: Option<&Path>, mut target: Value, b: &Path) -> Result<(Value, Value)> {
    let Some(entry_path) = entry_path else {
        return Ok((json!({}), json!({})));
    };
    let installed = match installation(entry_path) {
        Ok(v) => v,
        Err(e) => { eprintln!("Ordinary installation unavailable: {e:#}"); json!({}) }
    };
    let mut goal = target["goal"].clone();
    let has_goal = |v: &Value| v.as_object().is_some_and(|m| !m.is_empty());
    if let Some(id) = &args.goal_id {
        ensure!(
            !has_goal(&goal) || goal["id"] == *id,
            "Goal ID differs from investigation context"
        )
    }
    let lookup = (|| -> Result<()> {
        if let Some(id) = args.goal_id.as_ref().filter(|_| !has_goal(&goal)) {
            let db = installed["goal_database"]
                .as_str()
                .context("missing ordinary Goal database")?;
            for key in ["id", "name"] {
                let result = invoke(
                    &b.join("mrc-goal"),
                    "goal_get",
                    json!({"goal":{(key):id}}),
                    &json!({"database_path":db}),
                )?;
                if result["goal"]["id"].is_string() {
                    goal = result["goal"].clone();
                    goal["session_id"] = goal["resources"]["session_id"].clone();
                    goal["runtime"] = goal["runtime_ref"].clone();
                    break;
                }
            }
        }
        if has_goal(&goal) && local(&target["interfaces"]["setup"]["endpoint"]) {
            if let Some(directory) = target["runtime_directory"]
                .as_str().filter(|s| !s.is_empty())
                .or(installed["runtime_directory"].as_str())
            {
                let profile = invoke(
                    &b.join("mrc-setup"),
                    "profile_get",
                    json!({"directory":directory,"name":goal["runtime"],"account":goal["account"]}),
                    target["interfaces"]["setup"].get("config").unwrap_or(&installed["setup_config"]),
                )?;
                let r = &profile["runtime"]["recording"];
                let state = &profile["runtime"]["context"]["config"]["state"];
                let ep = r.get("state_endpoint").or(state.get("endpoint"));
                if ep.is_some_and(|ep| ep.is_object() && local(ep)) {
                    target["state_database"] = r
                        .get("database_path")
                        .or(state["config"].get("database_path"))
                        .cloned()
                        .unwrap_or_default()
                }
                target["error_socket"] = profile["runtime"]["error_socket"].clone()
            }
        }
        Ok(())
    })();
    if let Err(e) = lookup {
        eprintln!("Ordinary installation inspection unavailable: {e:#}")
    }
    ensure!(
        (!has_goal(&goal) && args.goal_id.is_none()) || goal["id"].as_str().is_some_and(|id| !id.is_empty()),
        "Cannot resolve the source Goal. To open global Wizard:\n    mrc-wizard"
    );
    target["goal"] = json!({});
    if has_goal(&goal) {
        for key in ["id", "name", "runtime", "scope_id", "account", "session_id"] {
            target["goal"][key] = goal[key].clone()
        }
    }
    Ok((installed, target))
}

// Handoff bindings are a source snapshot, not defaults to merge with Wizard's
// environment or the separately selected inspection endpoints.
fn source_setup_config(target: &Value, installed: &Value) -> Result<Option<Value>> {
    use mrc_discovery_protocol::validation::Validate;
    let config = target["interfaces"]["setup"].get("config")
        .or_else(|| installed.get("setup_config"));
    config.map(|value| {
        let config: mrc_wire_session::setup::Config =
            serde_json::from_value(value.clone()).context("Invalid source Setup configuration")?;
        config.validate().map_err(|e| anyhow::anyhow!(e.to_string()))?;
        Ok(value.clone())
    }).transpose()
}

// Only the tool adapter calls the top-level runtime directory "directory".
// Keep the original snapshot for ordinary Runtime/Queue and nested builtins.
fn setup_tool_binding(mut source: Value) -> Option<Value> {
    let directory = source.as_object_mut()?.remove("runtime_directory")?;
    directory.as_str()?;
    source["directory"] = directory;
    Some(json!({"setup":source}))
}

#[cfg(test)]
mod handoff_tests {
    use super::*;

    #[test]
    #[ignore = "set MRC_TEST_BIN to the staged directory from make PROFILE=debug"]
    fn bound_setup_reads_real_profiles_in_both_private_modes() {
        use std::{os::unix::fs::PermissionsExt, time::Duration};
        struct Gate(std::process::Child);
        impl Drop for Gate {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let bin = PathBuf::from(std::env::var_os("MRC_TEST_BIN").expect("select staged binaries"));
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let gate = root.join("gate.sock");
        let cfg = root.join("gate.json");
        let runtimes = root.join("runtimes");
        let profiles = root.join("tools");
        fs::create_dir(&runtimes).unwrap();
        fs::create_dir(&profiles).unwrap();
        let endpoint = json!({"command":"/bin/false","args":[]});
        let runtime = json!({
            "auth_endpoint":endpoint,"run_endpoint":endpoint,"account":"fixture",
            "execution":{"turn_endpoint":endpoint,"execute_endpoint":endpoint,
            "settings":{"model":"fixture","instructions":"","reasoning_effort":"medium",
                "reasoning_context":"current_turn","reasoning_summary":"none"}}
        });
        write(&runtimes.join("fixture.json"), &serde_json::to_vec(&runtime).unwrap()).unwrap();
        write(&profiles.join("example.json"), br#"{"tool_binaries":[],"tool_config":{}}"#).unwrap();
        write(&cfg, &serde_json::to_vec(&json!({"socket_path":gate, "max_connections":8,
            "targets":{"setup":{"command":bin.join("mrc-setup"),"args":["invoke"]}}})).unwrap()).unwrap();
        let mut service = Gate(Command::new(bin.join("mrc-runtime-gate"))
            .args(["serve", "--config"]).arg(&cfg).spawn().unwrap());
        for _ in 0..250 {
            if gate.exists() { break; }
            assert!(service.0.try_wait().unwrap().is_none(), "isolated Gate exited");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(gate.exists());
        let source = json!({"runtime_directory":runtimes,"tool_directory":profiles});
        let installed = json!({"setup_config":source,"runtime_directory":runtimes,
            "host":root.join("ordinary.sock")});
        for witch in [false, true] {
            let target = if witch { json!({}) } else { json!({"interfaces":{"setup":{"config":source}}}) };
            let profile = tools(&bin, root, &root.join("state.sqlite"), &root.join("private.sock"),
                "scope", &target, &installed, None, &gate, root, witch).unwrap();
            let mut found = false;
            for entry in profile["tool_binaries"].as_array().unwrap() {
                let path = Path::new(entry.as_str().unwrap());
                if path.parent() != Some(root) { continue; }
                let binding = load(&path.with_extension("json")).unwrap();
                assert!(binding["operations"].get("set_reasoning_effort").is_none());
                if binding["binary"] != json!(bin.join("mrc-tool-setup")) { continue; }
                assert!(!found);
                found = true;
                let call = |op, input| invoke(path, op, input, &json!({})).unwrap();
                assert_eq!(call("describe_tools",json!({}))["tools"].as_array().unwrap().len(), 10);
                let read = call("mrc_runtime_profile_get", json!({"name":"fixture"}));
                assert_eq!(read["runtime"]["account"], "fixture");
                let tool = call("mrc_tool_profile_get", json!({"name":"example"}));
                assert_eq!(tool["name"], "example");
            }
            assert!(found, "missing Setup binding");
        }
    }

    #[test]
    #[ignore = "set MRC_TEST_BIN to the staged directory from make PROFILE=debug"]
    fn private_wizard_routes_management_to_ordinary_only() {
        let bin=PathBuf::from(std::env::var_os("MRC_TEST_BIN").expect("select staged binaries"));
        let installed=json!({"goal_database":"/ordinary/goal.db","host":"/ordinary/host.sock",
            "broker":"/ordinary/broker.sock","runtime_directory":"/ordinary/runtimes",
            "setup_config":{"runtime_directory":"/ordinary/runtimes","tool_directory":"/ordinary/tools"}});
        for witch in [false,true] {
            let tmp=tempfile::tempdir().unwrap();
            let root=tmp.path();
            let gate=root.join("private.sock");
            let profile=tools(&bin,root,&root.join("state.sqlite"),&root.join("private-host.sock"),
                "scope",&json!({}),&installed,None,&gate,root,witch).unwrap();
            let mut owners=std::collections::BTreeSet::new();
            for entry in profile["tool_binaries"].as_array().unwrap() {
                let path=Path::new(entry.as_str().unwrap());
                if path.parent()!=Some(root) { continue; }
                let binding=load(&path.with_extension("json")).unwrap();
                for family in ["runtime","queue"] {
                    if binding["binary"]!=json!(bin.join(format!("mrc-tool-{family}"))) {continue;}
                    assert_eq!(binding["config"]["runtime"]["host_socket_path"],"/ordinary/host.sock");
                    assert_eq!(binding["config"]["runtime"]["broker_socket_path"],"/ordinary/broker.sock");
                    assert_eq!(binding["config"]["runtime_gate"]["socket_path"],json!(gate));
                    let catalogue=invoke(path,"describe_tools",json!({}),&json!({})).unwrap();
                    assert!(catalogue["tools"].as_array().unwrap().iter().any(|d| d["name"].as_str().unwrap().starts_with("mrc_")));
                    owners.insert(family);
                }
            }
            assert_eq!(owners.len(),if witch {0} else {2});
        }
    }

    #[test]
    #[ignore = "set MRC_TEST_BIN to the staged directory from make PROFILE=debug"]
    fn private_artifact_tools_work_with_and_without_an_ordinary_target() {
        let bin=PathBuf::from(std::env::var_os("MRC_TEST_BIN").expect("select staged binaries"));
        for inspect in [false,true] {
            let tmp=tempfile::tempdir().unwrap();
            let root=tmp.path();
            let gate=root.join("private.sock");
            let target=if inspect {json!({"state_database":"/ordinary/state.sqlite"})} else {json!({})};
            let profile=tools(&bin,root,&root.join("state.sqlite"),&root.join("host.sock"),
                "scope",&target,&json!({}),None,&gate,root,false).unwrap();
            let mut names=Vec::new();
            for entry in profile["tool_binaries"].as_array().unwrap() {
                let path=Path::new(entry.as_str().unwrap());
                if path.parent()!=Some(root) { continue; }
                let binding=load(&path.with_extension("json")).unwrap();
                if binding["binary"]!=json!(bin.join("mrc-tool-artifact")) {continue;}
                assert_eq!(binding["config"]["runtime_gate"]["socket_path"],json!(gate));
                let catalogue=invoke(path,"describe_tools",json!({}),&json!({})).unwrap();
                for tool in catalogue["tools"].as_array().unwrap() {
                    assert!(tool.get("runtime_target").is_none());
                    names.push(tool["name"].as_str().unwrap().to_owned());
                }
            }
            names.sort();
            let mut expected=vec!["artifact_retrieve","artifact_retrieve_many"];
            if inspect {expected.extend(["mrc_artifact_retrieve","mrc_artifact_retrieve_many"]);}
            assert_eq!(names,expected);
            assert_eq!(profile["history_reader"]["name"],"wizard_state_interaction_get");
        }
    }

    #[test]
    fn source_setup_bindings_are_not_rewritten_or_supplemented() {
        let source = json!({"environment":"ordinary", "runtime_directory":"/source/runtimes",
            "tool_directory":"/source/tools", "resources":{"auth":{"directory":"/source/auth"}},
            "builtin":{"host":"/source/host.sock", "broker":"/source/broker.sock",
                "goal_database":"/source/goals.sqlite", "runtime_directory":"/source/builtin"}});
        let target = json!({"interfaces":{"setup":{"config":source}},
            "runtime_directory":"/different/runtimes", "host_socket":"/different/host.sock"});
        let installed = json!({"setup_config":{"runtime_directory":"/installed/runtimes",
            "tool_directory":"/installed/tools"}});
        let native = source_setup_config(&target, &installed).unwrap().unwrap();
        assert_eq!(native, source);
        let binding = setup_tool_binding(native).unwrap();
        let mut expected = source.clone();
        expected.as_object_mut().unwrap().remove("runtime_directory");
        expected["directory"] = json!("/source/runtimes");
        assert_eq!(binding, json!({"setup":expected}));
        assert_eq!(source["builtin"]["runtime_directory"], "/source/builtin");
        assert!(setup_tool_binding(json!({})).is_none());
        assert!(setup_tool_binding(json!({"runtime_directory":null})).is_none());
        assert_eq!(source_setup_config(&json!({"interfaces":{"setup":{"config":{}}}}), &installed).unwrap(), Some(json!({})));
        assert_eq!(source_setup_config(&json!({}), &installed).unwrap(), Some(installed["setup_config"].clone()));
        assert!(source_setup_config(&json!({"interfaces":{"setup":{"config":{"directory":"/obsolete"}}}}), &installed).is_err());
        assert!(source_setup_config(&json!({}), &json!({})).unwrap().is_none());
    }
}

struct Tools<'a> {
    bin: &'a Path,
    root: &'a Path,
    cache: BTreeMap<String, Vec<Value>>,
    paths: Vec<PathBuf>,
}
impl Tools<'_> {
    fn descriptions(&mut self, owner: &str) -> Result<Vec<Value>> {
        if let Some(v) = self.cache.get(owner) {
            return Ok(v.clone());
        }
        let v = invoke(
            &self.bin.join(format!("mrc-tool-{owner}")),
            "describe_tools",
            json!({}),
            &json!({}),
        )?;
        let desc = v["tools"]
            .as_array()
            .context("invalid tool descriptions")?
            .clone();
        self.cache.insert(owner.into(), desc.clone());
        Ok(desc)
    }
    fn expose(
        &mut self,
        owner: &str,
        prefix: &str,
        description: &str,
        config: &Value,
        scope: Option<&str>,
        selected: Option<&str>,
    ) -> Result<()> {
        let mut operations = json!({});
        for desc in self.descriptions(owner)? {
            let name = desc["name"].as_str().context("missing tool name")?;
            if selected.is_some_and(|s| s != name)
                || (owner == "state" && name == "scope_create")
                || (owner == "host" && name == mrc_wire_session::run::REASONING_TOOL)
                || (owner == "setup" && name.starts_with("tool_profile_")
                    && !config["setup"]["tool_directory"].is_string())
            {
                continue;
            }
            operations[name] =
                if scope.is_some() && desc["parameters"]["properties"].get("scope_id").is_some() {
                    json!({"scope_id":scope})
                } else {
                    json!({})
                }
        }
        if operations.as_object().unwrap().is_empty() {
            return Ok(());
        }
        let binding = json!({"binary":self.bin.join(format!("mrc-tool-{owner}")),"prefix":prefix,"description":description,"config":config,"operations":operations});
        let bytes = serde_json::to_vec(&binding)?;
        let path = self.root.join(format!("{:x}", Sha256::digest(&bytes)));
        if !present(&path) {
            write(&path.with_extension("json"), &bytes)?;
            symlink(self.bin.join("mrc-bound-tool"), &path)?;
        }
        self.paths.push(path);
        Ok(())
    }
}
fn ordinary_runtime(bin: &Path, owners: &Value, target: &Value, installed: &Value, setup: &Value, scope: &str) -> Option<Value> {
    let host = owners["host"]["host"]["host_socket_path"].as_str()?;
    let broker = owners["broker"]["broker"]["broker_socket_path"].as_str()?;
    let directory = target["runtime_directory"].as_str().filter(|s| !s.is_empty())
        .or_else(|| installed["runtime_directory"].as_str())?;
    let endpoint = |name: &str| json!({"command":bin.join(name),"args":["invoke"]});
    let source = &target["interfaces"];
    let setup_endpoint = source["setup"].get("endpoint").cloned().unwrap_or_else(||endpoint("mrc-setup"));
    let goals = if source["goal"].is_object() {
        source["goal"].clone()
    } else {
        json!({"endpoint":endpoint("mrc-goal"),"config":{"database_path":installed["goal_database"].as_str()?}})
    };
    Some(json!({
        "actor_kind":"model","actor_id":format!("wizard-{scope}"),
        "host_socket_path":host,"broker_socket_path":broker,
        "submit_endpoint":endpoint("mrc-submit"),"runtime_directory":directory,
        "submission":{"setup_endpoint":setup_endpoint,"setup_config":setup,"output_broker":broker},
        "goals":goals
    }))
}

pub fn tools(
    b: &Path,
    root: &Path,
    history:&Path,
    supervisor:&Path,
    scope: &str,
    target: &Value,
    installed: &Value,
    explicit: Option<&Path>,
    gate: &Path,
    cwd: &Path,
    operator_terminal:bool,
) -> Result<Value> {

    let exec = b.join("mrc-tool-exec");
    let files = b.join("mrc-tool-files");
    let mut configs = json!({(exec.to_str().context("invalid path")?):{"default_cwd":cwd},(files.to_str().context("invalid path")?):{"cwd":cwd}});
    let mut tools = Tools {
        bin: b,
        root,
        cache: BTreeMap::new(),
        paths: vec![exec, files, b.join("mrc-tool-inform")],
    };
    let tmux=b.join("mrc-tool-tmux");
    configs[tmux.to_str().context("invalid tmux tool path")?]=json!({"tmux":{},"cwd":cwd});
    tools.paths.push(tmux);
    for (binary,mut config) in mrc_wire_scratch::scratch::bindings(history) {
        let path=b.join(binary);
        if binary!="mrc-run-scratch" {
            config["goal_scratch_gate"]=json!({"adapter_binary":b.join("mrc-runtime-invoke"),"socket_path":gate});
        }
        if binary=="mrc-tool-compare" {
            config["artifact_gate"]=json!({"adapter_binary":b.join("mrc-runtime-invoke"),"socket_path":gate});
        }
        configs[path.to_str().context("invalid scratch binary path")?]=config;
        tools.paths.push(path);
    }
    if operator_terminal {
        let terminal=b.join("mrc-tool-terminal");
        configs[terminal.to_str().context("invalid terminal tool path")?]=json!({"operator_terminal":true});
        tools.paths.push(terminal);
    }
    let gate = json!({"adapter_binary":b.join("mrc-runtime-invoke"),"socket_path":gate});
    ensure!(tools.descriptions("state")?.iter().any(|d|d["name"]=="state_interaction_get"),
        "Bundled State tools do not provide the Wizard history reader");
    tools.expose("state","wizard_","Private Wizard history.",&json!({"runtime_gate":gate,"state":{"database_path":history}}),Some(scope),None)?;
    let reader=json!({"binary":tools.paths.last().context("missing private State tools")?,"name":"wizard_state_interaction_get","scope_id":scope,"database_path":history});
    // Current-Run references use the native names even without an ordinary
    // investigation target. The optional mrc_ bindings below stay separate.
    tools.expose("artifact", "", "Read this Run's retained tool output.",
        &json!({"runtime_gate":gate}), None, None)?;
    let mut configs_by_owner = json!({});
    let origin = &target["interfaces"]["goal"];
    let goal = &target["goal"];
    if let Some(db) = target["state_database"].as_str() {
        configs_by_owner["state"] = json!({"state":{"database_path":db}});
        // Retained State evidence supplies the ordinary artifact root and ID.
        configs_by_owner["artifact"] = json!({});
    }
    let db = if origin.is_object() && origin.as_object().is_some_and(|o| !o.is_empty()) {
        origin["config"]["database_path"].as_str()
    } else {
        installed["goal_database"].as_str()
    };
    if let Some(db) = db.filter(|_| local(&origin["endpoint"])) {
        configs_by_owner["goal"] = json!({"goal":{"database_path":db}});
        if goal["id"].is_string() {
            configs_by_owner["goal"]["goal"]["current_goal"] = json!({"id":goal["id"]})
        }
    }
    for owner in ["host", "broker"] {
        if let Some(socket) = target[format!("{owner}_socket")]
            .as_str()
            .or(installed[owner].as_str())
        {
            configs_by_owner[owner] = json!({(owner):{(format!("{owner}_socket_path")):socket}})
        }
    }
    if let (Some(host),Some(broker)) = (configs_by_owner["host"]["host"]["host_socket_path"].as_str(),
        configs_by_owner["broker"]["broker"]["broker_socket_path"].as_str()) {
        configs_by_owner["follow"] = json!({"source_host":host,"broker":broker,"supervisor":supervisor,
            "directory":root.join("observations").join(format!("{:x}",Sha256::digest(scope.as_bytes())))});
    }
    if let Some(setup) = source_setup_config(target, installed)? {
        // The private Wizard supervises the tools. Their destination is the
        // ordinary installation. Never bind its requests to the private session.
        if !operator_terminal && explicit.is_none() && installed.get("wizard_tools_config").is_none() {
            if let Some(runtime) = ordinary_runtime(b, &configs_by_owner, target, installed, &setup, scope) {
                configs_by_owner["runtime"] = json!({"runtime":runtime});
                configs_by_owner["queue"] = json!({"runtime":runtime});
            }
        }
        if let Some(binding) = setup_tool_binding(setup) {
            configs_by_owner["setup"] = binding;
        }
    }
    if let Some(socket) = target["error_socket"].as_str() {
        configs_by_owner["error"] = json!({"error":{"socket_path":socket}})
    }
    let path = explicit.or_else(|| installed["wizard_tools_config"].as_str().map(Path::new));
    let mut overrides = json!({});
    if let Some(path) = path {
        configs_by_owner = json!({});
        overrides = load(path).with_context(|| format!("Cannot read selected ordinary tool configuration {}",path.display()))?;
        ensure!(overrides.as_object().is_some_and(|o|o.values().all(Value::is_object)),
            "Invalid ordinary tool configuration {}",path.display());
    }
    for owner in [
        "state",
        "goal",
        "error",
        "queue",
        "runtime",
        "broker",
        "host",
        "setup",
        "artifact",
        "follow",
    ] {
        let family = overrides.get(owner).or(configs_by_owner.get(owner));
        let owned = if overrides.as_object().unwrap().is_empty() {
            vec![]
        } else {
            tools.descriptions(owner)?
        };
        let custom = owned
            .iter()
            .filter_map(|d| d["name"].as_str())
            .any(|n| overrides.get(n).is_some());
        let mut expose = |cfg: &Value, name: Option<&str>| -> Result<()> {
            let mut bound = if owner=="follow" {json!({})} else {json!({"runtime_gate":gate})};
            bound
                .as_object_mut()
                .unwrap()
                .extend(cfg.as_object().context("invalid tool config")?.clone());
            tools.expose(
                owner,
                "mrc_",
                "Ordinary MRC installation.",
                &bound,
                goal["scope_id"].as_str(),
                name,
            )
        };
        if custom {
            for d in owned {
                let name = d["name"].as_str().context("missing tool name")?;
                if let Some(cfg) = overrides.get(name).or(family) {
                    expose(cfg, Some(name))?
                }
            }
        } else if let Some(cfg) = family {
            expose(cfg, None)?
        }
    }
    Ok(json!({"tool_binaries":tools.paths,"tool_config":configs,"history_reader":reader}))
}
