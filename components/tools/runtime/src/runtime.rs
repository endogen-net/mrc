//! Thin composer over public Host, Broker and Submit contracts. No activity or stream ownership.
use crate::{contract::*, dependency::Call, output};
use protocol::{
    interfaces::{broker, host},
    validation::Validate,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use protocol::interfaces::queue::{SubmissionCommand as Data,SubmissionResult as DataResult};
use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Failure {
    code: &'static str,
    uncertain: bool,
}
type Result<T> = std::result::Result<T, Failure>;

// Facts known by this exchange owner. No request/reply payloads are copied.
struct Exchange<'a> {
    service: &'static str,
    socket_path: &'a str,
    request_id: protocol::TraceId,
    timeout_seconds: u64,
    started: Instant,
    phase: Cell<&'static str>,
    write_started: Cell<bool>,
    write_completed: Cell<bool>,
    reply_bytes: Cell<Option<usize>>,
}
impl<'a> Exchange<'a> {
    fn new(
        service: &'static str,
        socket_path: &'a str,
        request_id: protocol::TraceId,
        timeout_seconds: u64,
    ) -> Self {
        Self {
            service,
            socket_path,
            request_id,
            timeout_seconds,
            started: Instant::now(),
            phase: Cell::new("encode_request"),
            write_started: Cell::new(false),
            write_completed: Cell::new(false),
            reply_bytes: Cell::new(None),
        }
    }
    fn facts(&self) -> serde_json::Map<String, Value> {
        json!({"service":self.service,"socket_path":self.socket_path,
            "service_request_id":self.request_id,"timeout_seconds":self.timeout_seconds,
            "elapsed_ms":self.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            "exchange_phase":self.phase.get(),"request_write_started":self.write_started.get(),
            "request_write_completed":self.write_completed.get(),"reply_bytes_received":self.reply_bytes.get()})
            .as_object().unwrap().clone()
    }
}

