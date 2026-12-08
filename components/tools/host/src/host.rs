//! Bounded service-protocol client. Host remains the sole activity owner.
use crate::{contract::*, dependency::Call, output, session};
use protocol::interfaces::host;
use serde_json::{json, Value};
use std::{cell::Cell, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub fn invoke(call: Call) -> Value {
    if session::cancelled() { return output::failure("cancelled", "cancelled", false); }
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error)=>{let mut result=output::failure("failed","dependency_io_failed",false);result["causes"]=json!(report(&call,call.host_request.request_id,"runtime_start",&error,None).into_iter().collect::<Vec<_>>());return result;},
    };
    runtime.block_on(exchange(&call))
}
async fn exchange(call: &Call) -> Value {
    let causes=std::cell::RefCell::new(Vec::<String>::new());
    let service_request_id=Cell::new(call.host_request.request_id);
    let accepted_submission=std::cell::RefCell::new(None::<protocol::interfaces::mailbox::LiveCorrelation>);
    let native=|code:&'static str,phase:&str,error:&(dyn std::error::Error+'static),bytes:Option<(&[u8],bool,protocol::report::EndedBy)>|{if let Some(id)=report(call,service_request_id.get(),phase,error,bytes){causes.borrow_mut().push(id);}code};
    let finish=|mut value:Value|{if value["status"]!="completed"{let ids=value.as_object_mut().unwrap().entry("causes").or_insert_with(||json!([]));ids.as_array_mut().unwrap().extend(causes.borrow().iter().map(|id|json!(id)));
        if let Some(correlation)=accepted_submission.borrow().as_ref(){value["live_correlation"]=json!(correlation);value["delivery"]=json!("accepted");value["consumption"]=json!("unobserved");value["application"]=json!("unobserved");value["submission_release"]=json!("unconfirmed");}
    }value};
    let dispatched = Cell::new(false);
    let work = async {
        // One exact binding read, one submission, then explicit retention release.
        // Release does not cancel pending delivery or assert consumption. Never a
        // retry, successor search, or re-resolution after an uncertain write.
        let mut live_request=None;
        let mut release_request=None;
        let mut accepted_response=None;
        let (response,bytes)=loop {
        let request=release_request.as_ref().or(live_request.as_ref()).unwrap_or(&call.host_request);
        service_request_id.set(request.request_id);
        let mutating=live_request.is_some()||(call.live.is_none()&&call.may_write());
        let mut socket = tokio::net::UnixStream::connect(&call.host.host_socket_path).await.map_err(|error|native("dependency_io_failed","socket_io",&error,None))?;
        let mut bytes = protocol::codec::encode(request, host::MAX_REQUEST).map_err(|error|native("request_limit","encode_request",&error,None))?;
        bytes.push(b'\n');
        // Once writing starts a missing reply cannot prove a control or cancellation was not delivered.
        if mutating{dispatched.set(true);}
        socket.write_all(&bytes).await.map_err(|error|native("dependency_io_failed","socket_io",&error,None))?;
        let mut bytes = Vec::new();
        socket.take((host::MAX_RESPONSE + 2) as u64).read_to_end(&mut bytes).await.map_err(|error|native("dependency_io_failed","socket_io",&error,None))?;
        if bytes.len() > host::MAX_RESPONSE + 1 { return Err(native("dependency_response_limit","validate_reply",&protocol::validation::Invalid("service reply exceeds byte limit"),Some((&bytes,false,protocol::report::EndedBy::SourceLimit)))); }
        if bytes.last() != Some(&b'\n') || bytes[..bytes.len()-1].contains(&b'\n') { return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof)))); }
        let response: host::Response = protocol::codec::decode_detailed(&bytes, host::MAX_RESPONSE + 1).map_err(|error|native("dependency_response_invalid","validate_reply",&error,Some((&bytes,true,protocol::report::EndedBy::Eof))))?;
        if response.request_id != request.request_id || response.trace_id != call.trace_id { return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof)))); }

        if release_request.is_some(){
            match response.reply {
                host::Reply::Accepted{}=>break accepted_response.take().expect("accepted submission"),
                host::Reply::Error{code,uncertain}=>{let mut failure=output::failure("failed",code.as_str(),uncertain);failure["causes"]=json!(response.report_id.into_iter().collect::<Vec<_>>());return Ok(failure);},
                _=>return Err(native("dependency_response_invalid","release_submission",&protocol::validation::Invalid("expected release receipt"),Some((&bytes,true,protocol::report::EndedBy::Eof)))),
            }
        }
        if live_request.is_none() {
            if let Some(live)=&call.live {
                match response.reply {
                    host::Reply::MailboxDescription{mailbox_id,invocation_id,closed:false,description:Some(ref description),..}
                        if invocation_id==live.invocation_id&&description.interface=="run"&&description.version==1=>{
                        live_request=Some(host::Request{request_id:mrc_reporting::fresh_id().parse().expect("UUID"),protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:call.trace_id,
                            command:host::Command::MailboxSubmit{mailbox_id,invocation_id,submission_id:live.submission_id,interface:"run".into(),version:1,command:live.command.clone()}});
                        continue;
                    },
                    host::Reply::Error{code,uncertain}=>{let mut failure=output::failure("failed",code.as_str(),uncertain);failure["causes"]=json!(response.report_id.into_iter().collect::<Vec<_>>());return Ok(failure);},
                    _=>return Err(native("dependency_response_invalid","bind_live_target",&protocol::validation::Invalid("exact Run Mailbox unavailable"),None)),
                }
            }
        }
        if let (Some(live),Some(submitted))=(&call.live,&live_request){
            if matches!(&response.reply,host::Reply::Accepted{}) {
                let mailbox_id=match submitted.command{host::Command::MailboxSubmit{mailbox_id,..}=>mailbox_id,_=>unreachable!("resolved live submission")};
                let correlation=protocol::interfaces::mailbox::LiveCorrelation{mailbox_id,instance_id:live.invocation_id,submission_id:live.submission_id,
                    interface:"run".into(),version:1,operation:live.command["type"].as_str().expect("Run control").into()};
                accepted_submission.replace(Some(correlation.clone()));
                release_request=Some(host::Request{request_id:mrc_reporting::fresh_id().parse().expect("UUID"),protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:call.trace_id,
                    command:host::Command::LiveReleaseSubmission{set_id:None,correlation}});
                accepted_response=Some((response,bytes));continue;
            }
        }
        break (response,bytes);
        };
        if call.native {
            if let host::Command::QueueData{command} = &call.host_request.command {
                if let host::Reply::QueueData{result} = &response.reply {
                    command.validate_result(result).map_err(|error|native("dependency_response_invalid","validate_reply",&error,Some((&bytes,true,protocol::report::EndedBy::Eof))))?;
                    return Ok(output::completed(json!(result)));
                }
                if !matches!(&response.reply, host::Reply::Error{..}) {
                    return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("expected Queue result"),Some((&bytes,true,protocol::report::EndedBy::Eof))));
                }
            }
            return Ok(match response.reply {
                host::Reply::Error{code,uncertain}=>{let mut failure=output::failure("failed",code.as_str(),uncertain);failure["causes"]=json!(response.report_id.into_iter().collect::<Vec<_>>());failure},
                reply=>output::completed(serde_json::to_value(reply).expect("Host public result")),
            });
        }
        let result = match response.reply {
            host::Reply::SessionOpened{session_id}=>ActivityResult::SessionOpened{session_id},
            host::Reply::SessionClosed{session_id}=>ActivityResult::SessionClosed{session_id},
            host::Reply::SessionExecution{session_id,unit_id,interactions,control_target}=>ActivityResult::SessionExecution{session_id,unit_id,interactions,control_target},
            host::Reply::Units{session_id,active,waiting,interruption,previous_executions}=>ActivityResult::Units{session_id,active,waiting,interruption,previous_executions},
            // Queue membership is Host metadata, not part of the activity tool result.
            host::Reply::Activity { activity, output_targets, .. } => ActivityResult::Activity { activity, output_targets },
            host::Reply::Activities { activities, next_after } => ActivityResult::Activities { activities, next_after },
            host::Reply::Mailbox { invocation_id, component, closed, pending, acknowledged, position } => ActivityResult::Controls { invocation_id, component, closed, pending, acknowledged, position },
            host::Reply::CancelRequested { invocation_id, requested } => ActivityResult::CancelRequested { invocation_id, requested },
            host::Reply::Accepted {} => match &live_request.as_ref().unwrap_or(&call.host_request).command {
                host::Command::MailboxSubmit { invocation_id, submission_id, command, .. } => match serde_json::from_value::<protocol::interfaces::run::RuntimeControl>(command.clone()) {
                    Ok(protocol::interfaces::run::RuntimeControl::SetReasoningEffort{effort})=>ActivityResult::ReasoningRequested { invocation_id: *invocation_id, submission_id: *submission_id, effort },
                    Ok(protocol::interfaces::run::RuntimeControl::Steering{..})=>ActivityResult::SteeringRequested { invocation_id: *invocation_id, submission_id: *submission_id },
                    _=>return Err("dependency_response_invalid"),
                },
                _ => return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof)))),
            },
            host::Reply::Error { code, uncertain } => {let mut failure=output::failure("failed",code.as_str(),uncertain);failure["causes"]=json!(response.report_id.into_iter().collect::<Vec<_>>());return Ok(failure);},
            _ => return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof)))),
        };
        call.validate_result(&result).map_err(|error|native("dependency_response_invalid","validate_reply",&error,Some((&bytes,true,protocol::report::EndedBy::Eof))))?;
        Ok(output::completed(json!(result)))
    };
    tokio::pin!(work);
    let deadline = tokio::time::sleep(Duration::from_secs(call.host.timeout_seconds));
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    loop {
        // Prefer an available authoritative reply over a simultaneous cancellation.
        let failure = tokio::select! {
            biased;
            result = &mut work => match result { Ok(value) => return finish(value), Err(code) => ("failed", code) },
            _ = &mut deadline => ("limit",native("dependency_timeout","socket_deadline",&std::io::Error::new(std::io::ErrorKind::TimedOut,"service exchange deadline expired"),None)),
            _ = tick.tick() => {
                if !session::cancelled() { continue; }
                ("cancelled", "cancelled")
            }
        };
        return finish(output::failure(failure.0, failure.1, dispatched.get() && call.may_write()));
    }
}

