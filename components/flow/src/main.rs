mod contract;
mod observation;
mod boundary;
use contract::{Operation, Request};
use mrc_flow::{driver::{self,Dependencies},template};
use serde_json::{Value,json};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;
async fn dispatch(request:&Request,cancel:&CancellationToken)->Result<Value,template::Error> {
    match request.op {
        Operation::Validate=>Ok(json!({"template_id":request.template.id,"valid":true})),
        Operation::Execute=>driver::execute(&request.template,&request.bindings,Dependencies {output_targets:&request.output_targets,trace_id:request.trace_id,run_endpoint:request.run_endpoint.as_ref(),credentials:request.credentials.as_ref()},cancel).await.map(|result| {
            let mut value=serde_json::to_value(result).expect("owned execution");
            value["result_complete"]=json!(value["outcome"]=="completed"); value
        }),
    }
}
async fn operational()->u8 {
    let bytes=match boundary::read_frame(4*1024*1024) {
        Ok(Ok(bytes))=>Zeroizing::new(bytes),
        Ok(Err(code))=>return boundary::report(code,"rejected",None,None,None,false,None,None),
        Err(error)=>return boundary::report("input_io_failed","failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None),
    };
    if serde_json::from_slice::<Value>(&bytes).ok().and_then(|v|v["operation"].as_str().map(mrc_flow::plan::entry::is_operation))==Some(true) {
        let cancel=CancellationToken::new();
        let mut term=match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()){Ok(s)=>s,Err(_)=>return 1};
        let work=mrc_flow::plan::entry::invoke(&bytes,&cancel);tokio::pin!(work);
        return tokio::select!{result=&mut work=>result,_=tokio::signal::ctrl_c()=>{cancel.cancel();work.await},_=term.recv()=>{cancel.cancel();work.await}};
    }
    let request=match contract::parse(&bytes) {
        Ok(request)=>request,
        Err(_)=> {
            return boundary::report("invalid_request","rejected",None,None,None,false,None,None);
        }
    };
    drop(bytes);
    let trace=request.trace_id;let id=request.request_id.as_deref();let publisher=crate::publication::Publisher::new(&request.output_targets,trace,"mrc-flow",mrc_reporting::instance_id());let socket=Some(&publisher);
    let op=if matches!(request.op,Operation::Execute){"execute"}else{"validate"};
    let mut observer=Some(observation::Publisher::connect(&request.output_targets,trace));
    if let Some(p)=&mut observer {p.event("started");}
    let cancel=CancellationToken::new();
    let mut term=match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(s)=>s,Err(error)=>return boundary::report("execution_failed","failed",id,Some(op),socket,false,Some(Value::Object(mrc_reporting::io_facts(&error))),Some(trace)),
    };
    let execution=dispatch(&request,&cancel);tokio::pin!(execution);
    let response=tokio::select! {
        response=&mut execution=>response,
        _=tokio::signal::ctrl_c()=>{cancel.cancel();execution.await},
        _=term.recv()=>{cancel.cancel();execution.await},
    };
    let result=match response {
        Ok(result)=>result,
        Err(error)=>return boundary::report("execution_failed","failed",id,Some(op),socket,false,Some(json!({"phase":"template_execution","reason":error.0})),Some(trace)),
    };
    let complete=op=="validate" || result["result_complete"]==true;
    if let Some(p)=&mut observer {p.event(if complete{"completed"}else{"failed"});}
    let uncertain=result["effects_uncertain"]==true;
    let outcome=match result["outcome"].as_str() {Some("cancelled") if !uncertain=>"cancelled",Some("limit") if !uncertain=>"limit",_=>"failed"};
    let summary=if op=="execute" {Some(json!({"operations_completed":result["operations_completed"],"invocations":result["invocations"],"effects_uncertain":uncertain,"result_complete":complete,"report_refs":result.get("report_refs").cloned().unwrap_or(json!([]))}))}else{None};
    let product=boundary::product(result,id,trace);
    if serde_json::to_vec(&product).unwrap().len()>boundary::MAX_PRODUCT_BYTES {
        return boundary::report("output_limit",if uncertain{"failed"}else{"limit"},id,Some(op),socket,uncertain,summary,Some(trace));
    }
    publisher.emit(mrc_discovery_protocol::output::Kind::Result,&product);
    if request.result_delivery==mrc_discovery_protocol::output::ResultDelivery::Stdout {
        if let Err(error)=boundary::output(&product){
            if let Some(p)=&mut observer{p.event("result_write_failed");}
            let mut facts=summary.clone().unwrap_or_else(||json!({}));facts.as_object_mut().unwrap().extend(mrc_reporting::io_facts(&error));facts["production_completed"]=json!(complete);
            return boundary::report("output_delivery_failed","delivery_failed",id,Some(op),socket,uncertain,Some(facts),Some(trace));
        }
    }
    if complete {0}else{boundary::report(match outcome {"cancelled"=>"cancelled","limit"=>"limit",_=>"execution_failed"},outcome,id,Some(op),socket,uncertain,summary,Some(trace))}
}
fn main()->std::process::ExitCode {
 if let Err(code)=mrc_invocation::observation::initialize("mrc-flow",env!("CARGO_PKG_VERSION")){std::process::exit(code);}

    let args:Vec<_>=std::env::args_os().skip(1).collect();
    let code=if args==["describe","--json"] {
        match boundary::output(&mrc_flow::plan::entry::extend_discovery(serde_json::to_value(contract::discovery()).unwrap())){Ok(())=>0,Err(error)=>boundary::report("output_delivery_failed","delivery_failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None)}
    } else if args==["--help"] {
        boundary::text(b"Usage: mrc-flow invoke\n       mrc-flow describe --json\nOne bounded newline-terminated request; product on stdout; structured errors on stderr.\n").map_or_else(|error|boundary::report("output_delivery_failed","delivery_failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None),|()|0)
    } else if args==["--version"] {
        boundary::text(concat!("mrc-flow ",env!("CARGO_PKG_VERSION"),"\n").as_bytes()).map_or_else(|error|boundary::report("output_delivery_failed","delivery_failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None),|()|0)
    } else if args==["invoke"] {
        match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
            Ok(runtime)=>runtime.block_on(operational()),
            Err(error)=>boundary::report("execution_failed","failed",None,None,None,false,Some(Value::Object(mrc_reporting::io_facts(&error))),None),
        }
    }
    else {boundary::report("invalid_request","rejected",None,None,None,false,None,None)};
    std::process::ExitCode::from(code)
}

mod publication;
