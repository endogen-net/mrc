//! Structured stdin/stdout adapter. The library owns the complete provider interaction.
mod clock;
use protocol::message::{ErrorCode, ErrorOutcome};
#[cfg(not(target_os = "linux"))]
compile_error!("mrc-turn first slice supports Linux only");

mod discovery;
mod records;
use clap::{Parser, Subcommand};
use mrc_turn::{
    OpenAi, Outcome, Status,
    contract::Failure,
    observation::{Event, Observer},
};
use mrc_turn::{
    connectivity,
    input::{self, Input},
};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    signal::unix::{SignalKind, signal},
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;
#[derive(Parser)]
#[command(
    version,
    args_conflicts_with_subcommands = true,
    about = "One prepared authenticated model turn; never executes tools"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Perform one bounded newline-framed model request.
    Invoke,
    /// Advertise executable contracts without performing any operational work.
    #[command(disable_help_flag = true)]
    Describe {
        #[arg(long, required = true)]
        json: bool,
    },
}
struct Output {
    connection: Option<connectivity::Connection>,
    records: records::Records,
    delivery_failed: bool,
    stats: Option<serde_json::Value>,
}
// Adapter-owned terminal observations intentionally exclude replay and tool calls.
#[derive(serde::Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum TerminalEvent<'a> {
    Outcome {
        status: &'a Status,
        error: Option<&'a str>,
        settlement: &'a Option<mrc_turn::contract::Settlement>,
    },
}
impl Output {
    fn observe_outcome(&mut self, outcome: &Outcome) {
        if let Some(connection) = &mut self.connection {
            connection.publish(&TerminalEvent::Outcome {
                status: &outcome.status,
                error: outcome.error.as_ref().map(|e| e.code.as_str()),
                settlement: &outcome.settlement,
            });
        }
    }


}
struct StreamOutput {
    publisher:mrc_turn::publication::Publisher,
    delivery:protocol::output::ResultDelivery,
    encoder: mrc_turn::output::StreamEncoder,
    delivery_failed: bool,
}
impl mrc_turn::text::TextSink for StreamOutput {
    fn required_delivery(&self) -> bool { self.delivery == protocol::output::ResultDelivery::Stdout }
    fn emit(&mut self, delta: &mrc_wire_provider::turn::TextDelta) -> Result<(), Failure> {
        let lines=clock::timestamp_ms().map_err(|_| Failure::uncertain("output_encode_failed")).and_then(|time|self.encoder.encode(delta,time));
        let lines=match lines {Ok(lines)=>lines,Err(_) if self.delivery==protocol::output::ResultDelivery::Targets=>return Ok(()),Err(error)=>return Err(error)};
        for line in lines {
            let value:serde_json::Value=serde_json::from_slice(&line).expect("encoded update");self.publisher.emit(protocol::output::Kind::Text,&value);
            if let Err(error)=if self.delivery==protocol::output::ResultDelivery::Stdout{records::deliver(1,&line)}else{Ok(())} {
                self.delivery_failed = true;
                return Err(Failure::uncertain("output_delivery_failed").native(&error));
            }
        }
        Ok(())
    }
}
fn write_json(value: &impl serde::Serialize) -> Result<(), Failure> {
    let mut line = serde_json::to_vec(value).map_err(|error| Failure::new("output_encode_failed").native(&error))?;
    line.push(b'\n');
    records::deliver(1,&line)
        .map_err(|error| Failure::new("output_delivery_failed").native(&error))
}
impl Observer for Output {
    fn emit(&mut self,event:Event<'_>) {
        let Some(connection)=&mut self.connection else{return};
        match event {
            Event::Dispatch{dispatch}=>connection.data("provider.dispatch",dispatch),
            Event::RequestStats{stats}=>{
                let mut stats=stats.clone();
                stats["request_id"]=serde_json::json!(self.records.request_id);
                connection.data("turn.stats",&stats);
                self.stats=Some(stats);
            },
            Event::Stream{object}=>connection.data("provider.event",&mrc_wire_provider::turn::readable_provider_data(object)),
            Event::FinalResponse{response,context}=>{
                connection.data("provider.response",&mrc_wire_provider::turn::readable_provider_data(response));
                if let Some(stats)=&mut self.stats {
                    let fields = stats.as_object_mut().expect("request statistics");
                    fields.remove("compaction");
                    fields.remove("reasoning_removed");
                    fields.extend(context);
                    stats["usage"]=mrc_turn::observation::usage_summary(response);
                    stats["response_status"]=response.get("status").cloned().unwrap_or(serde_json::Value::Null);
                    connection.data("turn.stats",stats);
                }
            },
            Event::Error{report_id,code}=>connection.data("provider.error",&serde_json::json!({"report_id":report_id,"code":code})),
            Event::Http{status,headers}=>connection.data("provider.http",&serde_json::json!({"status":status,"headers":headers})),
            Event::Retry{attempt,delay_seconds,reason,provider_delay_seconds,report_id}=>{
                let facts=serde_json::json!({"event":"provider_retry_wait","attempt":attempt,
                    "delay_seconds":delay_seconds,"provider_delay_seconds":provider_delay_seconds,
                    "reason":reason,"report_id":report_id});
                connection.data("provider.retry",&facts);
                connection.publish(&facts);
            },
        }
    }
}
async fn prepare(
    _cli: &Cli,
    cancel: &CancellationToken,
    connection: &mut Option<connectivity::Connection>,
    request_id: &mut Option<String>,
    trace_id: &mut Option<protocol::correlation::TraceId>,
) -> Result<Input, Failure> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut stdin =
        BufReader::new(tokio::io::stdin().take(mrc_turn::definitions::MAX_INPUT_BYTES + 2));
    tokio::select! { biased;
        _=cancel.cancelled()=>return Err(Failure::new("cancelled")),
        r=stdin.read_until(b'\n', &mut bytes)=>{r.map_err(|error| Failure::new("input_read_failed").native(&error))?;}
    }
    let terminated = bytes.last() == Some(&b'\n');
    let payload_bytes = bytes.len() - usize::from(terminated);
    if payload_bytes as u64 > mrc_turn::definitions::MAX_INPUT_BYTES {
        return Err(Failure::new("input_limit"));
    }
    if !terminated {
        return Err(Failure::new("input_incomplete"));
    }
    bytes.pop();
    let i = input::decode(&bytes).map_err(|rejected| {
        *request_id = rejected.request_id; *trace_id = rejected.trace_id;
        rejected.failure
    })?;
    *request_id = i.request_id.clone(); *trace_id = Some(i.trace_id);
    *connection=connectivity::Connection::attempt(&i.output_targets,mrc_reporting::instance_id(),i.trace_id).await;
    Ok(i)
}

