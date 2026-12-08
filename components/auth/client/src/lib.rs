//! Auth-owned credential acquisition client. Auth alone owns refresh and storage.
//! Credential products and raw diagnostics never enter Run evidence or history.
use mrc_invocation::{failure::Failure, exchange as transport};
use protocol::{
    TraceId,
    interfaces::{auth::{self, CredentialSource}, turn::Credentials},
    message::ErrorOutcome,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

pub async fn obtain(
    source: &CredentialSource,
    trace: TraceId,
    output_targets: &[protocol::output::Target],
    cancel: &CancellationToken,
    context: &mrc_reporting::Context,
) -> Result<Credentials, Failure> {
    use protocol::validation::Validate;
    source.validate().map_err(|_| Failure::new("input_invalid"))?;
    let invalid = || Failure::uncertain("auth_protocol_invalid");
    let directory=source.directory.clone().ok_or_else(||Failure::new("input_invalid"))?;
    let mut request = auth::Request::credentials(trace, source.account_id.clone(),directory);
    let request_id=mrc_reporting::fresh_id();
    request.0.request_id=Some(request_id.clone());
    request.0.output_targets=output_targets.to_vec();
    let mut frame = protocol::codec::encode(&request, auth::MAX_REQUEST_BYTES)
        .map_err(|_| Failure::new("input_invalid"))?;
    frame.push(b'\n');
    // No execution-duration deadline; the standard transport still bounds cleanup.
    let selection=mrc_invocation::observation::RetentionSelection::from_env()
        .map_err(|_| Failure::new("input_invalid"))?;
    let cap = transport::invoke_bounded_reported(
        &source.endpoint,
        frame,
        Duration::ZERO,
        cancel,
        auth::MAX_RESPONSE_BYTES + 1,
        context.clone(), selection,
    )
    .await?;
    let links=mrc_invocation::dependency_records::Links::observed(&cap.observed_reports);
    let result:Result<_,Failure>=async {
    if let Some(failure) = &cap.interruption {
        return Err(failure.clone());
    }
    let facts=mrc_invocation::dependency_records::read(&cap.observed_reports,"mrc-auth",&request_id,trace).map_err(|_|invalid())?;
    if facts.unstructured||!facts.matches_exit(cap.exit){return Err(invalid());}
    let (outcome,uncertain)=(facts.outcome,facts.uncertain);
    if cap.exit != Some(0) {
        if !cap.bytes.is_empty() {
            return Err(invalid());
        }
        return Err(Failure {
            code: match outcome {
                Some(ErrorOutcome::Cancelled) => "cancelled",
                Some(ErrorOutcome::Limit) => "auth_limit",
                _ => "auth_failed",
            },
            uncertain: uncertain || cap.exit == Some(3),
        links:Default::default()});
    }
    if cap.bytes.last() != Some(&b'\n') || cap.bytes[..cap.bytes.len() - 1].contains(&b'\n') {
        return Err(invalid());
    }
    let product: auth::CredentialProduct =
        protocol::codec::decode_detailed(&cap.bytes, auth::MAX_RESPONSE_BYTES + 1).map_err(|error| invalid().caused(context.rejected_product(cap.observed_reports.observation_ref.clone(),&error,None).ok()))?;
    if product.0.trace_id != trace || product.0.request_id.as_deref()!=Some(&request_id) {
        return Err(invalid());
    }
    if cancel.is_cancelled() {
        return Err(Failure::new("cancelled"));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Failure::new("auth_failed"))?
        .as_secs();
    let mut result = product.0.result;
    if result.account_id != source.account_id {
        return Err(invalid());
    }
    if result.expires_at <= now {
        return Err(Failure::new("auth_failed"));
    }
    Ok(Credentials {
        access_token: std::mem::take(&mut result.access_token),
        expires_at: result.expires_at,
    })
    }.await;
    result.map_err(|mut failure|{failure.links.merge(links);failure})
}
