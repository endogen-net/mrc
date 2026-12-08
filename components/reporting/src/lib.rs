//! First-hand reporting. No archive, Output, State, or observer dependency.
use protocol::{report::*, message::{ErrorOutcome, Settlement}, validation::Validate};
use serde_json::{Value, Map, json};
use std::{io::{self, Write}, sync::{Arc, Mutex, OnceLock}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
pub use protocol::report;

static DELIVERY_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// A failed required stderr write cannot be cleared by a later successful report.
pub fn delivery_failed()->bool{DELIVERY_FAILED.load(std::sync::atomic::Ordering::Relaxed)}
static INSTANCE: OnceLock<String> = OnceLock::new();
static STDERR: OnceLock<Arc<Mutex<Box<dyn Write + Send>>>> = OnceLock::new();
pub fn instance_id() -> &'static str {INSTANCE.get_or_init(||uuid::Uuid::new_v4().to_string())}
pub fn fresh_id() -> String {uuid::Uuid::new_v4().to_string()}

/// A frame is serialized under one process-wide lock. No-progress deadlines
/// restart after each successful partial write, not after each entire report.
struct Stderr;
impl Write for Stderr {
    fn write(&mut self, bytes:&[u8])->io::Result<usize>{
        let flags=unsafe{libc::fcntl(2,libc::F_GETFL)};
        if flags<0{return Err(io::Error::last_os_error());}
        if unsafe{libc::fcntl(2,libc::F_SETFL,flags|libc::O_NONBLOCK)}<0{return Err(io::Error::last_os_error());}
        let result=(||{
            let mut offset=0;let mut progress=Instant::now();
            while offset<bytes.len(){
                let n=unsafe{libc::write(2,bytes[offset..].as_ptr().cast(),bytes.len()-offset)};
                if n>0 {offset+=n as usize;progress=Instant::now();continue;}
                if n==0{return Err(io::Error::new(io::ErrorKind::WriteZero,"stderr write returned zero"));}
                let e=io::Error::last_os_error();
                if !matches!(e.kind(),io::ErrorKind::Interrupted|io::ErrorKind::WouldBlock){return Err(e);}
                if progress.elapsed()>=Duration::from_secs(5){return Err(io::Error::new(io::ErrorKind::TimedOut,"stderr made no progress for five seconds"));}
                let mut p=libc::pollfd{fd:2,events:libc::POLLOUT,revents:0};
                let n=unsafe{libc::poll(&mut p,1,20)};
                if n<0 && io::Error::last_os_error().kind()!=io::ErrorKind::Interrupted{return Err(io::Error::last_os_error());}
            }Ok(offset)
        })();
        let restored=unsafe{libc::fcntl(2,libc::F_SETFL,flags)};
        if restored<0 && result.is_ok(){return Err(io::Error::last_os_error());}result
    }
    fn flush(&mut self)->io::Result<()>{Ok(())}
}
#[derive(Clone)]
pub struct Reporter {component:String, version:String, instance:String, required:bool, writer:Arc<Mutex<Box<dyn Write+Send>>>}
impl Reporter {
    pub fn new(component:impl Into<String>,version:impl Into<String>)->Self{
        Self{component:component.into(),version:version.into(),instance:instance_id().into(),required:true,writer:STDERR.get_or_init(||Arc::new(Mutex::new(Box::new(Stderr)))).clone()}
    }
    /// An explicit writer is useful to embedding applications and contract tests.
    pub fn with_writer(component:impl Into<String>,version:impl Into<String>,writer:impl Write+Send+'static)->Self{
        Self{component:component.into(),version:version.into(),instance:instance_id().into(),required:false,writer:Arc::new(Mutex::new(Box::new(writer)))}
    }
    pub fn context(&self,trace_id:Option<protocol::TraceId>,request_id:Option<String>,operation:Option<String>)->Context{
        Context{reporter:self.clone(),trace_id,request_id,operation}
    }
    fn frame(&self,frame:&Frame)->io::Result<()>{
        let result=(|| {
            let mut bytes=protocol::codec::encode(frame,FRAME_BYTES-1).map_err(io::Error::other)?;bytes.push(b'\n');
            self.writer.lock().map_err(|_|io::Error::other("report writer poisoned"))?.write_all(&bytes)
        })();
        if result.is_err()&&self.required{DELIVERY_FAILED.store(true,std::sync::atomic::Ordering::Relaxed);}result
    }
    /// Emits a validated immutable header. Oversized owner facts are transferred
    /// through the same evidence framing as binary attachments, never shortened.
    pub fn emit(&self,header:Report)->io::Result<ReportWriter>{
        let result=self.emit_header(header);if result.is_err()&&self.required{DELIVERY_FAILED.store(true,std::sync::atomic::Ordering::Relaxed);}result
    }
    fn emit_header(&self,mut header:Report)->io::Result<ReportWriter>{
        header.validate().map_err(io::Error::other)?;
        if header.component!=self.component || header.component_version!=self.version || header.instance_id!=self.instance {
            return Err(io::Error::new(io::ErrorKind::InvalidInput,"report belongs to a different emitter"));
        }
        let large=serde_json::to_vec(&header).map_err(io::Error::other)?.len()+1>FRAME_BYTES;
        let facts=if large {
            let bytes=serde_json::to_vec(&header.facts).map_err(io::Error::other)?;
            header.facts=Map::new();
            let attachments=header.attachments.get_or_insert_with(Vec::new);
            if attachments.iter().any(|a|a.name=="owner_facts"){return Err(io::Error::other("reserved oversized facts attachment name already used"));}
            attachments.push(Attachment{name:"owner_facts".into(),source:"owner.facts".into(),media_type:"application/json".into(),representation:Representation::SerializedFacts,transformations:Some(vec!["json_serialization".into()])});Some(bytes)
        }else{None};
        self.frame(&Frame::Report(header.clone()))?;
        let mut writer=ReportWriter{reporter:self.clone(),header,opened:std::collections::HashSet::new()};
        if let Some(bytes)=facts {let mut attachment=writer.attachment("owner_facts")?;attachment.write_all(&bytes)?;attachment.finish(true,EndedBy::Eof,Some(bytes.len() as u64))?;}
        Ok(writer)
    }
}
#[derive(Clone)]
pub struct Context {reporter:Reporter,trace_id:Option<protocol::TraceId>,request_id:Option<String>,operation:Option<String>}
impl Context {
    pub fn component(&self)->&str{&self.reporter.component}
    pub fn header(&self,level:Level,disposition:Disposition,code:impl Into<String>,message:impl Into<String>,facts:Map<String,Value>)->io::Result<Report>{
        let ms=SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_millis();
        let timestamp_ms=i64::try_from(ms).map_err(io::Error::other)?;
        Ok(Report{protocol:ReportProtocol::Message,version:VERSION,record:ReportRecord::Report,report_id:fresh_id(),instance_id:self.reporter.instance.clone(),component:self.reporter.component.clone(),component_version:self.reporter.version.clone(),timestamp_ms,trace_id:self.trace_id,request_id:self.request_id.clone(),operation:self.operation.clone(),level,disposition,code:code.into(),message:message.into(),facts_version:1,facts,causes:None,related:None,dependencies:None,outcome:None,settlement:None,attachments:None,build_id:None})
    }
    pub fn emit(&self,header:Report)->io::Result<ReportWriter>{self.reporter.emit(header)}
    /// Emit owner-approved bytes with the standard exact-byte attachment framing.
    pub fn bytes(&self,mut header:Report,attachment:Attachment,bytes:&[u8],source_complete:bool,ended_by:EndedBy)->io::Result<ReportWriter>{
        let name=attachment.name.clone();header.attachments.get_or_insert_with(Vec::new).push(attachment);
        let mut report=self.emit(header)?;let mut writer=report.attachment(&name)?;writer.write_all(bytes)?;
        writer.finish(source_complete,ended_by,Some(bytes.len() as u64))?;Ok(report)
    }
    /// A consumer reports its own validation failure; stdout is never subscribed
    /// to by the archive. The caller explicitly excludes credential products and
    /// supplies the observed source termination; a captured prefix is not EOF.
    pub fn rejected_product(&self,reference:ObservationRef,error:&protocol::codec::DecodeError,bytes:Option<(&[u8],EndedBy)>)->io::Result<String>{
        self.rejected_product_with_secrets(reference,error,bytes,&[])
    }
    /// Owners that supplied credentials to a dependency must exclude those known
    /// values from their own rejected-product evidence and native decoder message.
    pub fn rejected_product_with_secrets(&self,reference:ObservationRef,error:&protocol::codec::DecodeError,bytes:Option<(&[u8],EndedBy)>,secrets:&[Vec<u8>])->io::Result<String>{
        fn redact(bytes:&[u8],secrets:&[Vec<u8>])->io::Result<Vec<u8>>{
            let mut result=Vec::new();let mut redactor=Redactor::json_strings(secrets.to_vec())?;
            redactor.push(bytes,&mut result)?;redactor.finish(&mut result)?;Ok(result)
        }
        fn facts_redact(value:&mut Value,secrets:&[Vec<u8>])->io::Result<()>{
            match value {
                Value::String(text)=>*text=String::from_utf8(redact(text.as_bytes(),secrets)?).map_err(io::Error::other)?,
                Value::Array(values)=>for value in values{facts_redact(value,secrets)?;},
                Value::Object(values)=>for value in values.values_mut(){facts_redact(value,secrets)?;},
                _=>{}
            }Ok(())
        }
        let mut facts=if bytes.is_some(){native_facts(error)}else{Map::new()};
        for value in facts.values_mut(){facts_redact(value,secrets)?;}
        facts.insert("validation".into(),error.location());
        if bytes.is_none(){facts.insert("source_excluded".into(),json!({"source":"dependency.stdout","reason":"credential-bearing product; source bytes and value-bearing native message excluded"}));}
        let mut header=self.header(Level::Error,Disposition::Observation,"dependency_product_invalid","Dependency product failed validation",facts)?;
        header.dependencies=Some(vec![reference]);
        let report=if let Some((bytes,ended_by))=bytes{
            header.attachments=Some(vec![Attachment{name:"rejected_product".into(),source:"dependency.stdout".into(),media_type:"application/octet-stream".into(),representation:Representation::ObservedBytes,transformations:(!secrets.is_empty()).then(||vec!["known credentials removed; literal and JSON-escaped forms".into()])}]);
            let mut report=self.emit(header)?;let mut attachment=report.attachment("rejected_product")?;
            attachment.write_all(&redact(bytes,secrets)?)?;attachment.finish(ended_by==EndedBy::Eof,ended_by,Some(bytes.len()as u64))?;report
        }else{self.emit(header)?};
        Ok(report.id().into())
    }
    pub fn error(&self,code:&str,message:&str,mut facts:Map<String,Value>,outcome:Option<ErrorOutcome>,uncertain:bool)->io::Result<ReportWriter>{
        if outcome.is_none()&&uncertain{facts.insert("effects_uncertain".into(),Value::Bool(true));}
        let mut header=self.header(Level::Error,if outcome.is_some(){Disposition::Terminal}else{Disposition::Observation},code,message,facts)?;
        header.outcome=outcome;header.settlement=(uncertain&&outcome.is_some()).then_some(Settlement::Uncertain);self.emit(header)
    }
}
#[must_use = "declared attachments must be written and explicitly finished"]
pub struct ReportWriter {reporter:Reporter,header:Report,opened:std::collections::HashSet<String>}
impl ReportWriter {
    pub fn id(&self)->&str{&self.header.report_id}
    pub fn header(&self)->&Report{&self.header}
    pub fn attachment(&mut self,name:&str)->io::Result<EvidenceWriter>{
        if !self.header.attachments.as_ref().is_some_and(|a|a.iter().any(|a|a.name==name)) || !self.opened.insert(name.into()){return Err(io::Error::other("undeclared or already opened attachment"));}
        Ok(EvidenceWriter{reporter:self.reporter.clone(),report_id:self.header.report_id.clone(),name:name.into(),offset:0,digest:Sha256::new(),failed:false})
    }
}
#[must_use = "finish establishes emitted length, digest, and source coverage"]
pub struct EvidenceWriter {reporter:Reporter,report_id:String,name:String,offset:u64,digest:Sha256,failed:bool}
impl Write for EvidenceWriter {
    fn write(&mut self,bytes:&[u8])->io::Result<usize>{
        if self.failed{return Err(io::Error::other("evidence delivery already failed"));}
        let n=bytes.len().min(CHUNK_BYTES);if n==0{return Ok(0);}
        let end=self.offset.checked_add(n as u64).ok_or_else(||io::Error::other("evidence length overflow"))?;
        let frame=Frame::Evidence(Evidence{protocol:ReportProtocol::Message,version:VERSION,record:EvidenceRecord::Evidence,report_id:self.report_id.clone(),name:self.name.clone(),offset:self.offset,data_base64:STANDARD.encode(&bytes[..n])});
        if let Err(e)=self.reporter.frame(&frame){self.failed=true;return Err(e);}
        self.digest.update(&bytes[..n]);self.offset=end;Ok(n)
    }
    fn flush(&mut self)->io::Result<()>{Ok(())}
}
impl EvidenceWriter {
    pub fn finish(self,source_complete:bool,ended_by:EndedBy,source_bytes_observed:Option<u64>)->io::Result<()>{
        if self.failed{return Err(io::Error::other("cannot finish failed evidence delivery"));}
        self.reporter.frame(&Frame::End(EvidenceEnd{protocol:ReportProtocol::Message,version:VERSION,record:EndRecord::End,report_id:self.report_id,name:self.name,bytes_emitted:self.offset,sha256:format!("{:x}",self.digest.finalize()),source_complete,ended_by,source_bytes_observed}))
    }
}
/// Native facts are data. The owner supplies safe operation context separately.
pub fn io_facts(error:&io::Error)->Map<String,Value>{
    let mut facts=json!({"native":{"message":error.to_string(),"kind":format!("{:?}",error.kind())}});
    if let Some(errno)=error.raw_os_error(){facts["native"]["errno"]=json!(errno);}
    #[cfg(feature="sqlite")]
    if let Some(sqlite)=error.get_ref().and_then(|e|e.downcast_ref::<crate::sqlite::Failure>()){facts["sqlite"]=json!(sqlite.facts);}
    let mut chain=Vec::new();let mut source=std::error::Error::source(error);
    while let Some(error)=source {
        let mut item=json!({"message":error.to_string()});
        #[cfg(feature="sqlite")]
        if let Some(sqlite)=error.downcast_ref::<crate::sqlite::Failure>() {item["sqlite"]=json!(sqlite.facts);}
        if let Some(native)=error.downcast_ref::<io::Error>() {item["kind"]=json!(format!("{:?}",native.kind()));if let Some(errno)=native.raw_os_error(){item["errno"]=json!(errno);}}
        chain.push(item);source=error.source();
    }
    if !chain.is_empty(){facts["native"]["sources"]=json!(chain);}
    facts.as_object().unwrap().clone()
}
/// Redacts explicitly known byte secrets across arbitrarily split source chunks.
/// It does not claim to identify encoded or unknown secrets.
pub struct Redactor {
    secrets:Vec<Vec<u8>>,longest:usize,json_escapes:bool,
    source:Vec<u8>,units:std::collections::VecDeque<(Vec<u8>,Vec<u8>)>,decoded_bytes:usize,
}
impl Redactor {
    pub fn new(secrets:Vec<Vec<u8>>)->io::Result<Self>{Self::configured(secrets,false)}
    /// Provider-owned JSON string evidence can spell a known credential with
    /// mixed literal bytes and JSON escapes. Preserve every unmatched raw unit;
    /// this does not discover unknown secrets or decode arbitrary encodings.
    pub fn json_strings(secrets:Vec<Vec<u8>>)->io::Result<Self>{Self::configured(secrets,true)}
    fn configured(mut secrets:Vec<Vec<u8>>,json_escapes:bool)->io::Result<Self>{
        if secrets.iter().any(Vec::is_empty){return Err(io::Error::other("empty secret"));}
        secrets.sort_by_key(|s|std::cmp::Reverse(s.len()));secrets.dedup();
        let longest=secrets.iter().map(Vec::len).max().unwrap_or(1);
        Ok(Self{secrets,longest,json_escapes,source:Vec::new(),units:Default::default(),decoded_bytes:0})
    }
    pub fn push(&mut self,bytes:&[u8],output:&mut impl Write)->io::Result<()>{self.source.extend_from_slice(bytes);self.consume(false,output)}
    pub fn finish(mut self,output:&mut impl Write)->io::Result<()>{self.consume(true,output)}
    fn consume(&mut self,end:bool,output:&mut impl Write)->io::Result<()>{
        let mut offset=0;let mut emitted=Vec::with_capacity(CHUNK_BYTES);
        while offset<self.source.len(){
            let bytes=&self.source[offset..];let mut count=1;let mut decoded=vec![bytes[0]];
            if self.json_escapes&&bytes[0]==b'\\'{
                if bytes.len()<2&&!end{break;}
                let escaped_prefix=if bytes.get(1)==Some(&b'\\'){2}else{1};
                if bytes.len()<=escaped_prefix&&!end{break;}
                if bytes.get(escaped_prefix)==Some(&b'u'){
                    let width=escaped_prefix+5;
                    if bytes.len()<width&&!end{break;}
                    if bytes.len()>=width {
                        if let Ok(hex)=std::str::from_utf8(&bytes[escaped_prefix+1..width]){
                            if let Ok(code)=u32::from_str_radix(hex,16){if let Some(character)=char::from_u32(code){
                                let mut encoded=[0;4];decoded=character.encode_utf8(&mut encoded).as_bytes().to_vec();count=width;
                            }}
                        }
                    }
                }else if let Some(byte)=bytes.get(1){
                    let escaped=match byte{b'"'=>Some(b'"'),b'/'=>Some(b'/'),b'b'=>Some(8),b'f'=>Some(12),b'n'=>Some(b'\n'),b'r'=>Some(b'\r'),b't'=>Some(b'\t'),_=>None};
                    // Leave backslash-backslash as two source units so nested
                    // JSON string escapes can still match known credentials.
                    if let Some(byte)=escaped{decoded=vec![byte];count=2;}
                }
            }
            self.decoded_bytes+=decoded.len();self.units.push_back((decoded,bytes[..count].to_vec()));offset+=count;
            self.drain(false,&mut emitted)?;if emitted.len()>=CHUNK_BYTES{output.write_all(&emitted)?;emitted.clear();}
        }
        self.source.drain(..offset);
        if end{self.drain(true,&mut emitted)?;}output.write_all(&emitted)?;Ok(())
    }
    fn drain(&mut self,end:bool,output:&mut impl Write)->io::Result<()>{
        while !self.units.is_empty()&&(end||self.decoded_bytes>=self.longest){
            let matched=self.secrets.iter().find_map(|secret|{
                let mut length=0;let mut count=0;
                for(decoded,_)in &self.units{
                    if length+decoded.len()>secret.len()||secret[length..length+decoded.len()]!=decoded[..]{return None;}
                    length+=decoded.len();count+=1;if length==secret.len(){return Some(count);}
                }None
            });
            if let Some(count)=matched{
                output.write_all(b"[credential omitted]")?;
                for _ in 0..count{self.decoded_bytes-=self.units.pop_front().unwrap().0.len();}
            }else{let(decoded,raw)=self.units.pop_front().unwrap();self.decoded_bytes-=decoded.len();output.write_all(&raw)?;}
        }Ok(())
    }
}

/// Deliberately small live presentation. Evidence is only emitted on stderr.
pub fn projection(report:&Report)->Value {
    let mut value=json!({"report_id":report.report_id,"component":report.component,"instance_id":report.instance_id,"level":report.level,"code":report.code,"message":report.message});
    if let Some(trace)=report.trace_id {value["trace_id"]=json!(trace);}
    if let Some(id)=&report.request_id {value["request_id"]=json!(id);}
    if let Some(outcome)=report.outcome {value["outcome"]=json!(outcome);}
    if let Some(settlement)=report.settlement {value["settlement"]=json!(settlement);}
    value
}

#[cfg(feature="sqlite")]
pub mod sqlite;

/// Generic native facts for owners whose errors cannot carry credential payloads.
/// Credential owners must use their explicit safe representations instead.
pub fn native_facts(error:&(dyn std::error::Error+'static))->Map<String,Value>{
 if let Some(error)=error.downcast_ref::<io::Error>(){return io_facts(error);}
 let mut facts=json!({"native":{"message":error.to_string()}});
 if let Some(error)=error.downcast_ref::<serde_json::Error>(){facts["native"]["line"]=json!(error.line());facts["native"]["column"]=json!(error.column());facts["native"]["category"]=json!(format!("{:?}",error.classify()));}
 let mut sources=Vec::new();let mut source=error.source();while let Some(error)=source{let mut value=json!({"message":error.to_string()});if let Some(error)=error.downcast_ref::<io::Error>(){value=json!(io_facts(error));}sources.push(value);source=error.source();}
 if !sources.is_empty(){facts["native"]["sources"]=json!(sources);}facts.as_object().unwrap().clone()
}
