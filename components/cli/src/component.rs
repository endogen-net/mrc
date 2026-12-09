//! Executable component transport shared by Goal and read-only history access.
//! Owners supply requests, limits, and validate their operation-specific products.
use crate::{
    failure::Failure,
    process::{self, Launch},
};
use protocol::interfaces::invocation::Endpoint;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use std::time::Duration;
pub(crate) async fn call(
    endpoint: &Endpoint,
    expected_component: &str,
    request: Value,
    max_request: usize,
    max_response: usize,
    timeout_seconds: u64,
) -> Result<Value, Failure> {
    call_cancellable(endpoint, expected_component, request, (max_request, max_response), timeout_seconds, &CancellationToken::new()).await
}
pub(crate) async fn call_cancellable(
    endpoint: &Endpoint,
    expected_component: &str,
    request: Value,
    limits: (usize, usize),
    timeout_seconds: u64,
    cancel: &CancellationToken,
) -> Result<Value, Failure> {
    exchange(endpoint, expected_component, request, limits, Some(Duration::from_secs(timeout_seconds)), cancel, |_| Ok(())).await
}
pub(crate) async fn call_command_cancellable(
    endpoint: &Endpoint, expected_component: &str, request: Value,
    limits: (usize, usize), validator: Option<&jsonschema::Validator>,
    cancel: &CancellationToken,
) -> Result<Value, Failure> {
    // A generic frontend has no owner-defined execution budget to impose.
    exchange(endpoint, expected_component, request, limits, None,
        cancel, |result| match validator {
            Some(validator)=>validator.validate(result)
                .map_err(|_| protocol::validation::Invalid("result does not match advertised operation schema")),
            None=>Ok(()),
        }).await
}

async fn exchange(
    endpoint: &Endpoint, expected_component: &str, mut request: Value,
    limits: (usize, usize), timeout: Option<Duration>, cancel: &CancellationToken,
    validate: impl Fn(&Value) -> Result<(), protocol::validation::Invalid>,
) -> Result<Value, Failure> {
    if let Some(client) = &endpoint.client {
        protocol::interfaces::invocation::address(client)
            .map_err(|error| Failure::new("invalid_request",false).native_error(&error).context("location","endpoint.client"))?;
    }
    let endpoint = endpoint.client_endpoint();
    let (max_request, max_response) = limits;
    let request_id=mrc_reporting::fresh_id();request["request_id"]=Value::String(request_id.clone());
    let trace: protocol::TraceId = serde_json::from_value(request["trace_id"].clone())
        .map_err(|_| Failure::new("input_invalid", false))?;
    let mut bytes = serde_json::to_vec(&request).expect("component request");
    if bytes.len() > max_request {
        return Err(Failure::new("input_limit", false));
    }
    bytes.push(b'\n');
    let run_stream=expected_component=="mrc-submit" &&
        matches!(request["operation"].as_str(),Some("run"|"recover"));
    let mut product = None;
    let observed = {
        let operation = process::invoke(
            Launch {ssh:endpoint.ssh.as_ref(),
                command:&endpoint.command,
                args: &endpoint.args,
                cwd: None,
                input: &bytes,
                frame_limit: max_response,
                output_limit: max_response + 1,
            },
            cancel,
            |frame,reference| {
                if product.is_some() {
                    return Err("multiple component products");
                }
                let p: protocol::component::Product<Value> =
                    protocol::codec::decode_detailed(frame, max_response).map_err(|error|{let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(Some(trace),None,None);let _=context.rejected_product(reference.clone(),&error,(!matches!(expected_component,"auth"|"mrc-auth")).then_some((frame,protocol::report::EndedBy::Eof)));"invalid dependency product"})?;
                if p.trace_id != trace || p.request_id.as_deref()!=Some(request_id.as_str()) {
                    return Err("component correlation mismatch");
                }
                validate(&p.result).map_err(|error| {
                    let context = mrc_reporting::Reporter::new("mrc-cli", env!("CARGO_PKG_VERSION"))
                        .context(Some(trace), None, None);
                    let error = protocol::codec::DecodeError::Validation(error);
                    let _ = context.rejected_product(reference.clone(), &error,
                        (!matches!(expected_component,"auth"|"mrc-auth")).then_some((frame, protocol::report::EndedBy::Eof)));
                    "invalid dependency result"
                })?;
                if run_stream {
                    use mrc_wire_session::run::StreamData;
                    use protocol::validation::Validate;
                    let data:StreamData=serde_json::from_value(p.result.clone()).map_err(|_|"invalid Run stream frame")?;
                    data.validate().map_err(|_|"invalid Run stream frame")?;
                    if matches!(data,StreamData::Delta(_)){return Ok(());}
                }
                product = Some(p.result);
                Ok(())
            },
        );
        tokio::pin!(operation);
        match timeout {
            None => operation.await,
            Some(duration) => tokio::select! {
                result = &mut operation => result,
                _ = tokio::time::sleep(duration) => { cancel.cancel(); operation.await }
            },
        }.map_err(Failure::process)?
    };
    if observed.error.is_some() || observed.exit.code().is_none() {
        return Err(Failure::new("dependency_error", true).observed(&observed.observed_reports));
    }
    let terminal=observed.observed_reports.terminal_for(expected_component,trace,Some(&request_id),observed.exit.code()).map_err(|_|Failure::new("dependency_error",true).observed(&observed.observed_reports))?;
    if let Some(t)=terminal {
        let mut failure=Failure::new("dependency_error",t.settlement.is_some()||observed.exit.code()==Some(3)).observed(&observed.observed_reports);
        failure.dependency_terminal=Some(t.clone());
        return Err(failure);
    }
    product.ok_or_else(||Failure::new("dependency_error",true).observed(&observed.observed_reports))
}
