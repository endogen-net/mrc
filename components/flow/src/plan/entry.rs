//! Explicit controls and model tools. Only trusted config selects store/Host/Gate.
use super::{client,store::Store,*};
use mrc_discovery_protocol as wire;
use mrc_wire_host::host;
use wire::{interfaces::runtime_gate as gate, validation::Validate};
use serde_json::{Value,json};
mod gate_adapter;
pub fn is_operation(op:&str)->bool {op.starts_with("flow_")||op=="describe_tools"}
fn reference(input:Value)->io::Result<PlanRef>{let p:PlanRef=serde_json::from_value(input).map_err(native)?;p.validate().map_err(native)?;Ok(p)}
async fn dispatch(request:&wire::tools::Request,config:Config,cancel:&tokio_util::sync::CancellationToken,reporting:&mrc_reporting::Context)->io::Result<Value>{
    let op=request.operation.as_str();
    // Validate complete input before opening storage.
    if op=="flow_child" {let input:ChildInput=serde_json::from_value(request.input.clone()).map_err(native)?;return super::child::run(&config,&input,request.trace_id,&request.output_targets,request.mailbox.as_ref(),cancel).await;}
    if op=="flow_create" {
        let input:PlanInput=serde_json::from_value(request.input.clone()).map_err(native)?;input.validate().map_err(native)?;
        // Validate every selected package before reserving anything.
        for step in &input.steps {client::package(&config,&input.queue_id,step.item_id).await?;}
        let mut store=Store::create(&config.database_path)?;
        let mut p=Plan::new(fresh(),input);p.blocked=Some("Queue reservation not confirmed; do not start".into());store.insert(&p)?;
        let result=client::accepted(&config,host::Command::QueueData{command:mrc_wire_host::queue::SubmissionCommand::QueueReserve{queue_id:p.queue_id.clone(),owner_id:p.id,items:p.steps.iter().map(|s|s.item_id).collect()}}).await;
        if let Err(error)=result {
            store.update(p.id,|p|{p.blocked=Some(format!("Queue reservation failed or uncertain: {error}"));Ok(())})?;
            return Err(error);
        }
        return store.update(p.id,|p|{p.blocked=None;Ok(())}).map(|p|json!(Status::from(&p)));
    }
    if op=="flow_list" {
        let input:ListInput=serde_json::from_value(request.input.clone()).map_err(native)?;input.validate().map_err(native)?;
        return Store::open(&config.database_path)?.list(&input);
    }
    if op=="flow_recover" {
        let input:RecoverInput=serde_json::from_value(request.input.clone()).map_err(native)?;input.validate().map_err(native)?;
        return super::recovery::recover(&config,&input);
    }
    if !matches!(op,"flow_status"|"flow_pause"|"flow_start"|"flow_continue"|"flow_work"){return Err(io::Error::other("unsupported Flow operation"));}
    let r=reference(request.input.clone())?;
    if op=="flow_work" {return super::worker::run(&config,&r,request.trace_id,&request.output_targets,reporting,cancel).await;}
    let mut store=Store::open(&config.database_path)?;
    let p=store.get(r.id)?;
    if op=="flow_status" {return Ok(json!(Status::from(&p)));}
    if op=="flow_pause" {return store.update(r.id,|p|{p.paused=true;Ok(())}).map(|p|json!(Status::from(&p)));}
    // A retained completed plan has cleanup outstanding, never more model work.
    if p.blocked.is_some()||p.launch_pending{return Err(io::Error::other("Flow is blocked or has uncertain worker admission; inspect status"));}
    if let Some(id)=p.worker {
        match client::host(&config,fresh(),host::Command::Inspect{invocation_id:id}).await? {
            host::Reply::Activity{activity,..} if activity.invocation_id==id && activity.state==host::ActivityState::Exited=>{},
            _=>return Err(io::Error::other("Flow worker has not settled; do not launch another")),
        }
    }
    let trace=fresh();let previous=p.worker;
    store.update(r.id,|p|{
        if p.worker!=previous||p.launch_pending||p.blocked.is_some(){return Err(io::Error::other("Flow launch state changed"));}
        p.worker=Some(trace);p.launch_pending=true;p.paused=false;Ok(())
    })?;
    let payload=json!({"protocol":"mrc-component","version":1,"trace_id":trace,"operation":"flow_work","input":r,"config":config});
    let reply=client::host(&config,trace,host::Command::SubmitUnit{invocation:host::Invocation{reporting_component:Some("mrc-flow".into()),retention:Default::default(),endpoint:config.worker_endpoint.clone(),cwd:None,payload},session_id:p.session_id.clone()}).await;
    match reply {
        Ok(host::Reply::Submitted{invocation_id}) if invocation_id==trace=>store.update(r.id,|p|{p.launch_pending=false;Ok(())}).map(|p|json!(Status::from(&p))),
        other=>{
            let error=match other{Err(e)=>e,Ok(_)=>io::Error::other("Flow worker admission receipt mismatch")};
            store.update(r.id,|p|{
                if p.worker!=Some(trace)||!p.launch_pending{return Err(io::Error::other("Flow launch state changed"));}
                p.paused=true;
                if client::uncertain(&error){p.blocked=Some(format!("worker admission unconfirmed: {error}"));}
                else{p.worker=previous;p.launch_pending=false;p.blocked=None;}
                if let Some(f)=client::boundary(&error){p.report_refs.extend(f.reports.clone());}
                Ok(())
            })?;
            Err(error)
        }
    }
}
/// Request was already framed by the executable entry. Reject malformed envelopes here.
pub async fn invoke(bytes:&[u8],cancel:&tokio_util::sync::CancellationToken)->u8{
    let request:wire::tools::Request=match wire::codec::decode_detailed(bytes,4*1024*1024){Ok(r)=>r,Err(e)=>{report(None,&native(e),false,wire::message::ErrorOutcome::Rejected);return 2;}};
    let reporting=mrc_reporting::Reporter::new("mrc-flow",env!("CARGO_PKG_VERSION")).context(Some(request.trace_id),request.request_id.clone(),Some(request.operation.clone()));
    // The validated envelope establishes correlation even when operation input
    // or configuration is rejected. Such rejection still owes a product.
    let (result,code)=match validate_model_request(&request) {
        Err(error)=>{
            let id=report(Some(&request),&error,false,wire::message::ErrorOutcome::Rejected);
            (json!({"result_complete":false,"report_id":id,"error":wire::tools::OperationError{
                code:wire::message::ErrorCode::InvalidRequest,
                message:"Flow operation arguments or configuration are invalid".into()}}),2)
        },
        Ok(())=>match dispatch_model(&request,cancel,&reporting).await {
            Ok(value)=>(value,0),
            Err(error)=>{
                let id=report(Some(&request),&error,client::uncertain(&error),wire::message::ErrorOutcome::Failed);
                let mut result=json!({"result_complete":false,"report_id":id});
                // Only owner-selected, safe diagnostic text crosses the product boundary.
                let detail=if super::store::incompatible(&error){Some(error.to_string())}else{client::boundary(&error).and_then(|f|f.detail.clone())};
                if let Some(message)=detail{result["error"]=json!(wire::tools::OperationError{code:wire::message::ErrorCode::ExecutionFailed,message});}
                (result,1)
            }
        }
    };
    let mut product=json!({"protocol":"mrc-component","version":1,"trace_id":request.trace_id,"result":result});
    if let Some(id)=&request.request_id{product["request_id"]=json!(id);}
    let publisher=mrc_output::Publisher::new(&request.output_targets,request.trace_id,"mrc-flow",mrc_reporting::instance_id());
    publisher.emit(wire::output::Kind::Result,&product);
    if request.result_delivery==wire::output::ResultDelivery::Stdout {
        if let Err(e)=crate::plan::entry::output(&product){report(Some(&request),&e,true,wire::message::ErrorOutcome::DeliveryFailed);return 3;}
    }
    if mrc_reporting::delivery_failed(){3}else{code}
}
fn report(request:Option<&wire::tools::Request>,error:&io::Error,uncertain:bool,outcome:wire::message::ErrorOutcome)->Option<String>{
    let context=mrc_reporting::Reporter::new("mrc-flow",env!("CARGO_PKG_VERSION")).context(request.map(|r|r.trace_id),request.and_then(|r|r.request_id.clone()),request.map(|r|r.operation.clone()));
    let mut facts=mrc_reporting::io_facts(error);
    if let Some(f)=client::boundary(error){facts.insert("boundary_code".into(),json!(f.code));facts.insert("primary_report_refs".into(),json!(f.reports));}
    if let Some(request)=request {
        facts.insert("phase".into(),json!(request.operation));
        for (source,destination) in [("queue_id","queue_id"),("session_id","session_id"),("id","flow_id"),("expected_worker","expected_worker")] {
            if let Some(value)=request.input.get(source).and_then(Value::as_str){facts.insert(destination.into(),json!(value));}
        }
    }
    let code=if outcome==wire::message::ErrorOutcome::Rejected{"invalid_request"}else if outcome==wire::message::ErrorOutcome::DeliveryFailed{"output_delivery_failed"}else{"execution_failed"};
    let mut header=context.header(wire::report::Level::Error,wire::report::Disposition::Terminal,code,"Flow operation did not complete",facts).ok()?;
    header.outcome=Some(outcome);
    header.settlement=uncertain.then_some(wire::message::Settlement::Uncertain);
    if let Some(f)=client::boundary(error){
        let mut causes=Vec::new();
        for id in &f.reports{if !causes.contains(id){causes.push(id.clone());}}
        if !causes.is_empty(){header.causes=Some(causes);}
    }
    context.emit(header).ok().map(|r|r.id().into())
}
fn output(value:&Value)->io::Result<()>{
    super::super::delivery::json(value)
}
pub fn extend_discovery(mut discovery:Value)->Value{
    let definitions=mrc_wire_automation::flow::tools();
    let mut variants:Vec<_>=definitions.iter().map(|t|{
        let mut schema=wire::schemas::generated::<wire::tools::Request>();
        schema["properties"]["operation"]=json!({"const":t.name});schema["properties"]["input"]=t.parameters.clone();
        schema["properties"]["config"]=json!({"oneOf":[wire::schemas::generated::<Config>(),wire::schemas::generated::<ToolConfig>()]});schema
    }).chain([{
        let mut schema=wire::schemas::generated::<wire::tools::Request>();schema["properties"]["operation"]=json!({"const":"describe_tools"});schema["properties"]["input"]=wire::schemas::generated::<Empty>();schema["properties"]["config"]=wire::schemas::generated::<Empty>();schema
    }]).collect();
    let mut worker=wire::schemas::generated::<wire::tools::Request>();worker["properties"]["operation"]=json!({"const":"flow_work"});worker["properties"]["input"]=wire::schemas::generated::<PlanRef>();worker["properties"]["config"]=wire::schemas::generated::<Config>();variants.push(worker);
    let mut child=wire::schemas::generated::<wire::tools::Request>();child["properties"]["operation"]=json!({"const":"flow_child"});child["properties"]["input"]=wire::schemas::generated::<ChildInput>();child["properties"]["config"]=wire::schemas::generated::<Config>();variants.push(child);
    let config=discovery["contracts"][0]["configuration"].take();discovery["contracts"][0]["configuration"]=schema_union(vec![config,wire::schemas::generated::<Config>(),wire::schemas::generated::<ToolConfig>(),wire::schemas::generated::<Empty>()]);
    let old=discovery["contracts"][0]["request"].take();
    let mut all=vec![old];all.extend(variants);
    discovery["contracts"][0]["request"]=schema_union(all);
    discovery["contracts"][0]["max_input_bytes"]=json!(4*1024*1024);
    let response=discovery["contracts"][0]["response"].take();
    discovery["contracts"][0]["response"]=schema_union(vec![response,wire::schemas::generated::<wire::component::Product<Status>>(),wire::schemas::generated::<wire::component::Product<Page>>(),wire::schemas::generated::<wire::component::Product<DescribedTools>>(),wire::schemas::generated::<wire::component::Product<FailureResult>>()]);
    discovery["contracts"][0]["execution"]["budgets"]["cleanup_ms"]=json!(6000);
    discovery["contracts"][0]["execution"]["budgets"]["lifecycle"]=json!({"cancellation":"Flow pause prevents subsequent submissions without cancelling dispatched interactions. Worker interruption preserves known handles and never replays uncertain work. Gate helper cleanup is bounded to six seconds.","partial_product":"Failure carries a report reference; Flow status retains phase and known interaction references."});
    discovery["component"]["description"]=json!("Explicit Queue-backed read-only preparation then execution, without verification or correction; also finite template coordination.");discovery
}

