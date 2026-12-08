//! Required reports and independently selected small diagnostic projections.
use crate::{contract::Outcome,publication::Publisher};
use std::io;
pub fn report(outcome:&Outcome,id:Option<&str>,publisher:Option<&Publisher>,trace_id:Option<mrc_discovery_protocol::TraceId>)->io::Result<()> {
 let record=outcome.record(id,trace_id,crate::clock::timestamp_ms()?);
 let reporter=mrc_reporting::Reporter::new("mrc-context",env!("CARGO_PKG_VERSION"));
 let emitted=reporter.emit(record)?;
 if let Some(publisher)=publisher {publisher.emit(mrc_discovery_protocol::output::Kind::Error,&mrc_reporting::projection(emitted.header()));}
 Ok(())
}
pub fn finish(outcome:Outcome,id:Option<&str>,publisher:Option<&Publisher>,trace_id:Option<mrc_discovery_protocol::TraceId>)->u8 {
 if report(&outcome,id,publisher,trace_id).is_err()||mrc_reporting::delivery_failed()||outcome.code=="output_delivery_failed"{3}else if outcome.rejected(){2}else{1}
}
