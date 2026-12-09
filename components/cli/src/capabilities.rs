//! CLI-owned structured queries. No State/Host access or command-text parsing.
use crate::{exec_stats::ExecStats, stats::Stats, failure::Failure};
use mrc_wire_session::cli as wire;
use protocol::{interfaces::mailbox as m, validation::Validate};
use serde_json::{Value, json};

pub fn query(config: &wire::Config, command: wire::Command) -> Result<Value, Failure> {
    config.validate().and_then(|_|command.validate()).map_err(|e|Failure::new("input_invalid",false).native_error(&e))?;
    match command {
        wire::Command::ExecHistory {goal_id} => crate::exec_stats::store::query(config.database_path.as_ref(), &goal_id)
            .map(|value|serde_json::to_value(value).expect("owned query result"))
            .map_err(|e|Failure::new("database_error",false).native_error(e.as_ref())),
    }
}
/// The UI owns these ephemeral settings and its detach request. No Host/Run route
/// is held here: changing future input cannot accidentally modify active work.
#[derive(Default)]
pub struct Session {
    effort:Option<mrc_wire_provider::turn::Effort>,
    detaching:bool,
}
impl Session {
    pub fn effort(&self)->Option<mrc_wire_provider::turn::Effort>{self.effort.clone()}
    pub fn detaching(&self)->bool{self.detaching}
    pub fn settings(&self)->wire::FutureSettings {wire::FutureSettings{reasoning_effort_override:self.effort()}}
    pub fn set_effort(&mut self,effort:Option<mrc_wire_provider::turn::Effort>)->Result<wire::FutureSettings,Failure>{
        if self.detaching{return Err(Failure::new("session_failed",false));}
        self.effort=effort;Ok(self.settings())
    }
    pub fn detach(&mut self)->wire::DetachRequested {self.detaching=true;wire::DetachRequested{detach_requested:true}}
    pub fn apply(&mut self,command:wire::LiveCommand,stats:&Stats,exec:&ExecStats)->Result<Value,Failure>{
        command.validate().map_err(|e|Failure::new("input_invalid",false).native_error(&e))?;
        let value=match command {
            wire::LiveCommand::Measurement{view}=>serde_json::to_value(stats.snapshot(view)),
            wire::LiveCommand::ExecSnapshot{}=>serde_json::to_value(exec.snapshot()),
            wire::LiveCommand::FutureSettings{}=>serde_json::to_value(self.settings()),
            wire::LiveCommand::FutureReasoningSet{effort}=>serde_json::to_value(self.set_effort(Some(effort))?),
            wire::LiveCommand::FutureReasoningReset{}=>serde_json::to_value(self.set_effort(None)?),
            wire::LiveCommand::Detach{}=>serde_json::to_value(self.detach()),
            wire::LiveCommand::PickerOpen{..}|wire::LiveCommand::PickerStatus{..}|wire::LiveCommand::PickerDismiss{..}=>return Err(Failure::new("input_invalid",false)),
            wire::LiveCommand::GoalChoose{}|wire::LiveCommand::QueueAppend{..}|wire::LiveCommand::GoalSelection{}|wire::LiveCommand::GoalSelect{..}|wire::LiveCommand::GoalPrevious{}|
            wire::LiveCommand::GoalCommand{..}|wire::LiveCommand::Scratch{..}|wire::LiveCommand::Inspect{..}|wire::LiveCommand::EnvironmentSwitch{..}|wire::LiveCommand::Spawn{..}|wire::LiveCommand::SubmitPrompt{..}|wire::LiveCommand::Target{..}|wire::LiveCommand::Edit{..}|wire::LiveCommand::HistoryPrevious{}|wire::LiveCommand::HistoryNext{}|wire::LiveCommand::CommandMode{}|wire::LiveCommand::InsertMode{}|wire::LiveCommand::ReasoningMode{}|wire::LiveCommand::Consolidate{..}|wire::LiveCommand::LastAnswer{..}|wire::LiveCommand::WizardOpen{..}=>return Err(Failure::new("conflict",false).context("reason","UI composition unavailable while terminal interaction is active")),
        }.expect("owned session result");
        Ok(value)
    }
}
pub fn discovery() -> protocol::Discovery {
    use protocol::execution::*;
    let mut request = wire::request_schema();
    // This observation endpoint has no optional publication transport.
    for variant in request["oneOf"].as_array_mut().expect("owner requests") {
        variant["properties"]["output_targets"] = json!({"type":"array","maxItems":0});
        variant["properties"]["result_delivery"] = json!({"const":"stdout"});
    }
    protocol::Discovery {
        discovery_version:protocol::DISCOVERY_VERSION,
        component:protocol::Component {role:Some(protocol::ComponentRole::Adapter),id:"mrc-cli".into(),executable:"mrc-cli".into(),version:env!("CARGO_PKG_VERSION").into(),description:"CLI-owned retained observations; no inferred execution success".into()},
        live_interfaces:vec![wire::live_description()],
        contracts:vec![protocol::Contract {
            owner:Some("cli".into()), id:"cli-observations".into(), version:1, invocation:vec!["invoke".into()],
            transport:"json-lines".into(), max_input_bytes:wire::MAX_REQUEST as u64, max_output_bytes:Some(wire::MAX_RESPONSE as u64),
            response:Some(wire::response_schema()), request,
            configuration:protocol::schemas::generated::<wire::Config>(),configuration_location:"config".into(),
            execution:Some(ExecutionContract {requests_per_process:1,
                exits:Exits {success:0,production_failure:1,input_rejection:2,delivery_failure:3},
                messages:ReportStream::new(),observations:None,
                budgets:Budgets {required_delivery_ms:5000,cleanup_ms:None,optional_connect_ms:0,optional_write_ms:0,optional_buffer_bytes:1,
                    lifecycle:json!({"query":"read-only; no database creation or mutation", "completion":"required stdout product and exit zero"})}}),
        }],
    }
}
pub async fn entry(describe: bool) -> i32 {
    use tokio::io::{AsyncReadExt,AsyncBufReadExt,AsyncWriteExt};
    let mut trace = None;
    let mut request_id = None;
    let result:Result<(),Failure> = async {
        let value = if describe { serde_json::to_value(discovery()).expect("discovery") } else {
            let mut bytes = vec![];
            tokio::io::BufReader::new(tokio::io::stdin()).take(wire::MAX_REQUEST as u64+1).read_until(b'\n',&mut bytes).await
                .map_err(|e|Failure::new("input_invalid",false).native(e))?;
            if bytes.last()!=Some(&b'\n') {return Err(Failure::new("input_invalid",false));}
            let request:protocol::component::Request<Value,wire::Config> = protocol::codec::decode(&bytes,wire::MAX_REQUEST)
                .map_err(|_|Failure::new("input_invalid",false))?;
            if !request.output_targets.is_empty() || !request.result_delivery.is_stdout() { return Err(Failure::new("input_invalid",false)); }
            trace=Some(request.trace_id); request_id=request.request_id.clone();
            let mut input=request.input;
            let object=input.as_object_mut().ok_or_else(||Failure::new("input_invalid",false))?;
            if object.contains_key("operation") {return Err(Failure::new("input_invalid",false));}
            object.insert("operation".into(), request.operation.into());
            let command=serde_json::from_value(input).map_err(|_|Failure::new("input_invalid",false))?;
            let result=query(&request.config,command)?;
            serde_json::to_value(protocol::component::Product {protocol:protocol::component::ComponentProtocol::Component,
                version:1,trace_id:request.trace_id,request_id:request.request_id,result}).expect("query product")
        };
        let mut bytes=serde_json::to_vec(&value).expect("product");
        if bytes.len()>wire::MAX_RESPONSE {return Err(Failure::new("response_limit",false));}
        bytes.push(b'\n');
        tokio::time::timeout(std::time::Duration::from_secs(5),async {let mut stdout=tokio::io::stdout();stdout.write_all(&bytes).await?;stdout.flush().await}).await
            .map_err(|_|Failure::new("output_delivery_failed",false))?
            .map_err(|e|Failure::new("output_delivery_failed",false).native(e))?;
        Ok(())
    }.await;
    match result {
        Ok(()) if !mrc_reporting::delivery_failed()=>0,
        Ok(())=>3,
        Err(error)=>{
            use protocol::message::ErrorOutcome;
            let (code,outcome)=match error.code.as_str() {"input_invalid"=>(2,ErrorOutcome::Rejected),"output_delivery_failed"=>(3,ErrorOutcome::DeliveryFailed),_=>(1,ErrorOutcome::Failed)};
            let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(trace,request_id,None);
            if error.emit(&context,Some(outcome)).is_err(){3}else{code}
        }
    }
}