// JSON Schema references resolve at the document root, not inside alternatives.
fn schema_union(mut schemas:Vec<Value>)->Value {
    fn rename(v:&mut Value,prefix:&str){
        match v {Value::Object(map)=>{if let Some(Value::String(r))=map.get_mut("$ref"){if let Some(name)=r.strip_prefix("#/$defs/"){*r=format!("#/$defs/{prefix}{name}");}}for v in map.values_mut(){rename(v,prefix);}},Value::Array(vs)=>for v in vs{rename(v,prefix);},_=>{}}
    }
    let mut defs=serde_json::Map::new();
    for (i,schema) in schemas.iter_mut().enumerate(){
        let prefix=if i==0{String::new()}else{format!("alternative{i}_")};rename(schema,&prefix);
        if let Some(Value::Object(items))=schema.as_object_mut().unwrap().remove("$defs"){for (name,value) in items{defs.insert(format!("{prefix}{name}"),value);}}
    }
    json!({"anyOf":schemas,"$defs":defs})
}

fn validate_model_request(request:&wire::tools::Request)->io::Result<()> {
    (||{
        match request.operation.as_str(){
            "describe_tools"=>{serde_json::from_value::<Empty>(request.input.clone()).map_err(native)?;serde_json::from_value::<Empty>(request.config.clone()).map_err(native)?;},
            "flow_child"=>{let input:ChildInput=serde_json::from_value(request.input.clone()).map_err(native)?;input.plan.validate().map_err(native)?;},
            "flow_create"=>serde_json::from_value::<PlanInput>(request.input.clone()).map_err(native)?.validate().map_err(native)?,
            "flow_recover"=>serde_json::from_value::<RecoverInput>(request.input.clone()).map_err(native)?.validate().map_err(native)?,
            "flow_list"=>serde_json::from_value::<ListInput>(request.input.clone()).map_err(native)?.validate().map_err(native)?,
            "flow_status"|"flow_start"|"flow_continue"|"flow_pause"|"flow_work"=>{reference(request.input.clone())?;},
            _=>return Err(io::Error::other("unsupported Flow operation")),
        }
        if request.operation!="describe_tools" {
            if request.config.get("runtime_gate").is_some(){
                if matches!(request.operation.as_str(),"flow_work"|"flow_child"){return Err(io::Error::other("Flow work is not a model tool"));}
                serde_json::from_value::<ToolConfig>(request.config.clone()).map_err(native)?.validate().map_err(native)?;
            }else{serde_json::from_value::<Config>(request.config.clone()).map_err(native)?.validate().map_err(native)?;}
        }
        Ok::<_,io::Error>(())
    })()

}
/// A model invocation failure retains native evidence and admission uncertainty.
#[derive(Debug)]
pub struct ModelFailure { pub error:io::Error, pub effects_uncertain:bool }
/// Embedded model controls share validation and dispatch with the executable.
/// No stdin/stdout, signal handlers, service startup, or automatic submission.
pub async fn invoke_model(request:&wire::tools::Request,cancel:&tokio_util::sync::CancellationToken,
                          reporting:&mrc_reporting::Context)->Result<Value,ModelFailure> {
    validate_model_request(request).map_err(|error|ModelFailure{error,effects_uncertain:false})?;
    dispatch_model(request,cancel,reporting).await.map_err(|error|ModelFailure{effects_uncertain:client::uncertain(&error),error})
}
async fn dispatch_model(request:&wire::tools::Request,cancel:&tokio_util::sync::CancellationToken,
                        reporting:&mrc_reporting::Context)->io::Result<Value> {
    async {
        if request.operation=="describe_tools"{
            serde_json::from_value::<Empty>(request.input.clone()).map_err(native)?;serde_json::from_value::<Empty>(request.config.clone()).map_err(native)?;
            return Ok(json!({"tools":mrc_wire_automation::flow::tools()}));
        }
        // Parsing operation inputs belongs to the direct owner too, not just schema discovery.
        if request.config.get("runtime_gate").is_some(){
            let config:ToolConfig=serde_json::from_value(request.config.clone()).map_err(native)?;config.validate().map_err(native)?;
            if !mrc_wire_automation::flow::tools().iter().any(|t|t.name==request.operation){return Err(io::Error::other("operation is not a model-facing Flow control"));}
            gate_adapter::invoke(&request,config,cancel).await
        }else{
            let config:Config=serde_json::from_value(request.config.clone()).map_err(native)?;config.validate().map_err(native)?;
            dispatch(&request,config,cancel,&reporting).await
        }
    }.await

}
