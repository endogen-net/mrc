//! Shared SSH forwarding transport; this service owns returned forwards.
pub use mrc_invocation::forward::*;

use crate::State;
use std::{io, os::unix::process::ExitStatusExt};

impl State {
    pub(crate) fn export_capacity_reached(&self) -> bool {
        self.exports.len() + self.retiring_exports.len() >= 128
    }

    /// Check a single owned master. Only a confirmed exit transfers ownership
    /// to cleanup. An in-progress reservation or unknown status stays reserved.
    pub(crate) fn poll_export(&mut self, id: &str) -> bool {
        let Some(export) = self.exports.get_mut(id) else { return false };
        let Some(forward) = export.forward.as_mut() else { return false };
        if forward.alive() { return true; }
        let Some(status) = forward.observed_exit() else { return false };

        // Explicit deletion already owns the target's cleanup.
        if self.definitions.get(&export.target_id).is_some_and(|d| d.deleting) {
            return false;
        }
        let facts = serde_json::json!({
            "export_id": id, "target_id": export.target_id, "destination": export.config.destination,
            "remote_socket": export.config.remote_socket, "exit_code": status.code(), "signal": status.signal()
        }).as_object().expect("export facts").clone();
        let context = mrc_reporting::Reporter::new("mrc-broker", env!("CARGO_PKG_VERSION"))
            .context(None, None, Some("output_export".into()));
        let loss_id = context.error("output_export_lost", "SSH output export exited", facts.clone(), None, false)
            .ok().map(|report| report.id().to_owned());

        let mut forward = export.forward.take().expect("owned forward");
        self.exports.remove(id);
        // A remote namespace operation may wait for a disconnected host.
        // Never hold the Broker lock or the configuration coordinator across it.
        self.retiring_exports.spawn(async move {
            if let Err(error) = forward.stop().await {
                let mut facts = facts;
                facts.extend(mrc_reporting::io_facts(&error));
                facts.insert("effects_uncertain".into(), true.into());
                use mrc_reporting::report::{Disposition, Level};
                if let Ok(mut report) = context.header(Level::Error, Disposition::Observation,
                    "output_export_cleanup_unconfirmed", "Cleanup of the lost SSH output export was not confirmed", facts) {
                    report.related = loss_id.map(|id| vec![id]);
                    let _ = context.emit(report);
                }
            }
        });
        false
    }

    pub(crate) fn poll_exports(&mut self) {
        while let Some(result) = self.retiring_exports.try_join_next() {
            if let Err(error) = result {
                crate::report_io("export_cleanup_worker_failed", &io::Error::other(error), Default::default());
            }
        }
        for id in self.exports.keys().cloned().collect::<Vec<_>>() {
            self.poll_export(&id);
        }
    }
}
