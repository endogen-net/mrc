//! One prepared interaction. Entry owns framing, signals and channel delivery.
#[cfg(not(target_os = "linux"))]
compile_error!("mrc-run supports Linux only");
use protocol::message::{ErrorCode, ErrorOutcome};
use mrc_run::{composition, connectivity, contract, core_contract::Failure,
    observation::{Event, Observer}, protocol::Response, records::{Records,deliver}};
use std::io::Read;
use tokio::{io::{AsyncBufReadExt, BufReader},signal::unix::{SignalKind,signal}};
use tokio_util::sync::CancellationToken;
struct Output { connection: Option<connectivity::Connection>, run_id:String }
struct TextOutput { encoder:mrc_run::text::StreamEncoder,publisher:mrc_run::publication::Publisher,delivery:protocol::output::ResultDelivery }
impl mrc_run::text::TextSink for TextOutput {
    fn emit_text(&mut self,turn:usize,delta:protocol::interfaces::turn::TextDelta)->Result<(),Failure> {
        let bytes=match self.encoder.encode(turn,delta) {Ok(bytes)=>bytes,Err(_) if self.delivery==protocol::output::ResultDelivery::Targets=>return Ok(()),Err(error)=>return Err(error)};
        let value:serde_json::Value=serde_json::from_slice(&bytes).expect("encoded text");
        self.publisher.emit(protocol::output::Kind::Text,&value);
        if self.delivery==protocol::output::ResultDelivery::Stdout {deliver(1,&bytes).map_err(|e|native("output_delivery_failed","write_stream",&e,None,None,false))}else{Ok(())}
    }
}
impl Observer for Output {
    fn emit(&mut self,event:Event<'_>) {
        if let Some(c)=&mut self.connection { c.publish(&serde_json::json!({"run_id":self.run_id,"event_data":event})); }
    }
}
fn native(code:&'static str,phase:&str,error:&std::io::Error,trace:Option<protocol::TraceId>,request:Option<String>,uncertain:bool)->Failure {
    let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(trace,request,None);
    let mut facts=mrc_reporting::io_facts(error);facts.insert("phase".into(),serde_json::json!(phase));
    let id=context.error(code,"Run boundary failed",facts,None,uncertain).ok().map(|r|r.id().to_owned());
    let mut failure=Failure::new(code).caused(id);failure.uncertain=uncertain;failure
}
fn identity() -> Result<String,Failure> {
    let mut bytes=[0;16];
    std::fs::File::open("/dev/urandom").and_then(|mut f|f.read_exact(&mut bytes)).map_err(|e|native("identity_failed","random_identity",&e,None,None,false))?;
    bytes[6]=(bytes[6]&0x0f)|0x40;bytes[8]=(bytes[8]&0x3f)|0x80;
    Ok(bytes.iter().map(|b|format!("{b:02x}")).collect())
}
async fn perform(cancel:&CancellationToken, output:&mut Output, records:&mut Records) -> Result<Response,Failure> {
    let mut bytes=zeroize::Zeroizing::new(Vec::new());
    let mut stdin=BufReader::new(tokio::io::stdin());
    loop {
        let available=tokio::select! {biased;
            _=cancel.cancelled()=>return Err(Failure::new("cancelled")),
            r=stdin.fill_buf()=>r.map_err(|e|native("input_read_failed","read_stdin",&e,None,None,false))?,
        };
        if available.is_empty() {return Err(Failure::new("input_incomplete"));}
        let newline=available.iter().position(|b|*b==b'\n');
        let count=newline.unwrap_or(available.len());
        if bytes.len()+count>contract::INPUT_LIMIT {return Err(Failure::new("input_limit"));}
        bytes.extend_from_slice(&available[..count]);
        stdin.consume(count+usize::from(newline.is_some()));
        if newline.is_some() {break;}
    }
    let request=match contract::decode(&bytes) {
        Ok(r)=>r,
        Err(r)=> {records.trace_id=r.trace_id; records.request_id=r.request_id; return Err(r.failure);}
    };
    records.trace_id=Some(request.trace_id);
    records.request_id=request.request_id.clone();
    let run_id=identity()?;
    output.run_id=run_id.clone();
    records.instance_id=mrc_reporting::instance_id().into();
    records.select(&request.output_targets,request.result_delivery);
    output.connection=connectivity::Connection::attempt(&request.output_targets,&records.instance_id,request.trace_id).await;
    if request.output_mode==protocol::interfaces::turn::OutputMode::Stream || request.output_targets.iter().any(|t|t.selects_surface("mrc-run",protocol::output::Kind::Text,"text")) {
        let mut text=TextOutput{encoder:mrc_run::text::StreamEncoder::new(request.trace_id,request.request_id.clone(),run_id.clone()),publisher:mrc_run::publication::Publisher::new(&request.output_targets,request.trace_id,"mrc-run",&records.instance_id),delivery:if request.output_mode==protocol::interfaces::turn::OutputMode::Stream{request.result_delivery}else{protocol::output::ResultDelivery::Targets}};
        Ok(composition::run_with_text(request,run_id,cancel,output,Some(&mut text)).await)
    } else {Ok(composition::run(request,run_id,cancel,output).await)}
}
fn failure_exit(records:&mut Records,f:Failure) -> i32 {
    records.causes.extend(f.links.causes);records.dependencies.extend(f.links.dependencies);
    let rejected=matches!(f.code,"input_invalid"|"input_incomplete"|"input_limit"|"observation_invalid"|"error_socket_invalid");
    let outcome=if rejected {ErrorOutcome::Rejected} else if f.code=="cancelled"&&!f.uncertain {ErrorOutcome::Cancelled} else {ErrorOutcome::Failed};
    if records.error(f.code.parse().expect("defined wire error code"),mrc_run::core_contract::failure_message(f.code),outcome,f.uncertain,None).is_err() {3} else if rejected {2} else {1}
}
fn main() {
 if let Err(code)=mrc_invocation::observation::initialize("mrc-run",env!("CARGO_PKG_VERSION")){std::process::exit(code);}

    match contract::invocation() {
        contract::Invocation::Describe=> {
            let mut records=Records::new();
            let mut bytes=serde_json::to_vec(&contract::discovery()).expect("static discovery");bytes.push(b'\n');
            if let Err(error)=deliver(1,&bytes) {let _=records.error(ErrorCode::OutputDeliveryFailed,mrc_run::core_contract::failure_message("output_delivery_failed"),ErrorOutcome::DeliveryFailed,false,Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))));std::process::exit(3);}
        }
        contract::Invocation::Invoke=> {
            // Tokio stdin uses a blocking reader that cannot be cancelled. Keep
            // runtime alive until process exit; do not wait for its stdin worker.
            let runtime=match tokio::runtime::Runtime::new(){Ok(runtime)=>runtime,Err(error)=>{let _=Records::new().error(ErrorCode::SignalSetupFailed,"Could not initialize the Run runtime",ErrorOutcome::Failed,false,Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))));std::process::exit(if mrc_reporting::delivery_failed(){3}else{1});}};
            let code=runtime.block_on(run());std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});
        },
    }
}
async fn run() -> i32 {
    let started=std::time::Instant::now();
    let mut records=Records::new();
    let cancel=CancellationToken::new();
    let (mut term,mut int)=match (signal(SignalKind::terminate()),signal(SignalKind::interrupt())) {
        (Ok(t),Ok(i))=>(t,i), (Err(error),_)|(_,Err(error))=>{let _=records.error(ErrorCode::SignalSetupFailed,mrc_run::core_contract::failure_message("signal_setup_failed"),ErrorOutcome::Failed,false,Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))));return if mrc_reporting::delivery_failed(){3}else{1};},
    };
    let c=cancel.clone();
    let signals=tokio::spawn(async move {tokio::select!{_=term.recv()=>{},_=int.recv()=>{}};c.cancel();});
    let mut output=Output {connection:None,run_id:String::new()};
    let mut out=match perform(&cancel,&mut output,&mut records).await {
        Ok(o)=>o, Err(f)=>{signals.abort();return failure_exit(&mut records,f);}
    };
    signals.abort();
    let bytes=match mrc_run::output::encode(&mut out) {
        Ok(b)=>b, Err(f)=>return failure_exit(&mut records,f),
    };
    let mut exit=0;
    let application_outcome=out.settlement.is_none() && out.error.as_ref().is_some_and(|e|matches!(e.code,"turn_limit"|"tool_call_limit"|"cancelled"|"provider_failed"));
    records.observation_only=application_outcome;
    if let Some(error)=&out.error {
        let outcome=if error.code=="output_delivery_failed" {ErrorOutcome::DeliveryFailed} else {match out.status {"cancelled"=>ErrorOutcome::Cancelled,"limit"=>ErrorOutcome::Limit,_=>ErrorOutcome::Failed}};
        let mut details=match &out.result {
            Some(mrc_run::protocol::ResponseResult::Complete(r))=>Some(serde_json::json!({"turns":r.turns,"tool_calls_completed":r.tool_calls_completed,"stage":r.error_details,"recording":r.recording})),
            Some(mrc_run::protocol::ResponseResult::Undeliverable(r))=>Some(serde_json::json!({"turns":r.turns,"tool_calls_completed":r.tool_calls_completed,"recording":r.recording})),
            _=>None,
        };
        if out.cancel_work_stopped && error.code=="cancelled" && let Some(value)=details.as_mut() {
            value[protocol::interfaces::run::CANCEL_WORK_STOPPED]=serde_json::json!(true);
        }
        records.causes=out.links.causes.clone();records.dependencies=out.links.dependencies.clone();
        exit=if records.error(error.code.parse().expect("defined wire error code"),error.message,outcome,out.settlement.is_some(),details).is_err()||exit==3{3}else if application_outcome{0}else{1};
    }
    if out.error.as_ref().is_some_and(|error|error.code=="output_delivery_failed") {exit=3;}
    // Rejection has no product; produced partial results are explicitly incomplete.
    if out.result.is_some() && let Err(error)=records.deliver_product(&bytes) {
        records.observation_only=false;
        let mut facts=mrc_reporting::io_facts(&error);facts.insert("production_completed".into(),serde_json::json!(out.status=="completed"));
        let _=records.error(ErrorCode::OutputDeliveryFailed,mrc_run::core_contract::failure_message("output_delivery_failed"),ErrorOutcome::DeliveryFailed,out.settlement.is_some(),Some(serde_json::Value::Object(facts)));
        return 3;
    }
    if let Some(result)=&out.result {
        let (turns,calls)=match result {
            mrc_run::protocol::ResponseResult::Complete(r)=>(r.turns,r.tool_calls_completed),
            mrc_run::protocol::ResponseResult::Undeliverable(r)=>(r.turns,r.tool_calls_completed),
        };
        output.emit(Event::Outcome {status:if exit==3 {"failed"}else{out.status},turns,tool_calls_completed:calls,error:out.error.as_ref().map(|e|e.code),effects_uncertain:out.settlement.is_some(),error_details:&None});
    }
    records.publish(protocol::output::Kind::Lifecycle,&serde_json::json!({"event":"settled","status":if exit==3 {"failed"}else{out.status},"error":out.error.as_ref().map(|e|e.code),"uncertain":out.settlement.is_some(),"elapsed_ms":started.elapsed().as_millis()}));
    exit
}