fn startup_failure(phase:&str,error:std::io::Error)->!{
 let context=mrc_reporting::Reporter::new("mrc-turn",env!("CARGO_PKG_VERSION")).context(None,None,None);
 let mut facts=mrc_reporting::io_facts(&error);facts.insert("phase".into(),phase.into());
 let report=context.error("startup_failed","Turn startup failed",facts,Some(ErrorOutcome::Failed),false);std::process::exit(if report.is_ok()&&!mrc_reporting::delivery_failed(){1}else{3});
}

fn main() {
    let cli=match Cli::try_parse() {
        Ok(cli)=>cli,
        Err(error) if matches!(error.kind(),clap::error::ErrorKind::DisplayHelp|clap::error::ErrorKind::DisplayVersion)=>{
            let bytes=error.to_string(); if let Err(error)=records::deliver(1,bytes.as_bytes()){let _=records::Records::new().error(ErrorCode::OutputDeliveryFailed,"Could not deliver the Turn output",ErrorOutcome::DeliveryFailed,false,Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))));std::process::exit(3);} return;
        }
        Err(_)=>{ let exit=if records::Records::new().error(ErrorCode::InvalidCli,"Invalid Turn command line",ErrorOutcome::Rejected,false,None).is_ok(){2}else{3}; std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit}); }
    };
    if matches!(cli.command, Command::Describe { .. }) {
        if let Err(error) = write_json(&discovery::describe()) {
            let delivery = error.code == "output_delivery_failed";
            let exit = if records::Records::new().error(error.code.parse().expect("defined wire error code"), "Could not deliver Turn discovery output", if delivery {ErrorOutcome::DeliveryFailed} else {ErrorOutcome::Failed}, false, Some(serde_json::Value::Object(error.facts))).is_ok() && !delivery {1} else {3};
            std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit});
        }
        return;
    }
    // Discovery/help/version exit before constructing the operational runtime.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|error|startup_failure("runtime",error))
        .block_on(operate(cli));
}
async fn operate(cli: Cli) {
    let cancel = CancellationToken::new();
    let mut term = signal(SignalKind::terminate()).unwrap_or_else(|error|startup_failure("SIGTERM_listener",error));
    let mut int = signal(SignalKind::interrupt()).unwrap_or_else(|error|startup_failure("SIGINT_listener",error));
    let c = cancel.clone();
    let signals = tokio::spawn(async move {
        tokio::select! { _=term.recv()=>{}, _=int.recv()=>{} }
        c.cancel();
    });
    let mut output = Output { connection: None, records:records::Records::new(), delivery_failed:false, stats:None };
    let mut request_id = None;
    let mut trace_id = None;
    let prepared = prepare(&cli, &cancel, &mut output.connection, &mut request_id, &mut trace_id).await;
    let rejected=prepared.as_ref().err().is_some_and(|e| !matches!(e.code,"cancelled"|"input_read_failed"));
    output.records.request_id=request_id.clone(); output.records.trace_id=trace_id;
    if let Some(connection)=&output.connection { output.records.instance_id=connection.instance_id().into(); }
    let mut stream_output = None;
    let result = match prepared {
        Ok(i) => {
            output.records.select(&i.output_targets,i.result_delivery);
            if i.output_mode == mrc_wire_provider::turn::OutputMode::Stream || i.output_targets.iter().any(|t|t.selects_surface("mrc-turn",protocol::output::Kind::Text,"text")) {
                stream_output = Some(StreamOutput {publisher:mrc_turn::publication::Publisher::new(&i.output_targets,i.trace_id,"mrc-turn",&output.records.instance_id),delivery:if i.output_mode==mrc_wire_provider::turn::OutputMode::Stream{i.result_delivery}else{protocol::output::ResultDelivery::Targets}, encoder: mrc_turn::output::StreamEncoder::new(i.trace_id, i.request_id.clone()), delivery_failed: false });
            }
            match OpenAi::new(
                i.credentials,
                Duration::from_secs(i.request_timeout_seconds),
            ) {
                Ok(mut provider) => {
                    provider.correlate(Some(i.trace_id),i.request_id.clone());
                    provider.select_compact_threshold(i.compact_threshold);
                    if let Some(source)=i.credential_source {
                        provider.select_credential_source(source,i.trace_id,i.output_targets.clone());
                    }
                    if let Some(url)=i.response_url { provider.select_response_url(url); }
                    match &mut stream_output {
                        Some(sink) => provider.turn_streaming(&i.request, &cancel, &mut output, sink).await,
                        None => provider.turn(&i.request, &cancel, &mut output).await,
                    }
                },
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    };
    let mut result=result;
    if let Err(failure)=&mut result {if failure.report_id.is_none()&&!failure.facts.is_empty(){
        let context=mrc_reporting::Reporter::new("mrc-turn",env!("CARGO_PKG_VERSION")).context(trace_id,request_id.clone(),None);
        if let Ok(report)=context.error(failure.code,"Native turn boundary failed",mrc_wire_provider::turn::readable_provider_data(&serde_json::Value::Object(failure.facts.clone())).as_object().unwrap().clone(),None,failure.uncertain){failure.report_id=Some(report.id().into());}
    }}
    let mut outcome = Outcome::from_result(result);
    outcome.request_id = request_id; outcome.trace_id = trace_id;
    signals.abort();
    let mut exit=if rejected {2}else if outcome.provider_exchange_completed() {0}else{1};
    let stream_delivery_failed = stream_output.as_ref().is_some_and(|s| s.delivery_failed);
    if stream_delivery_failed { exit = 3; }
    if !rejected && trace_id.is_some() && !stream_delivery_failed {
        match mrc_turn::output::encode(&mut outcome) {
            Ok(line)=>if let Err(error)=output.records.deliver_product(&line){
                if let Some(id)=&outcome.report_id{output.records.causes=vec![id.clone()];}
                let _=output.records.error(ErrorCode::OutputDeliveryFailed,"Could not deliver the Turn output",ErrorOutcome::DeliveryFailed,outcome.settlement.is_some(),Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))));exit=3;
            },
            Err(error)=>{let failure=Outcome::from_result(Err(error));outcome.status=failure.status;outcome.error=failure.error;exit=1;}
        }
        if exit!=3 {exit=if outcome.provider_exchange_completed(){0}else{1};}
    }
    output.observe_outcome(&outcome);
    let code=if exit==3&&!stream_delivery_failed {None}else if exit==3{Some("output_delivery_failed")}else{outcome.error.as_ref().map(|e|e.code.as_str())};
    output.records.observation_only=exit==0;
    if let Some(code)=code {
        let kind=if exit==3 {ErrorOutcome::DeliveryFailed}else if rejected {ErrorOutcome::Rejected}else{match outcome.status {Status::Cancelled=>ErrorOutcome::Cancelled,Status::Limit=>ErrorOutcome::Limit,_=>ErrorOutcome::Failed}};
        if let Some(id)=&outcome.report_id {output.records.causes=vec![id.clone()];}
        if output.records.error(code.parse().expect("defined wire error code"),&outcome.error.as_ref().expect("failed outcome").message,kind,outcome.settlement.is_some(),None).is_err(){exit=3;}
    }
    if output.delivery_failed {exit=3;}
    drop(output);
    std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit});
}

#[cfg(test)]
mod entry_tests {
    #[test]
    fn optional_text_budget_never_fails_required_provider_work() {
        use mrc_turn::text::TextSink;
        let trace="12345678-1234-4234-8234-123456789abc".parse().unwrap();
        let mut sink=super::StreamOutput{publisher:mrc_turn::publication::Publisher::new(&[],trace,"mrc-turn","test"),delivery:protocol::output::ResultDelivery::Targets,encoder:mrc_turn::output::StreamEncoder::new(trace,None),delivery_failed:false};
        let delta=mrc_wire_provider::turn::TextDelta{channel:mrc_wire_provider::turn::TextChannel::Answer,phase:None,output_index:0,part_index:0,text:"x".repeat(8192)};
        for _ in 0..2200 {assert!(sink.emit(&delta).is_ok());}
        assert!(!sink.delivery_failed);
    }
    #[test]
    fn encoding_failure_is_not_delivery_failure() {
        struct CannotEncode;
        impl serde::Serialize for CannotEncode {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("synthetic encoding failure"))
            }
        }
        assert_eq!(super::write_json(&CannotEncode).unwrap_err().code, "output_encode_failed");
    }
}

mod publication;
