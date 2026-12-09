//! Human projection of owner-produced Queue stop diagnostics.
pub fn stop_diagnostic(event: &mrc_wire_host::host::QueueStopEvent) -> String {
    use mrc_wire_host::host::QueueStopPhase::*;
    let text = match event.phase {
        Requested => "Stop requested; autostart off. Unfinished request retained.",
        SteeringAccepted => {
            "Stop steering accepted; waiting for Run's next control boundary. Already-dispatched tools continue."
        }
        SteeringConsumed => {
            "Run consumed stop steering; waiting for handoff and activity settlement."
        }
        SteeringUnconfirmed => "Stop steering delivery is unconfirmed; inspect the retained item before retrying.",
        SteeringRejected => {
            "Stop steering rejected; execution is not confirmed stopped. Inspect the retained item."
        }
        Stopped => {
            "Queued activity stopped (process settlement confirmed). Item retained for Submit queue start or deletion; handoff availability must be checked in the previous interaction."
        }
        SettlementUnconfirmed => {
            "Stop completion unconfirmed. Item retained; do not assume remote execution stopped."
        }
    };
    format!("[queue] {text}\n")
}

