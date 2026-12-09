//! Public text products, kept separate from observations and retained evidence.
use crate::core_contract::Failure;
use mrc_wire_session::run;
use mrc_wire_provider::turn;
use protocol::validation::Validate;
use zeroize::Zeroizing;

pub trait TextSink: Send {
    fn emit_text(&mut self,turn:usize,delta:turn::TextDelta)->Result<(),Failure>;
}
/// Frame-sized buffering only. Deltas are validated and forwarded immediately;
/// only the unchanged terminal Turn product is retained by the adapter.
pub(crate) struct TurnStream<'a> {
    trace_id:protocol::TraceId,
    request_id:String,
    turn:usize,
    sequence:u64,
    pending:Zeroizing<Vec<u8>>,
    final_seen:bool,
    bytes:usize,
    sink:&'a mut dyn TextSink,
}
// Turn's declared public output bounds, not imports of its implementation.
const TURN_PRODUCT_LIMIT:usize=16*1024*1024;
const TURN_STREAM_LIMIT:usize=16*1024*1024;
impl<'a> TurnStream<'a> {
    pub(crate) fn new(trace_id:protocol::TraceId,request_id:String,turn:usize,sink:&'a mut dyn TextSink)->Self {
        Self {trace_id,request_id,turn,sequence:0,pending:Zeroizing::new(Vec::new()),final_seen:false,bytes:0,sink}
    }
    pub(crate) fn incomplete(&self)->bool {!self.pending.is_empty()}
    pub(crate) fn push(&mut self,chunk:&[u8],retained:&mut Zeroizing<Vec<u8>>)->Result<(),Failure> {
        let invalid=||Failure::uncertain("turn_protocol_invalid");
        for part in chunk.split_inclusive(|b|*b==b'\n') {
            if self.final_seen {return Err(invalid());}
            if self.pending.len()+part.len()>TURN_PRODUCT_LIMIT+1 {return Err(Failure::uncertain("endpoint_output_limit"));}
            self.pending.extend_from_slice(part);
            if part.last()!=Some(&b'\n') {continue;}
            let frame:turn::StreamFrame=protocol::codec::decode(&self.pending,TURN_PRODUCT_LIMIT+1).map_err(|_|invalid())?;
            if frame.0.trace_id!=self.trace_id || frame.0.request_id.as_deref()!=Some(&self.request_id) {return Err(invalid());}
            match frame.0.result {
                turn::StreamData::Delta(data)=>{
                    if data.sequence!=self.sequence+1 {return Err(invalid());}
                    self.bytes += serde_json::to_vec(&data.delta.text).expect("text JSON").len();
                    if self.bytes>TURN_STREAM_LIMIT {return Err(Failure::uncertain("endpoint_output_limit"));}
                    self.sequence=data.sequence;
                    self.sink.emit_text(self.turn,data.delta)?;
                },
                turn::StreamData::Final(_)=>{
                    // Final frames are the existing terminal product, byte for
                    // byte. No reasoning delta enters this retained evidence.
                    retained.extend_from_slice(&self.pending);
                    self.final_seen=true;
                },
            }
            self.pending.clear();
        }
        Ok(())
    }
}
/// Run-wide ordered updates; the terminal product is encoded separately.
pub struct StreamEncoder {
    trace_id:protocol::TraceId,
    request_id:Option<String>,
    run_id:String,
    sequence:u64,
    bytes:usize,
}
pub const STREAM_LIMIT:usize=32*1024*1024;
impl StreamEncoder {
    pub fn new(trace_id:protocol::TraceId,request_id:Option<String>,run_id:String)->Self {
        Self {trace_id,request_id,run_id,sequence:0,bytes:0}
    }
    pub fn encode(&mut self,turn:usize,delta:turn::TextDelta)->Result<Vec<u8>,Failure> {
        let text_bytes=serde_json::to_vec(&delta.text).expect("text JSON").len();
        let frame=run::StreamFrame {
            protocol:protocol::component::ComponentProtocol::Component,version:1,
            trace_id:self.trace_id,request_id:self.request_id.clone(),
            result:run::StreamData::Delta(run::TextUpdate {
                kind:turn::DeltaType::TextDelta,run_id:self.run_id.clone(),turn,sequence:self.sequence+1,
                timestamp_ms:crate::clock::timestamp_ms().map_err(|_|Failure::uncertain("output_encode_failed"))?,delta,
            }),
        };
        frame.validate().map_err(|_|Failure::uncertain("output_encode_failed"))?;
        let mut bytes=serde_json::to_vec(&frame).map_err(|_|Failure::uncertain("output_encode_failed"))?;
        bytes.push(b'\n');
        if text_bytes>STREAM_LIMIT-self.bytes {return Err(Failure::uncertain("response_limit"));}
        self.sequence+=1;self.bytes+=text_bytes;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn delta()->turn::TextDelta {turn::TextDelta {channel:turn::TextChannel::Answer,phase:None,output_index:0,part_index:0,text:"Hello 界".into()}}
    #[test]
    fn encoder_preserves_channels_and_counts_across_turns() {
        let mut encoder=StreamEncoder::new("12345678-1234-4234-8234-123456789abc".parse().unwrap(),Some("run-1".into()),"a".repeat(32));
        for n in 1..=2 {
            let bytes=encoder.encode(n,delta()).unwrap();let frame:run::StreamFrame=protocol::codec::decode(&bytes,65536).unwrap();
            let run::StreamData::Delta(update)=frame.result else {panic!("delta")};
            assert_eq!(update.turn,n);assert_eq!(update.sequence,n as u64);assert_eq!(update.delta.text,"Hello 界");
        }
        assert_eq!(encoder.encode(0,delta()).unwrap_err().code,"output_encode_failed");
    }
    #[test]
    fn stream_bound_fails_without_consuming_sequence_or_disguising_completion() {
        let mut encoder=StreamEncoder::new("12345678-1234-4234-8234-123456789abc".parse().unwrap(),None,"a".repeat(32));
        encoder.bytes=STREAM_LIMIT;
        assert_eq!(encoder.encode(1,delta()).unwrap_err().code,"response_limit");assert_eq!(encoder.sequence,0);
    }
}