/// A composer supplies an already allocated exact instance. CLI never creates a
/// global registry, guesses another UI, or replays an uncertain response.
pub struct Consumer { binding:wire::LiveBinding, description:m::LiveDescription }
impl Consumer {
    pub fn instance_id(&self)->protocol::TraceId{self.binding.instance_id}

    pub async fn publish(binding:wire::LiveBinding)->Result<Self,Failure> {
        Self::publish_interface(binding,wire::live_description()).await
    }
    pub(crate) async fn publish_interface(binding:wire::LiveBinding,description:m::LiveDescription)->Result<Self,Failure>{
        binding.validate().map_err(|e|Failure::new("input_invalid",false).native_error(&e))?;
        let consumer=Self{binding,description:description.clone()};
        consumer.accept(m::Command::PublishDescription {mailbox_id:consumer.binding.mailbox_id,instance_id:consumer.binding.instance_id,description}).await?;
        Ok(consumer)
    }
    async fn accept(&self, command:m::Command)->Result<(),Failure> {
        match crate::live::mailbox_exchange(self.binding.consumer_socket.as_ref(),command,true).await? {
            m::Reply::Accepted=>Ok(()),_=>Err(Failure::new("control_transport_failed",true)),
        }
    }
    pub async fn read(&self)->Result<Vec<m::Message>,Failure>{
        let reply=crate::live::mailbox_exchange(self.binding.consumer_socket.as_ref(),m::Command::Read{mailbox_id:self.binding.mailbox_id,instance_id:self.binding.instance_id,finish_if_empty:false},false).await?;
        match reply {
            m::Reply::Snapshot{instance_id,component,closed:false,pending,..} if instance_id==self.binding.instance_id && component=="cli"=>Ok(pending),
            _=>Err(Failure::new("control_transport_failed",false)),
        }
    }
    pub async fn acknowledge(&self,submission_id:protocol::TraceId)->Result<(),Failure>{
        self.accept(m::Command::Ack{mailbox_id:self.binding.mailbox_id,instance_id:self.binding.instance_id,submission_ids:vec![submission_id]}).await
    }
    pub async fn respond(&self,submission_id:protocol::TraceId,operation:String,result:Result<Value,Failure>)->Result<(),Failure>{
        let result=result.and_then(|value|{crate::live::validate_result(&self.description,&operation,&value)?;Ok(value)});
        let outcome=match result {
            Ok(value)=>{let outcome=m::LiveOutcome::Result{value};if outcome.validate().is_ok(){outcome}else{
                m::LiveOutcome::Failure{code:protocol::message::ErrorCode::ResponseLimit,uncertain:true,report_id:None}
            }},
            Err(error)=>{
                let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION"))
                    .context(Some(self.binding.instance_id),Some(submission_id.to_string()),Some(operation.clone()));
                let report=error.emit(&context,None).map_err(|e|Failure::new("output_delivery_failed",error.uncertain).native(e))?;
                m::LiveOutcome::Failure{code:error.code.parse().expect("owned error code"),uncertain:error.uncertain,report_id:Some(report.parse().expect("report ID"))}
            },
        };
        self.accept(m::Command::Respond{correlation:m::LiveCorrelation{mailbox_id:self.binding.mailbox_id,instance_id:self.binding.instance_id,submission_id,
            interface:self.description.interface.clone(),version:self.description.version,operation},outcome}).await
    }
    pub async fn close(&self)->Result<(),Failure> { self.accept(m::Command::Close{mailbox_id:self.binding.mailbox_id,instance_id:self.binding.instance_id}).await }
}
