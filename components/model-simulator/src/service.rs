//! Sequential service lifecycle; joins engine, provider adapter and evidence.
//! No background tasks, restart, resume, retry, runtime APIs or database access.
use crate::{engine::Engine, evidence::Evidence, http::{self, Delivered, Prepared}};
use serde::Serialize;
use serde_json::json;
use std::{future::Future, io, time::Duration};
use tokio::{net::TcpListener, time::timeout};

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome { Finished, Rejected, Incomplete }

#[derive(Debug, Serialize)]
pub struct Summary {
    pub outcome: Outcome,
    pub completed_exchanges: usize,
    pub reason: Option<String>,
}

/// A caller-provided shutdown signal keeps process signals out of the engine.
/// Each exchange has one deadline including accept, body and response write.
pub async fn run(
    listener: TcpListener, mut engine: Engine, mut evidence: Evidence,
    exchange_timeout: Duration, shutdown: impl Future<Output = io::Result<()>>,
) -> io::Result<Summary> {
    evidence.record("started", None, json!({"listen":listener.local_addr()?.to_string(),
        "exchange_timeout_ms":exchange_timeout.as_millis()}))?;
    tokio::pin!(shutdown);
    let mut summary = loop {
        let exchange = engine.exchange_name().to_owned();
        let attempt = timeout(exchange_timeout, async {
            let (stream, _) = listener.accept().await?;
            http::exchange(stream, |request, bytes| {
                evidence.request(&exchange, &request, bytes)?;
                match engine.check(&request) {
                    Ok(reply) => {
                        evidence.record("expectations_matched", Some(&exchange), json!({}))?;
                        let bytes = crate::responses::encode(reply, engine.completed());
                        evidence.record("response_prepared", Some(&exchange), json!({
                            "reply":reply,"wire_bytes":bytes.len()}))?;
                        Ok(Prepared::Sse(bytes))
                    }
                    Err(mismatch) => {
                        evidence.record("expectation_mismatch", Some(&exchange), json!(mismatch))?;
                        Ok(Prepared::Reject(format!("{}: {}", mismatch.location, mismatch.reason)))
                    }
                }
            }).await
        });
        let result = tokio::select! {
            signal = &mut shutdown => {
                break Summary { outcome:Outcome::Incomplete, completed_exchanges:engine.completed(),
                    reason:Some(match signal { Ok(()) => "shutdown requested".into(), Err(e) => format!("shutdown signal: {e}") }) };
            }
            result = attempt => result,
        };
        match result {
            Ok(Ok(Delivered::Reply)) => {
                evidence.record("response_write_settled", Some(&exchange), json!({"peer_consumption_confirmed":false}))?;
                engine.delivered();
                if engine.finished() {
                    break Summary { outcome:Outcome::Finished, completed_exchanges:engine.completed(), reason:None };
                }
            }
            Ok(Ok(Delivered::Rejection(reason))) => {
                evidence.record("request_rejected", Some(&exchange), json!({"reason":reason}))?;
                break Summary { outcome:Outcome::Rejected, completed_exchanges:engine.completed(), reason:Some(reason) };
            }
            Ok(Err(error)) => {
                // Preserve the native cause in evidence; never advance after unknown delivery.
                evidence.record("exchange_failed", Some(&exchange), json!({"error":error.to_string(),"kind":format!("{:?}",error.kind())}))?;
                break Summary { outcome:Outcome::Incomplete, completed_exchanges:engine.completed(), reason:Some(error.to_string()) };
            }
            Err(_) => break Summary { outcome:Outcome::Incomplete, completed_exchanges:engine.completed(), reason:Some("exchange deadline elapsed".into()) },
        }
    };
    summary.completed_exchanges = engine.completed();
    // Failure to persist this record returns an error, never an evidenced finish.
    evidence.record("scenario_ended", None, json!(summary))?;
    Ok(summary)
}
