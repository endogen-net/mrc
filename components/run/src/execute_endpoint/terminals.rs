//! Run owns lifetime and identity. The selected tool owns all PTY operations.
//! Finalization follows exactly the selected Execute transport, including SSH.
use super::{CancellationToken, Duration, ExecuteEndpoint, c, execute_request, json, x};

fn local_owner() -> Option<String> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let ticks = stat
        .rsplit_once(") ")?
        .1
        .split_whitespace()
        .nth(19)?
        .parse::<u64>()
        .ok()?;
    Some(format!("{}:{ticks}", std::process::id()))
}

impl ExecuteEndpoint {
    pub(super) fn bind_terminals(&mut self, catalog: &x::Catalog) -> Result<(), c::Failure> {
        let Some(open) = catalog
            .registrations
            .iter()
            .find(|r| r.description.name == "terminal_open")
        else {
            return Ok(());
        };
        let Some(binding) = open
            .path
            .to_str()
            .and_then(|path| self.tool_config.get_mut(path))
            .and_then(|cfg| cfg.get_mut("tmux"))
            .filter(|v| v.is_object())
        else {
            return Ok(());
        };
        if !catalog
            .registrations
            .iter()
            .any(|r| r.path == open.path && r.description.name == "terminal_close")
        {
            return Err(c::Failure::new("tool_request_invalid"));
        }
        let owner = if self.endpoint.ssh.is_some() {
            "remote".to_owned()
        } else {
            local_owner().ok_or_else(|| c::Failure::new("identity_failed"))?
        };
        binding["run_id"] = json!(self.run_id);
        binding["owner"] = json!(owner);
        Ok(())
    }
    pub(super) fn terminal_binding(&self) -> Option<&x::Registration> {
        self.catalog.as_ref()?.registrations.iter().find(|r| {
            r.description.name == "terminal_close"
                && r.path
                    .to_str()
                    .and_then(|p| self.tool_config.get(p))
                    .is_some_and(|cfg| cfg["tmux"]["run_id"].as_str() == Some(&self.run_id))
        })
    }
    async fn release_terminals(&self) -> Result<(), c::Failure> {
        let invalid = || c::Failure::uncertain("execute_protocol_invalid");
        let close = self.terminal_binding().ok_or_else(invalid)?;
        let path = close.path.to_str().ok_or_else(invalid)?;
        let config = [(path.to_owned(), self.tool_config[path].clone())].into();
        let id = mrc_reporting::fresh_id();
        let operation = x::Operation::Execute {
            capture: false,
            paths: vec![],
            catalog: Some(x::Catalog {
                registrations: vec![close.clone()],
            }),
            calls: vec![x::Call {
                id: id.clone(),
                name: "terminal_close".into(),
                arguments: json!({"terminal":"all"}),
            }],
            timeout_seconds: 5,
        };
        let reply = execute_request(
            self.trace_id,
            &self.endpoint,
            operation,
            &[],
            &config,
            &self.runtime,
            self.workdir.as_deref(),
            self.session_id.as_deref(),
            Duration::from_secs(8),
            &CancellationToken::new(),
            &mut Vec::new(),
            None,
        )
        .await?;
        if let Some(f) = reply.interruption {
            return Err(f);
        }
        let batch = &reply.value["batch"];
        let [result] = batch["results"].as_array().ok_or_else(invalid)?.as_slice() else {
            return Err(invalid());
        };
        if reply.value["status"] != "completed"
            || batch["status"] != "completed"
            || !batch["failure"].is_null()
            || result["id"] != id
            || result["name"] != "terminal_close"
            || result["status"] != "completed"
            || !result["failure"].is_null()
            || result["delivery"]["output"]["ok"] != true
        {
            return Err(c::Failure::uncertain("execute_failed"));
        }
        Ok(())
    }
    pub(crate) async fn finish_terminals(&self) -> bool {
        if !self.terminal_used {
            return true;
        }
        let Err(failure) = self.release_terminals().await else {
            return true;
        };
        let ctx = mrc_reporting::Reporter::new("mrc-run", env!("CARGO_PKG_VERSION")).context(
            Some(self.trace_id),
            None,
            Some("terminal_cleanup".into()),
        );
        if let Ok(report) = ctx.header(
            protocol::report::Level::Warning,
            protocol::report::Disposition::Observation,
            "dependency_error",
            "Run terminal cleanup unconfirmed on the executor",
            json!({"run_id":self.run_id,"dependency_code":failure.code,"effects_uncertain":true})
                .as_object()
                .unwrap()
                .clone(),
        ) {
            let _ = ctx.emit(report);
        }
        false
    }
}
