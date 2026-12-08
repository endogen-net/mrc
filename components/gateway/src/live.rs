//! Connection-owned output: no journal, offline collector or historical replay.
use crate::session::{Error, Events, emit};
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    time::Duration,
};
use tokio::sync::{mpsc, watch};

/// Keep the existing cursor/ACK wire contract without treating the cursor as a
/// storage address. Continue from the phone's last token so its saved history and
/// duplicate detection remain valid when replay is disabled (including restart).
/// Dropping this future drops the native subscription and its attachment backlog.
pub async fn subscribe(
    routes: &BTreeMap<String, PathBuf>,
    session: &str,
    client: &str,
    id: protocol::TraceId,
    mut cursor: u64,
    events: Events,
    control: Events,
    mut ack: watch::Receiver<u64>,
) -> Result<(), Error> {
    crate::watch::validate_subscription(routes, session, client)?;
    let mut outstanding = VecDeque::new();
    let mut delay = 1;
    let mut ready_sent = false;
    loop {
        let (send, mut receive) = mpsc::channel(8);
        let collect = crate::watch::subscribe(routes, id, session, client, &send);
        tokio::pin!(collect);
        let result = loop {
            let accepted = *ack.borrow_and_update();
            if accepted > cursor {
                return Err(Error::new("output_ack_invalid", false));
            }
            while outstanding.front().is_some_and(|n| *n <= accepted) {
                outstanding.pop_front();
            }
            tokio::select! {
                result = ack.changed() => {
                    result.map_err(|_| Error::new("session_closed", false))?;
                },
                value = receive.recv(), if outstanding.len() < 8 => {
                    if let Some(mut value) = value {
                        if value["type"] == "ready" {
                            if ready_sent {
                                emit(&control, json!({"type":"stream_state","id":id,"live":true})).await?;
                            } else {
                                value["cursor"] = json!(cursor);
                                value["output_replay"] = json!(false);
                                emit(&control, value).await?;
                                ready_sent = true;
                            }
                            delay = 1;
                        } else if value["type"] == "data" {
                            cursor = cursor.checked_add(1)
                                .filter(|n| *n <= i64::MAX as u64)
                                .ok_or_else(|| Error::new("output_cursor_invalid", false))?;
                            value["cursor"] = json!(cursor);
                            emit(&events, value).await?;
                            outstanding.push_back(cursor);
                        }
                    }
                },
                result = &mut collect => break result,
            }
        };
        let mut error=result.err().unwrap_or_else(||Error::new("output_closed",false));
        if !crate::watch::recoverable(&error.code) {
            error.forwarded=false;
            return Err(error);
        }
        emit(
            &control,
            json!({"type":"stream_state","id":id,"live":false,"code":error.code,"diagnostic_id":error.diagnostic_id}),
        )
        .await?;
        // Retry only the live native attachment, never replay queued records from
        // the failed attachment or open a retained Gateway feed.
        tokio::time::sleep(Duration::from_secs(delay)).await;
        delay = (delay * 2).min(15);
    }
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
