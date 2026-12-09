use clap::{Parser,Subcommand};
use mrc_wire_automation::cron::*;
use protocol::validation::Validate;
use std::{io::{self,Read},path::PathBuf};
#[derive(Parser)]
#[command(name="mrc-cron",about="Manage interval/manual entries through mrc-crond")]
struct Options { #[arg(long)] socket:String, #[command(subcommand)] command:Action }
#[derive(Subcommand)]
enum Action {
    /// Create from an EntrySpec JSON file. The daemon assigns its stable ID.
    Add { #[arg(long)] spec:PathBuf },
    /// Replace settings, retaining ID and attribution. Resets the interval wait.
    Update { id:protocol::TraceId, #[arg(long)] spec:PathBuf },
    List { #[arg(long)] queue_id:Option<String>, #[arg(long)] after_id:Option<protocol::TraceId> },
    Read { id:protocol::TraceId },
    Delete { id:protocol::TraceId },
    /// Enqueue one occurrence now; does not reset the interval or start Queue.
    Start { id:protocol::TraceId },
}
fn spec(path:PathBuf)->io::Result<EntrySpec>{
    let mut bytes=Vec::new();std::fs::File::open(path)?.take((MAX_REQUEST+1) as u64).read_to_end(&mut bytes)?;
    let value=protocol::codec::decode_detailed(&bytes,MAX_REQUEST).map_err(mrc_cron::native)?;Ok(value)
}
fn terminal(error:&(dyn std::error::Error+'static),uncertain:bool)->i32 {
    let context=mrc_reporting::Reporter::new("mrc-cron",env!("CARGO_PKG_VERSION")).context(None,None,None);
    if context.error("cron_operation_failed","Cron client operation failed",mrc_reporting::native_facts(error),Some(protocol::message::ErrorOutcome::Failed),uncertain).is_err()||mrc_reporting::delivery_failed(){3}else{1}
}
fn main(){
    let mut emergency=mrc_emergency::Journal::from_environment(mrc_emergency::Entry::MrcCron,env!("CARGO_PKG_VERSION"));
    let args:Vec<_>=std::env::args().skip(1).collect();
    if args==["describe","--json"] {
        if let Err(error)=mrc_cron::entry::describe(){std::process::exit(terminal(&error,false));}return;
    }
    if let Err(code)=mrc_invocation::observation::initialize("mrc-cron",env!("CARGO_PKG_VERSION")){
        let error=mrc_invocation::observation::RetentionSelection::from_env().err().expect("invalid selection");
        emergency.record_or_stderr(mrc_emergency::Phase::Startup,"observer_configuration_failed",None,mrc_reporting::io_facts(&error));std::process::exit(code);
    }
    if args==["invoke"] {std::process::exit(mrc_cron::entry::invoke());}
    let prepared=(||{
        let options=Options::try_parse().map_err(|e|{
            if matches!(e.kind(),clap::error::ErrorKind::DisplayHelp|clap::error::ErrorKind::DisplayVersion){let result=e.print();if result.is_ok(){std::process::exit(0);}return result.unwrap_err();}
            io::Error::new(io::ErrorKind::InvalidInput,"Invalid cron client arguments; use --help")
        })?;
        let command=match options.command{
            Action::Add{spec:path}=>Command::Add(spec(path)?),Action::Update{id,spec:path}=>Command::Update{id,spec:spec(path)?},
            Action::List{queue_id,after_id}=>Command::List{queue_id,after_id},Action::Read{id}=>Command::Read{id},
            Action::Delete{id}=>Command::Delete{id},Action::Start{id}=>Command::Start{id},
        };
        let config:ClientConfig=serde_json::from_value(serde_json::json!({"socket_path":options.socket})).expect("constructed config");
        config.validate().and_then(|_|command.validate()).map_err(mrc_cron::native)?;
        Ok::<_,io::Error>((config,command,tokio::runtime::Builder::new_current_thread().enable_all().build()?))
    })();
    let(config,command,runtime)=match prepared{Ok(v)=>v,Err(error)=>{
        emergency.record_or_stderr(mrc_emergency::Phase::Startup,"cron_operation_failed",None,mrc_reporting::io_facts(&error));std::process::exit(terminal(&error,false));
    }};
    match runtime.block_on(mrc_cron::client::call(&config,command)) {
        Ok(reply)=>{let failed=matches!(reply,Reply::Error{..});if let Err(error)=mrc_cron::entry::deliver_json(&serde_json::to_value(&reply).expect("JSON")){std::process::exit(terminal(&error,true));}if failed{std::process::exit(1);}},
        Err(failure)=>std::process::exit(terminal(&failure.error,failure.effects_uncertain)),
    }
}