fn report(call:&Call,service_request_id:protocol::TraceId,phase:&str,error:&(dyn std::error::Error+'static),bytes:Option<(&[u8],bool,protocol::report::EndedBy)>)->Option<String>{
 let context=mrc_reporting::Reporter::new(COMPONENT,env!("CARGO_PKG_VERSION")).context(Some(call.trace_id),call.correlation.clone(),Some("service_exchange".into()));
 let mut facts=mrc_reporting::native_facts(error);facts.extend(json!({"phase":phase,"socket_path":call.host.host_socket_path,"service_request_id":service_request_id}).as_object().unwrap().clone());
 let header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"dependency_rpc_failed","Service exchange failed",facts).ok()?;
 let result=if let Some((bytes,complete,ended_by))=bytes{context.bytes(header,protocol::report::Attachment{name:"rejected_reply".into(),source:"service.reply".into(),media_type:"application/octet-stream".into(),representation:protocol::report::Representation::ObservedBytes,transformations:None},bytes,complete,ended_by)}else{context.emit(header)};
 result.ok().map(|report|report.id().into())
}

#[cfg(test)]
mod steering_tests {
    use super::*;
    use std::{io::{BufRead, Write}, os::unix::net::UnixListener};

    #[test]
    fn steering_exchange_distinguishes_acceptance_from_lost_or_invalid_reply() {
        for mode in ["accepted", "lost", "wrong_trace", "describe_lost", "describe_wrong", "release_lost", "release_rejected", "release_wrong"] {
            let dir = std::env::temp_dir().join(format!("mrc-steer-{}", mrc_reporting::fresh_id()));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("host.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                std::io::BufReader::new(&stream).read_line(&mut line).unwrap();
                let request: host::Request = serde_json::from_str(&line).unwrap();
                let host::Command::MailboxDescribe{invocation_id}=request.command else{panic!("resolve exact target once")};
                let mailbox_id=protocol::interfaces::mailbox::Reference{service_id:invocation_id,allocation:1.try_into().unwrap()};
                if mode=="describe_lost"{return;}
                let response=host::Response{request_id:request.request_id,report_id:None,protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:request.trace_id,
                    reply:host::Reply::MailboxDescription{mailbox_id,invocation_id:if mode=="describe_wrong"{request.trace_id}else{invocation_id},component:"run".into(),closed:false,description:Some(protocol::interfaces::run::live_description())}};
                let mut bytes=serde_json::to_vec(&response).unwrap();bytes.push(b'\n');stream.write_all(&bytes).unwrap();drop(stream);
                if mode=="describe_wrong"{return;}
                let (mut stream,_)=listener.accept().unwrap();let mut line=String::new();std::io::BufReader::new(&stream).read_line(&mut line).unwrap();
                let request:host::Request=serde_json::from_str(&line).unwrap();
                assert!(matches!(request.command,host::Command::MailboxSubmit{mailbox_id:address,invocation_id:id,ref command,..} if address==mailbox_id&&id==invocation_id&&command["type"]=="steering"));
                if mode != "lost" {
                    let response = host::Response { request_id: request.request_id, report_id: None,
                        protocol: host::HostProtocol::MrcHost, version: host::VERSION,
                        trace_id: if mode == "wrong_trace" { "42345678-1234-4234-8234-123456789abc".parse().unwrap() } else { request.trace_id },
                        reply: host::Reply::Accepted {} };
                    let mut bytes = serde_json::to_vec(&response).unwrap(); bytes.push(b'\n');
                    stream.write_all(&bytes).unwrap();
                }
                drop(stream);
                if mode=="accepted"||mode.starts_with("release_"){
                    let (mut stream,_)=listener.accept().unwrap();let mut line=String::new();std::io::BufReader::new(&stream).read_line(&mut line).unwrap();
                    let request:host::Request=serde_json::from_str(&line).unwrap();
                    assert!(matches!(request.command,host::Command::LiveReleaseSubmission{set_id:None,correlation} if correlation.mailbox_id==mailbox_id&&correlation.instance_id==invocation_id&&correlation.operation=="steering"));
                    if mode=="release_lost"{return;}
                    let response=host::Response{request_id:request.request_id,report_id:if mode=="release_rejected"{Some(request.trace_id.to_string())}else{None},protocol:host::HostProtocol::MrcHost,version:host::VERSION,
                        trace_id:if mode=="release_wrong"{invocation_id}else{request.trace_id},
                        reply:if mode=="release_rejected"{host::Reply::Error{code:"conflict".parse().unwrap(),uncertain:false}}else{host::Reply::Accepted{}}};
                    let mut bytes=serde_json::to_vec(&response).unwrap();bytes.push(b'\n');stream.write_all(&bytes).unwrap();
                }
            });
            let request = Request::parse(json!({"protocol":"mrc-component","version":1,
                "trace_id":"12345678-1234-4234-8234-123456789abc","operation":"activity_steer",
                "input":{"invocation_id":"22345678-1234-4234-8234-123456789abc",
                    "submission_id":"32345678-1234-4234-8234-123456789abc","text":"Review this finding."},
                "config":{"host_socket_path":path}}), true).unwrap();
            let call = Call::prepare(request.trace_id, request.operation, request.request_id, &[]).ok().unwrap();
            let invocation_id=call.live.as_ref().unwrap().invocation_id;
            let result = invoke(call);
            server.join().unwrap();
            if mode == "accepted" {
                assert_eq!(result["status"], "completed");
                assert_eq!(result["result"]["type"], "steering_requested");
            } else {
                assert_eq!(result["status"], "failed");
                if mode.starts_with("describe_")||mode=="release_rejected"{assert!(result.get("settlement").is_none());}else{assert_eq!(result["settlement"],"uncertain");}
                if mode.starts_with("release_"){assert_eq!(result["delivery"],"accepted");assert_eq!(result["submission_release"],"unconfirmed");assert_eq!(result["application"],"unobserved");assert_eq!(result["live_correlation"]["instance_id"],invocation_id.to_string());assert_eq!(result["live_correlation"]["operation"],"steering");}
            }
            std::fs::remove_file(path).unwrap();
            std::fs::remove_dir(dir).unwrap();
        }
    }
}
