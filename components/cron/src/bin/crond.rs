use clap::Parser;
use std::{io::{self,Read,Write},path::PathBuf};
use mrc_wire_automation::cron::*;
use protocol::message::ErrorOutcome;
#[derive(Parser)]
#[command(name="mrc-crond",about="Persist interval/manual cron entries and enqueue occurrences")]
struct Options { #[arg(long)] config:PathBuf }
fn terminal(error:&(dyn std::error::Error+'static))->i32 {
    let context=mrc_reporting::Reporter::new("mrc-crond",env!("CARGO_PKG_VERSION")).context(None,None,None);
    if context.error("service_failed","Cron daemon could not complete its contract",mrc_reporting::native_facts(error),Some(ErrorOutcome::Failed),false).is_err() || mrc_reporting::delivery_failed(){3}else{1}
}
fn main(){
    let mut emergency=mrc_emergency::Journal::from_environment(mrc_emergency::Entry::MrcCrond,env!("CARGO_PKG_VERSION"));
    if std::env::args().skip(1).collect::<Vec<_>>()==["describe","--json"] {
        let value=serde_json::json!({"service":"mrc-crond","protocol":"mrc-cron","version":VERSION,"request":protocol::schemas::generated::<Request>(),"response":protocol::schemas::generated::<Response>(),"configuration":protocol::schemas::generated::<DaemonConfig>()});
        if let Err(error)=writeln!(io::stdout().lock(),"{value}"){std::process::exit(terminal(&error));}return;
    }
    if let Err(code)=mrc_invocation::observation::initialize("mrc-crond",env!("CARGO_PKG_VERSION")){
        let error=mrc_invocation::observation::RetentionSelection::from_env().err().expect("invalid selection");
        emergency.record_or_stderr(mrc_emergency::Phase::Startup,"observer_configuration_failed",None,mrc_reporting::io_facts(&error));std::process::exit(code);
    }
    let setup=(||{
        let options=Options::try_parse().map_err(|e|{
            if matches!(e.kind(),clap::error::ErrorKind::DisplayHelp|clap::error::ErrorKind::DisplayVersion){let result=e.print();if result.is_ok(){std::process::exit(0);}return result.unwrap_err();}
            io::Error::new(io::ErrorKind::InvalidInput,"Invalid cron daemon arguments; use --help")
        })?;
        let mut bytes=Vec::new();std::fs::File::open(&options.config)?.take((MAX_REQUEST+1) as u64).read_to_end(&mut bytes)?;
        let config:DaemonConfig=protocol::codec::decode_detailed(&bytes,MAX_REQUEST).map_err(mrc_cron::native)?;
        let runtime=tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let prepared=runtime.block_on(async{mrc_cron::service::prepare(config)})?;
        Ok::<_,io::Error>((runtime,prepared))
    })();
    let(runtime,prepared)=match setup {Ok(value)=>value,Err(error)=>{
        emergency.record_or_stderr(mrc_emergency::Phase::Startup,"service_failed",None,mrc_reporting::io_facts(&error));std::process::exit(terminal(&error));
    }};
    // Startup boundary ends here. Ordinary scheduling failures are normal reports.
    let result=runtime.block_on(mrc_cron::service::serve(prepared));
    runtime.shutdown_timeout(std::time::Duration::from_millis(100));
    if let Err(error)=result{std::process::exit(terminal(&error));}
    if mrc_reporting::delivery_failed(){std::process::exit(3);}
}
