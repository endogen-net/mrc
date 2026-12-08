//! Tool boundary: bounded product and deliberately structured records, never stderr relay.
use protocol::tools::Product;
use protocol::message::ErrorOutcome;
pub(crate) fn decode(raw: &[u8]) -> Result<Product, protocol::codec::DecodeError> {
    let frame=raw.strip_suffix(b"\n").filter(|f|!f.contains(&b'\n')).ok_or(protocol::codec::DecodeError::Validation(protocol::validation::Invalid("tool product requires one LF-terminated frame")))?;
    protocol::codec::decode_detailed(frame, crate::definitions::TOOL_OUTPUT_BYTES)
}
pub(crate) fn records(reports:Option<&protocol::observation::ObservedReports>,id:Option<&str>,trace:protocol::TraceId)->Result<(Option<ErrorOutcome>,bool),()> {
    use protocol::validation::Validate;
    let reports=reports.ok_or(())?;reports.validate().map_err(|_|())?;
    if matches!(reports.retention_state,protocol::observation::RetentionState::Failed|protocol::observation::RetentionState::Unconfirmed){return Err(());}
    if reports.reporting_state!=protocol::observation::ReportingState::Valid{return Err(());}
    if let Some(t)=&reports.terminal_summary {
        if t.trace_id.is_some_and(|value|value!=trace)||t.request_id.as_deref().is_some_and(|value|Some(value)!=id){return Err(());}
        Ok((Some(t.outcome),t.settlement.is_some()))
    }else{Ok((None,false))}
}
/// A generic tool owns its nested work. Its affirmative terminal receipt and
/// required tool product must identify this admitted request.
pub(crate) fn confirms_cancellation(raw: &[u8], reports: &protocol::observation::ObservedReports,
    trace: protocol::TraceId, id: &str) -> bool {
    let Some(terminal) = &reports.terminal_summary else { return false; };
    let outcome = terminal.outcome == ErrorOutcome::Cancelled ||
        (terminal.outcome == ErrorOutcome::Failed && terminal.settlement.is_some());
    if !outcome || terminal.code != "cancelled" || terminal.trace_id != Some(trace)
        || terminal.request_id.as_deref() != Some(id)
        || reports.terminal_for(&terminal.component, trace, Some(id), Some(1)).is_err()
    { return false; }
    decode(raw).is_ok_and(|product| product.trace_id == trace && product.request_id.as_deref() == Some(id))
}
#[cfg(test)] mod tests {
 use super::*;
 fn trace() -> protocol::correlation::TraceId { "00000000-0000-0000-0000-000000000001".parse().unwrap() }
 #[test] fn rejects_partial_or_ambiguous_products(){
  assert!(decode(b"{}\n{}\n").is_err());
  assert!(decode(b"{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"00000000-0000-0000-0000-000000000001\",\"result\":{\"x\":1,\"x\":2}}\n").is_err());
  assert!(decode(b"{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"00000000-0000-0000-0000-000000000001\",\"result\":{}}\n").is_ok());
  assert!(records(None,None,trace()).is_err());
  let report=protocol::observation::ObservedReports {
   observation_ref:protocol::report::ObservationRef{observation_id:mrc_reporting::fresh_id(),component:Some("fixture".into()),request_id:None},
   report_refs:vec![],terminal_summary:None,reporting_state:protocol::observation::ReportingState::Malformed,
   retention_state:protocol::observation::RetentionState::Disabled,observed_bytes:21,acknowledged_bytes:0,
  };
  assert!(records(Some(&report),None,trace()).is_err());
 }
}
