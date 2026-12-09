//! Synthetic acceptance producer: two failed attempts followed by a successful exchange.
use mrc_reporting::{Reporter,report::*};
use std::io::{self,Write};
fn main()->io::Result<()>{
 let trace=std::env::args().nth(1).ok_or_else(||io::Error::other("trace UUID required"))?.parse().map_err(io::Error::other)?;
 let c=Reporter::new("mrc-error-fixture",env!("CARGO_PKG_VERSION")).context(Some(trace),Some(mrc_reporting::fresh_id()),Some("synthetic_attempts".into()));
 for attempt in 1..=2{
  let mut h=c.header(Level::Error,Disposition::Observation,"attempt_failed","Synthetic upstream failure",serde_json::json!({"attempt":attempt,"native":{"http_status":503}}).as_object().unwrap().clone())?;
  h.attachments=Some(vec![Attachment{name:"body".into(),source:"synthetic.response.body".into(),media_type:"application/octet-stream".into(),representation:Representation::ObservedBytes,transformations:None}]);
  let mut r=c.emit(h)?;let mut body=r.attachment("body")?;let bytes:Vec<u8>=(0..150_000).map(|n|(n%256)as u8).collect();body.write_all(&bytes)?;body.finish(true,EndedBy::Eof,Some(bytes.len()as u64))?;
 }
 let result=serde_json::json!({"protocol":"mrc-component","version":1,"trace_id":trace,"result":{"completed":true}});
 let mut out=io::stdout().lock();serde_json::to_writer(&mut out,&result)?;out.write_all(b"\n")
}