struct Client<'a> {
    config: &'a ClientConfig,
    call: &'a Call,
    // Write uncertainty remains true until a correlated authoritative response.
    pending_write: Cell<bool>,
    reports: RefCell<Vec<String>>,
    receiver_owned: Cell<bool>,
    host_attempted: Cell<bool>,
}
impl Client<'_> {
    fn native(&self, phase: &str, error: &(dyn std::error::Error + 'static)) -> Failure {
        self.native_exchange(phase, error, None)
    }
    fn native_exchange(
        &self,
        phase: &str,
        error: &(dyn std::error::Error + 'static),
        exchange: Option<&Exchange<'_>>,
    ) -> Failure {
        let mut facts = if let Some(error) = error.downcast_ref::<std::io::Error>() {
            mrc_reporting::io_facts(error)
        } else {
            mrc_reporting::native_facts(error)
        };
        facts.insert("phase".into(), json!(phase));
        if let Some(exchange) = exchange {
            facts.extend(exchange.facts());
        }
        self.report_failure(
            "dependency_io_failed",
            "Runtime service exchange failed",
            facts,
            None,
            self.pending_write.get(),
        )
    }
    fn report_failure(
        &self,
        code: &'static str,
        message: &str,
        mut facts: serde_json::Map<String, Value>,
        cause: Option<String>,
        uncertain: bool,
    ) -> Failure {
        let context = self.call.reporting.clone().unwrap_or_else(|| {
            mrc_reporting::Reporter::new(COMPONENT, env!("CARGO_PKG_VERSION")).context(
                Some(self.call.trace_id),
                self.call.correlation.clone(),
                Some(Call::operation_name(&self.call.operation).into()),
            )
        });
        facts.extend(
            crate::response::operation_facts(&self.call.operation)
                .as_object()
                .expect("owner-selected facts")
                .clone(),
        );
        facts.insert(
            "runtime_operation".into(),
            json!(Call::operation_name(&self.call.operation)),
        );
        if uncertain {
            facts.insert("effects_uncertain".into(), json!(true));
        }
        if let Some(id) = &cause {
            self.reports.borrow_mut().push(id.clone());
        }
        if let Ok(mut header) = context.header(
            protocol::report::Level::Error,
            protocol::report::Disposition::Observation,
            code,
            message,
            facts,
        ) {
            header.causes = cause.map(|id| vec![id]);
            if let Ok(report) = context.emit(header) {
                self.reports.borrow_mut().push(report.id().into());
            }
        }
        Failure { code, uncertain }
    }
    fn invalid(&self, phase: &str) -> Failure {
        self.native(
            phase,
            &std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Service reply does not match request",
            ),
        )
    }
    async fn rpc<Q: Serialize + Validate, R: DeserializeOwned + Validate>(
        &self,
        exchange: &Exchange<'_>,
        request: &Q,
        max: usize,
        write: bool,
    ) -> Result<R> {
        let mut bytes = protocol::codec::encode(request, host::MAX_REQUEST)
            .map_err(|e| self.native_exchange("encode_request", &e, Some(exchange)))?;
        bytes.push(b'\n');
        let work = async {
            exchange.phase.set("connect");
            let mut stream = tokio::net::UnixStream::connect(exchange.socket_path)
                .await
                .map_err(|e| self.native_exchange("connect", &e, Some(exchange)))?;
            self.pending_write.set(write);
            exchange.phase.set("write_request");
            exchange.write_started.set(true);
            stream
                .write_all(&bytes)
                .await
                .map_err(|e| self.native_exchange("write_request", &e, Some(exchange)))?;
            exchange.write_completed.set(true);
            exchange.phase.set("read_reply");
            let mut bytes = Vec::new();
            let read = stream.take((max + 2) as u64).read_to_end(&mut bytes).await;
            exchange.reply_bytes.set(Some(bytes.len()));
            read.map_err(|e| self.native_exchange("read_reply", &e, Some(exchange)))?;
            if bytes.last() != Some(&b'\n') || bytes[..bytes.len() - 1].contains(&b'\n') {
                return Err(self.native_exchange(
                    "reply_framing",
                    &std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "Service reply framing is invalid",
                    ),
                    Some(exchange),
                ));
            }
            exchange.phase.set("decode_reply");
            protocol::codec::decode_detailed(&bytes, max + 1).map_err(|error| {
                let mut facts = exchange.facts();
                facts.insert("validation".into(), error.location());
                facts.insert(
                    "source_excluded".into(),
                    json!("service reply bytes and decoder message may contain private payloads"),
                );
                self.report_failure(
                    "dependency_io_failed",
                    "Runtime service reply could not be decoded",
                    facts,
                    None,
                    self.pending_write.get(),
                )
            })
        };
        let result =
            tokio::time::timeout(Duration::from_secs(exchange.timeout_seconds), work).await;
        match result {
            Ok(r) => r,
            Err(e) => Err(self.native_exchange("exchange_timeout", &e, Some(exchange))),
        }
    }
    async fn host(
        &self,
        trace: protocol::TraceId,
        command: host::Command,
        write: bool,
    ) -> Result<host::Reply> {
        let id = fresh();
        let request = host::Request {
            request_id: id,
            protocol: host::HostProtocol::MrcHost,
            version: host::VERSION,
            trace_id: trace,
            command,
        };
        let exchange = Exchange::new(
            "host",
            &self.config.host_socket_path,
            id,
            self.config.timeout_seconds,
        );
        let response: host::Response = self
            .rpc(&exchange, &request, host::MAX_RESPONSE, write)
            .await?;
        if response.request_id != id || response.trace_id != trace {
            let mut facts = exchange.facts();
            facts.insert("response_request_id".into(), json!(response.request_id));
            facts.insert("expected_trace_id".into(), json!(trace));
            facts.insert("response_trace_id".into(), json!(response.trace_id));
            return Err(self.report_failure(
                "dependency_io_failed",
                "Host response correlation did not match the request",
                facts,
                None,
                self.pending_write.get(),
            ));
        }
        if let host::Reply::Error { code, uncertain } = &response.reply {
            self.pending_write.set(*uncertain);
            let mut facts = exchange.facts();
            facts.insert("dependency_code".into(), json!(code));
            return Err(self.report_failure(
                "dependency_error",
                "Host rejected the runtime service request",
                facts,
                response.report_id,
                *uncertain,
            ));
        }
        // Call sites clear uncertainty only after operation-specific receipt validation.
        Ok(response.reply)
    }
    async fn broker(
        &self,
        command: broker::Command,
        write: bool,
        wait_ms: u32,
    ) -> Result<broker::Reply> {
        let id = fresh();
        let request = broker::Request {
            request_id: id,
            protocol: broker::Protocol::MrcBroker,
            version: broker::VERSION,
            command,
        };
        let exchange = Exchange::new(
            "broker",
            &self.config.broker_socket_path,
            id,
            self.config.timeout_seconds + (wait_ms as u64).div_ceil(1000),
        );
        let response: broker::Response = self
            .rpc(&exchange, &request, broker::MAX_RESPONSE, write)
            .await?;
        if response.request_id != id {
            let mut facts = exchange.facts();
            facts.insert("response_request_id".into(), json!(response.request_id));
            return Err(self.report_failure(
                "dependency_io_failed",
                "Broker response correlation did not match the request",
                facts,
                None,
                self.pending_write.get(),
            ));
        }
        if let broker::Reply::Error {
            code,
            effects_uncertain,
        } = &response.reply
        {
            self.pending_write.set(*effects_uncertain);
            let mut facts = exchange.facts();
            facts.insert("dependency_code".into(), json!(code));
            return Err(self.report_failure(
                "dependency_error",
                "Broker rejected the runtime service request",
                facts,
                response.report_id,
                *effects_uncertain,
            ));
        }
        Ok(response.reply)
    }
    async fn inspect(&self, h: &Handle) -> Result<host::ActivityInfo> {
        match self
            .host(
                self.call.trace_id,
                host::Command::Inspect {
                    invocation_id: h.invocation_id,
                },
                false,
            )
            .await?
        {
            host::Reply::Activity { activity, .. } if activity.invocation_id == h.invocation_id => {
                self.pending_write.set(false);
                Ok(activity)
            }
            _ => Err(self.invalid("inspect_receipt")),
        }
    }
    fn submission(
        &self,
        input: &SubmitInput,
        invocation_id: protocol::TraceId,
    ) -> Result<Value> {
        crate::compose_submission(self.config, input, invocation_id)
            .map_err(|e| self.native("validate_submission", &e))
    }
    async fn queue(
        &self,
        action: &protocol::interfaces::tool_queue::Action,
        result: &mut RuntimeResult,
    ) -> Result<()> {
        use protocol::interfaces::tool_queue::Action;
        let queue_id = action.queue_id().map(str::to_owned);
        let mut trace = self.call.trace_id;
        let command = match action {
            Action::Create(i) => host::Command::QueueData{command:Data::QueueCreate {name:i.name.clone()}},
            Action::Collections(i)=>host::Command::QueueData{command:Data::QueueCollections{queue_ids:i.queue_ids.clone()}},
            Action::Rename(i)=>host::Command::QueueData{command:Data::QueueRename{queue_id:i.queue_id.clone(),name:i.name.clone(),expected_revision:i.expected_revision}},
            Action::Move(i)=>host::Command::QueueData{command:Data::QueueMove{source_queue_id:i.source_queue_id.clone(),destination_queue_id:i.destination_queue_id.clone(),selection:i.selection.clone(),destination_policy:i.destination_policy}},
            Action::Clear(i)=>host::Command::QueueData{command:Data::QueueClear{queue_id:i.queue_id.clone()}},
            Action::Add(i) => {
                trace = self.call.invocation_id();
                result.invocation_id = Some(trace);
                let mut payload = self.submission(&i.submission, trace)?;
                payload["input"]["submission"]["path"]=json!("queue");
                host::Command::QueueAppend {
                    submission: protocol::interfaces::queue::QueuedSubmission {
                        text:i.submission.prompt.clone(),
                        origin_id: None,
                        invocation: host::Invocation {
                            reporting_component: Some("mrc-submit".into()),
                            retention: protocol::interfaces::invocation::Retention::Prepared,
                            endpoint: self.config.submit_endpoint.clone(),
                            cwd: None,
                            payload,
                        },
                        queue_id: i.queue_id.clone(),
                        mailbox: true,
                    },
                }
            }
            Action::List(i) => host::Command::QueueStatus {
                queue_id: i.queue_id.clone(),
                after_number: i.after_number,
                limit: i.limit,
            },
            Action::Read(i) => host::Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueRead{
                queue_id: i.queue_id.clone(),
                invocation_id: i.invocation_id,
                offset: i.offset,
                max_bytes: i.max_bytes,
            }},
            Action::Edit(_) => unreachable!("Submit owns preparation"),
            Action::Delete(i) => host::Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueDelete{
                queue_id: i.queue_id.clone(),
                number: i.number,
            }},
            Action::Restore(i) => host::Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueRestore{
                queue_id: i.queue_id.clone(),
                number: i.number,
            }},
            Action::Start(i) => host::Command::QueueStart {
                session_id: i.session_id.clone(),
                queue_id: i.queue_id.clone(),
            },
            Action::Stop(_) => unreachable!("Submit owns preparation"),
            Action::Autostart(i) => host::Command::QueueAutostart {
                queue_id: i.queue_id.clone(),
                on: i.on,
            },
        };
        let submission_command=match &command{host::Command::QueueData{command}=>Some(command.clone()),_=>None};
        let reply=self.host(trace, command, action.is_write()).await?;
        if let Some(command)=submission_command {
            let host::Reply::QueueData{result:returned}=&reply else{return Err(self.invalid("queue_receipt"));};
            command.validate_result(returned).map_err(|_|self.invalid("queue_receipt"))?;
        }
        match reply {
            host::Reply::QueueData{result:DataResult::Collections{collections}} if matches!(action,Action::Collections(_)|Action::Rename(_))=>{
                result.queue_collections=Some(collections);
            },
            host::Reply::QueueData{result:DataResult::Changed{result:change}} if matches!(action,Action::Move(_)|Action::Clear(_))=>{
                result.queue_change=Some(change);
            },
            host::Reply::QueueData{result:DataResult::Created { queue_id }} if matches!(action, Action::Create(_)) => { result.queue_id=Some(queue_id); },
            host::Reply::QueueData{result:DataResult::Accepted{queue_id}} if matches!(action,Action::Delete(_)|Action::Restore(_))=>{
                match self.host(self.call.trace_id,host::Command::QueueStatus{queue_id:queue_id.clone(),after_number:0,limit:16},false).await? {
                    host::Reply::Queue{status} if status.queue_id==queue_id=>result.queue=Some(status),
                    _=>return Err(self.invalid("queue_status_receipt")),
                }
            },
            host::Reply::Queue { status }
                if !matches!(action, Action::Read(_)) && Some(&status.queue_id) == queue_id.as_ref() =>
            {
                result.queue = Some(status);
            }
            host::Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Bytes{
                invocation_id,
                offset,
                total_bytes,
                bytes,
                handoff,
                ..}} => {
                let Action::Read(_) = action else {
                    return Err(self.invalid("queue_receipt"));
                };
                result.queue_bytes = Some(QueueBytes {
                    invocation_id,
                    offset,
                    total_bytes,
                    bytes,
                    handoff,
                });
            }
            _ => return Err(self.invalid("queue_receipt")),
        }
        self.pending_write.set(false);
        Ok(())
    }
    async fn submit(&self, input: &SubmitInput, result: &mut RuntimeResult, package: Option<(&host::Invocation,bool)>, unit:Option<protocol::TraceId>) -> Result<()> {
        let invocation_id = self.call.invocation_id();
        result.invocation_id = Some(invocation_id);
        // Validate the complete ordinary Submit request before creating any receiver.
        let (payload, endpoint, cwd, mailbox) = if let Some((invocation,mailbox))=package {
            let mut payload=invocation.payload.clone();
            payload["trace_id"]=json!(invocation_id);
            payload.as_object_mut().expect("validated envelope").remove("request_id");
            payload["output_targets"]=json!([]);
            payload["result_delivery"]=json!("stdout");
            payload["config"]["output_broker"]=json!(self.config.broker_socket_path);
            // Host composes the common Mailbox binding at dispatch, not an
            // owner-specific placeholder containing its administration socket.
            payload.as_object_mut().expect("request").remove("mailbox");
            let _:protocol::interfaces::submit::Request=protocol::codec::decode_detailed(&serde_json::to_vec(&payload).expect("JSON"),protocol::interfaces::submit::MAX_REQUEST).map_err(|e|self.native("validate_submission",&e))?;
            (payload,invocation.endpoint.clone(),invocation.cwd.clone(),mailbox)
        } else {
            // A mailbox belongs to an activity, independently of organization.
            let mailbox = true;
            (self.submission(input, invocation_id)?, self.config.submit_endpoint.clone(), None, mailbox)
        };
        let invocation = host::Invocation {
            reporting_component: Some("mrc-submit".into()),
            retention: protocol::interfaces::invocation::Retention::Prepared,
            endpoint,
            cwd,
            payload,
        };
        self.admit(invocation,input.session_id.clone().or_else(||self.config.current_session_id.clone()),mailbox,result,unit).await
    }
    async fn admit(&self, invocation: host::Invocation, session_id: Option<String>, mailbox: bool, result: &mut RuntimeResult, unit: Option<protocol::TraceId>) -> Result<()> {
        let invocation_id = self.call.invocation_id();
        result.invocation_id = Some(invocation_id);
        let target_id = format!("runtime-{invocation_id}");
        match self
            .broker(
                broker::Command::Open {
                    target_id: target_id.clone(),
                },
                true,
                0,
            )
            .await?
        {
            broker::Reply::Opened { target_id: id, .. } if id == target_id => {
                self.receiver_owned.set(true);
                self.pending_write.set(false)
            }
            _ => return Err(self.invalid("open_receipt")),
        }
        let collection = match self
            .broker(
                broker::Command::ConfigureCollection {
                    target_id: target_id.clone(),
                    enabled: true,
                    max_bytes: self.config.collection_max_bytes,
                },
                true,
                0,
            )
            .await?
        {
            broker::Reply::CollectionConfigured {
                target_id: id,
                collection: Some(c),
            } if id == target_id && c.max_bytes == self.config.collection_max_bytes => {
                self.pending_write.set(false);
                c
            }
            _ => return Err(self.invalid("collection_receipt")),
        };
        result.handle = Some(Handle {
            invocation_id,
            collection_id: collection.collection_id,
        });
        result.collection = Some(collection);
        let select = protocol::output::Selection {
            kinds: vec![
                protocol::output::Kind::Diagnostic,
                protocol::output::Kind::Error,
                protocol::output::Kind::Warning,
                protocol::output::Kind::Text,
                protocol::output::Kind::Result,
                protocol::output::Kind::Lifecycle,
                protocol::output::Kind::Data,
            ],
            ..Default::default()
        };
        let reference = match self
            .broker(
                broker::Command::Register {
                    target_id: target_id.clone(),
                    host_socket: self.config.host_socket_path.clone(),
                    select,
                    scope: host::Scope::Activity {
                        trace_id: invocation_id,
                    },
                },
                true,
                0,
            )
            .await?
        {
            broker::Reply::Registered {
                target_id: id,
                reference,
                ..
            } if id == target_id => {
                self.pending_write.set(false);
                reference
            }
            _ => return Err(self.invalid("registration_receipt")),
        };
        self.host_attempted.set(true);
        match self
            .host(
                invocation_id,
                if let Some(unit_id)=unit {host::Command::SubmitChild {
                    invocation,session_id:session_id.expect("owned session"),unit_id,mailbox,required_registrations:vec![reference],
                }} else {host::Command::Submit {
                    invocation,
                    session_id,
                    mailbox,
                    required_registrations: vec![reference],
                }},
                true,
            )
            .await?
        {
            host::Reply::Submitted { invocation_id: id } if id == invocation_id => {
                self.pending_write.set(false);
                result.submitted = true;
                Ok(())
            }
            _ => Err(self.invalid("submit_receipt")),
        }
    }
    async fn read(&self, input: &ReadInput, result: &mut RuntimeResult) -> Result<()> {
        result.handle = Some(input.handle.clone());
        result.invocation_id = Some(input.handle.invocation_id);
        // Query both owners independently. Host loss must not hide available
        // collected output, and Broker loss must not hide known process facts.
        let collected = self
            .broker(
                broker::Command::ReadCollection {
                    target_id: input.handle.target_id(),
                    collection_id: input.handle.collection_id,
                    offset: input.offset,
                    max_bytes: input.max_bytes,
                    wait_ms: input.wait_ms,
                },
                false,
                input.wait_ms,
            )
            .await;
        let mut failure = match collected {
            Ok(broker::Reply::CollectionRead {
                target_id,
                collection,
                offset,
                next_offset,
                data_base64,
            }) if target_id == input.handle.target_id()
                && collection.collection_id == input.handle.collection_id
                && offset == input.offset
                && next_offset - offset <= input.max_bytes as u64 =>
            {
                result.collection = Some(collection);
                result.offset = Some(offset);
                result.next_offset = Some(next_offset);
                result.data_base64 = Some(data_base64);
                self.pending_write.set(false);
                None
            }
            Ok(_) => Some(self.invalid("read_receipt")),
            Err(e) => Some(e),
        };
        match self.inspect(&input.handle).await {
            Ok(activity) => result.activity = Some(activity),
            Err(e) => {
                if failure.is_none() {
                    failure = Some(e);
                }
            }
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    async fn release(&self, input: &HandleInput, result: &mut RuntimeResult) -> Result<()> {
        result.handle = Some(input.handle.clone());
        result.invocation_id = Some(input.handle.invocation_id);
        let activity = self.inspect(&input.handle).await?;
        let settled = activity.state == host::ActivityState::Exited;
        result.activity = Some(activity);
        if !settled {
            return Err(Failure {
                code: "conflict",
                uncertain: false,
            });
        }
        match self
            .broker(
                broker::Command::Delete {
                    target_id: input.handle.target_id(),expected_collection:Some(input.handle.collection_id),
                },
                true,
                0,
            )
            .await?
        {
            broker::Reply::Deleted { target_id } if target_id == input.handle.target_id() => {
                self.pending_write.set(false);
                result.released = true;
                Ok(())
            }
            _ => Err(self.invalid("delete_receipt")),
        }
    }
}
fn fresh() -> protocol::TraceId {
    mrc_reporting::fresh_id().parse().expect("UUID")
}
/// Runs on the caller's async executor; no signals, subprocesses or installed adapters.
pub async fn invoke_async(call: Call, cancelled: impl Fn() -> bool) -> Value {
    // Serialize receiver preparation through cleanup across Gate processes. A
    // surviving pre-reconnect process must not delete a retry's live receiver.
    let admission_path=if call.gate.is_none(){match &call.operation{
        Operation::Submit(_,b)|Operation::SubmitGoal(_,b)|Operation::ConsolidateGoal(_,b)=>Some(std::path::Path::new(&b.config().host_socket_path).with_extension("runtime-admission.lock")),_=>None,
    }}else{None};
    let _owner=if let Some(path)=admission_path{match admission_lock(&path,&cancelled).await{Ok(file)=>Some(file),Err(())=>return output::failure("failed","dependency_io_failed",false)}}else{None};
    invoke_inner(call, cancelled, None,None).await
}
async fn admission_lock(path:&std::path::Path,cancelled:&impl Fn()->bool)->std::result::Result<std::fs::File,()>{
    use std::os::{fd::AsRawFd,unix::fs::OpenOptionsExt};
    let file=std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path).map_err(|_|())?;
    loop{
        if cancelled(){return Err(());}
        if unsafe{libc::flock(file.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)}==0{return Ok(file);}
        let error=std::io::Error::last_os_error();if error.kind()!=std::io::ErrorKind::WouldBlock{return Err(());}
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
/// Submit an ordinary unresolved Queue package, preserving its explicit selections.
/// The collection/admission path is identical to runtime_submit; new identities are composed.
pub async fn invoke_queued(config:ClientConfig, trace:protocol::TraceId, package:protocol::interfaces::queue::QueuedSubmission, session_id:String, reporting:Option<mrc_reporting::Context>, cancelled:impl Fn()->bool) -> Value {
    queued_inner(config,trace,package,session_id,None,reporting,cancelled).await
}
/// Trusted composed-unit child admission; never inherited by ordinary tools.
pub async fn invoke_queued_owned(config:ClientConfig, trace:protocol::TraceId, package:protocol::interfaces::queue::QueuedSubmission, session_id:String, unit:protocol::TraceId, reporting:Option<mrc_reporting::Context>, cancelled:impl Fn()->bool) -> Value {
    queued_inner(config,trace,package,session_id,Some(unit),reporting,cancelled).await
}
async fn queued_inner(config:ClientConfig, trace:protocol::TraceId, package:protocol::interfaces::queue::QueuedSubmission, session_id:String, unit:Option<protocol::TraceId>, reporting:Option<mrc_reporting::Context>, cancelled:impl Fn()->bool) -> Value {
    let valid=package.invocation.payload["trace_id"].as_str().and_then(|s|s.parse().ok());
    if valid.is_none_or(|id|package.validate(id).is_err()) || config.validate().is_err() {
        return output::failure("rejected","input_invalid",false);
    }
    let input=SubmitInput{prompt:package.invocation.payload["input"]["prompt"].as_str().unwrap_or("").into(),runtime:None,session_id:Some(session_id),scope_id:None};
    let mut call=match Call::prepare(trace,Operation::Submit(input,Binding::Client(config)),None,&[]) {Ok(c)=>c,Err(v)=>return v};
    call.reporting=reporting;
    invoke_inner(call,cancelled,Some(package),unit).await
}
async fn invoke_inner(call: Call, cancelled: impl Fn() -> bool, package:Option<protocol::interfaces::queue::QueuedSubmission>, unit:Option<protocol::TraceId>) -> Value {
    let config = match &call.operation {
        Operation::Queue(_, b)
        | Operation::Submit(_, b)
        | Operation::SubmitGoal(_, b)
        | Operation::ConsolidateGoal(_, b)
        | Operation::Read(_, b)
        | Operation::Release(_, b) => b.config(),
        _ => unreachable!(),
    };
    if let Operation::Queue(action,_) = &call.operation{
        use protocol::interfaces::{tool_queue::Action,submit_queue::Action as Preparation};
        let preparation=match action{
            Action::Start(i)=>Some(Preparation::Start{session_id:i.session_id.clone()}),Action::Stop(_)=>Some(Preparation::Stop{}),
            Action::Edit(i)=>Some(Preparation::Edit{number:i.number,prompt:i.prompt.clone()}),
            Action::Delete(i)=>Some(Preparation::Delete{number:i.number,session_id:i.session_id.clone().or_else(||config.current_session_id.clone())}),_=>None,
        };
        if let Some(action)=preparation{return crate::process::queue(&call,config,action,&cancelled).await;}
    }
    // Resolve only the ordering association now. Ordinary Submit resolves fresh
    // Goal settings, paths, runtime and Context when Host dispatches this unit.
    let requested_goal=match &call.operation {
        Operation::SubmitGoal(input,_)=>Some(&input.goal),
        Operation::ConsolidateGoal(input,_)=>Some(&input.goal),
        _=>None,
    };
    let goal_submission=if let Some(selector) = requested_goal {
        let reply=crate::process::goal_get(&call,config,selector,&cancelled).await;
        if reply["status"]!="completed"{return reply;}
        let goal:protocol::interfaces::goal::GoalResult=serde_json::from_value(reply["result"].clone()).expect("validated Goal result");
        if !goal.goal.active{return output::failure("rejected","goal_inactive",false);}
        let Some(session_id)=goal.goal.resources.session_id else{return output::failure("rejected","goal_session_missing",false);};
        Some((session_id,protocol::interfaces::goal::Selector::Id{id:goal.goal.id}))
    }else{None};
    let client = Client {
        config,
        call: &call,
        pending_write: Cell::new(false),
        reports: RefCell::new(Vec::new()),
        receiver_owned: Cell::new(false),
        host_attempted: Cell::new(false),
    };
    let mut result = RuntimeResult::default();
    let outcome = {
        let work = async {
            match &call.operation {
                Operation::Queue(a, _) => client.queue(a, &mut result).await,
                Operation::Submit(i, _) => client.submit(i, &mut result, package.as_ref().map(|p|(&p.invocation,p.mailbox)),unit).await,
                Operation::SubmitGoal(..) | Operation::ConsolidateGoal(..) => {
                    let (session_id,selector)=goal_submission.as_ref().expect("resolved Goal session");
                    let payload=match &call.operation {
                        Operation::SubmitGoal(input,_)=>{
                            let input=SubmitInput{prompt:input.prompt.clone(),runtime:None,session_id:Some(session_id.clone()),scope_id:None};
                            crate::submission::compose_goal_submission(config,&input,selector,call.invocation_id())
                        },
                        Operation::ConsolidateGoal(..)=>crate::submission::compose_goal_consolidation(config,selector,call.invocation_id()),
                        _=>unreachable!(),
                    }.map_err(|e|client.native("validate_submission",&e))?;
                    let invocation=host::Invocation{
                        reporting_component:Some("mrc-submit".into()),
                        endpoint:config.submit_endpoint.clone(),cwd:None,payload,
                        retention:protocol::interfaces::invocation::Retention::Prepared,
                    };
                    client.admit(invocation,Some(session_id.clone()),true,&mut result,None).await
                },
                Operation::Read(i, _) => client.read(i, &mut result).await,
                Operation::Release(i, _) => client.release(i, &mut result).await,
                _ => unreachable!(),
            }
        };
        tokio::pin!(work);
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        loop {
            tokio::select! { biased;
                r = &mut work => break r,
                _ = tick.tick() => if cancelled() { break Err(Failure { code: "cancelled", uncertain: client.pending_write.get() }); }
            }
        }
    };
    // A correlated Opened receipt establishes ownership. Failed or ambiguous
    // Open never authorizes deleting a possibly pre-existing endpoint. Once owned,
    // no Host attempt means no running child can need this receiver.
    // A correlated definite Host refusal likewise permits settlement. Unknown
    // admission never permits deletion or resubmission.
    if let Err(primary)=&outcome {
        if client.receiver_owned.get()&&!result.submitted&&(!client.host_attempted.get()||(!primary.uncertain&&primary.code!="conflict")) {
            let target_id=format!("runtime-{}",result.invocation_id.expect("receiver identity"));
            let cleanup=client.broker(broker::Command::Delete{target_id:target_id.clone(),expected_collection:result.handle.as_ref().map(|h|h.collection_id)},true,0).await;
            match cleanup {
                Ok(broker::Reply::Deleted{target_id:id}) if id==target_id=>{
                    result.released=result.handle.is_some();
                },
                _=>{
                    let context=call.reporting.clone().unwrap_or_else(||mrc_reporting::Reporter::new(COMPONENT,env!("CARGO_PKG_VERSION")).context(Some(call.trace_id),call.correlation.clone(),Some("cleanup".into())));
                    if let Ok(report)=context.error("dependency_cleanup_uncertain","Runtime receiver cleanup unconfirmed",json!({"target_id":target_id,"invocation_id":result.invocation_id,"host_attempted":client.host_attempted.get(),"primary_code":primary.code}).as_object().unwrap().clone(),None,true){client.reports.borrow_mut().push(report.id().into());}
                }
            }
        }
    }
    let mut value = match outcome {
        Ok(()) => output::completed(json!(result)),
        Err(e) => {
            result.result_complete = false;
            let mut v = output::failure(
                if e.code == "cancelled" {
                    "cancelled"
                } else {
                    "failed"
                },
                e.code,
                e.uncertain,
            );
            v["result"] = json!(result);
            v["causes"] = json!(client.reports.into_inner());
            v
        }
    };
    call.preserve_recovery(&mut value);
    value
}

#[cfg(test)] mod admission_lock_tests {
    use super::*;
    #[tokio::test] async fn preparation_owner_is_shared_across_process_style_file_opens(){
        let path=std::env::temp_dir().join(format!("mrc-admission-lock-{}",fresh()));
        let owner=admission_lock(&path,&||false).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(50),admission_lock(&path,&||false)).await.is_err());
        drop(owner);let resumed=admission_lock(&path,&||false).await.unwrap();drop(resumed);std::fs::remove_file(path).unwrap();
    }
}
