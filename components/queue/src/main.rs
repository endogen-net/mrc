mod contract;
mod observation;
mod managed;
mod error;
mod boundary;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
pub static CANCEL: AtomicBool = AtomicBool::new(false);
extern "C" fn signal(_: i32) { CANCEL.store(true,Ordering::Relaxed); }
fn operational() -> u8 {
    let bytes=match boundary::read_frame(contract::MAX_REQUEST_BYTES) {
        Ok(Ok(bytes))=>bytes,
        Ok(Err(code))=>return boundary::report(code,if code=="cancelled" {"cancelled"}else{"rejected"},None,None,None,false,None,None),
        Err(error)=>return boundary::report("input_io_failed","failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None),
    };
    let value=mrc_discovery_protocol::codec::decode_value(&bytes,contract::MAX_REQUEST_BYTES).unwrap_or(Value::Null);
    let id=boundary::correlation(&value).map(str::to_string);
    let operation=value["operation"].as_str().unwrap_or("").to_string();
    let (request,work)=match contract::parse(value) {
        Ok(request)=>request,
        Err(_)=>return boundary::report("invalid_request","rejected",None,None,None,false,Some(serde_json::json!({"validation":"invalid Queue request","source_bytes":bytes.len(),"source_exclusion":"unvalidated request can contain credentials"})),None),
    };
    let trace=request.trace_id;let publisher=crate::publication::Publisher::new(&request.output_targets,trace,"mrc-queue",mrc_reporting::instance_id());let delivery=request.result_delivery;
    let mut observer=Some(observation::Publisher::connect(&request.output_targets,trace));
    if let Some(p)=&mut observer {p.event("started");}
    let result=managed::execute(&request.config.database_path,work);
    if let Some(p)=&mut observer {p.event(if result.is_ok(){"completed"}else{"failed"});}
    match result {
        Ok(result)=> {
            let product=boundary::product(result,id.as_deref(),trace);
            if serde_json::to_vec(&product).unwrap().len()>boundary::MAX_PRODUCT_BYTES {
                return boundary::report("output_limit","limit",id.as_deref(),Some(&operation),Some(&publisher),false,Some(serde_json::json!({"storage_completed":true})),Some(trace));
            }
            publisher.emit(mrc_discovery_protocol::output::Kind::Result,&product);
            if let Err(error)=if delivery==mrc_discovery_protocol::output::ResultDelivery::Stdout {boundary::output(&product)}else{Ok(())} {
                if let Some(p)=&mut observer {p.event("result_write_failed");}
                return boundary::report("output_delivery_failed","delivery_failed",id.as_deref(),Some(&operation),Some(&publisher),false,Some({let mut facts=mrc_reporting::io_facts(&error);facts.insert("storage_completed".into(),Value::Bool(true));Value::Object(facts)}),Some(trace));
            }
            0
        }
        Err(error)=> {
            boundary::error(&error,if error.code=="cancelled" {"cancelled"}else if error.code=="output_limit" {"limit"}else{"failed"},id.as_deref(),Some(&operation),Some(&publisher),Some(trace))
        }
    }
}
fn main() -> std::process::ExitCode {
    mrc_reporting::instance_id();
    let args:Vec<_>=std::env::args_os().skip(1).collect();
    let code=if args==["describe","--json"] {
        match boundary::output(&serde_json::to_value(contract::discovery()).unwrap()){Ok(())=>0,Err(error)=>boundary::report("output_delivery_failed","delivery_failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None)}
    } else if args==["--help"] {
        match boundary::text(b"Usage: mrc-queue invoke\n       mrc-queue describe --json\nOne bounded newline-terminated request; product on stdout; structured errors on stderr.\n"){Ok(())=>0,Err(error)=>boundary::report("output_delivery_failed","delivery_failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None)}
    } else if args==["--version"] {
        match boundary::text(concat!("mrc-queue ",env!("CARGO_PKG_VERSION"),"\n").as_bytes()){Ok(())=>0,Err(error)=>boundary::report("output_delivery_failed","delivery_failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None)}
    } else if args==["invoke"] {
        // Entry owns signals; the storage core receives a cancellation request.
        let installed=unsafe {libc::signal(libc::SIGINT,signal as *const () as libc::sighandler_t)!=libc::SIG_ERR && libc::signal(libc::SIGTERM,signal as *const () as libc::sighandler_t)!=libc::SIG_ERR};
        if installed {operational()}else{boundary::report("signal_setup_failed","failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&std::io::Error::last_os_error()))),None)}
    } else {boundary::report("invalid_request","rejected",None,None,None,false,None,None)};
    std::process::ExitCode::from(if mrc_reporting::delivery_failed(){3}else{code})
}

mod publication;
