//! Bounded service-protocol client. Broker remains the sole receiver owner.
use crate::{contract::*, dependency::Call, output, session};
use protocol::interfaces::broker;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub fn invoke(call: Call) -> Value {
    if session::cancelled() {
        return output::failure("cancelled", "cancelled", false);
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error)=>{let mut result=output::failure("failed","dependency_io_failed",false);result["causes"]=json!(report(&call,"runtime_start",&error,None).into_iter().collect::<Vec<_>>());return result;},
    };
    runtime.block_on(exchange(&call))
}
async fn exchange(call: &Call) -> Value {
    let causes=std::cell::RefCell::new(Vec::<String>::new());
    let native=|code:&'static str,phase:&str,error:&(dyn std::error::Error+'static),evidence:Option<(&[u8],bool,protocol::report::EndedBy)>|{if let Some(id)=report(call,phase,error,evidence){causes.borrow_mut().push(id);}code};
    let finish=|mut value:Value|{if value["status"]!="completed"{let ids=value.as_object_mut().unwrap().entry("causes").or_insert_with(||json!([]));ids.as_array_mut().unwrap().extend(causes.borrow().iter().map(|id|json!(id)));}value};
    let work = async {
        let handshake_deadline =
            tokio::time::Instant::now() + Duration::from_secs(call.broker.timeout_seconds);
        let socket = tokio::time::timeout_at(handshake_deadline, async {
            let mut socket = tokio::net::UnixStream::connect(&call.broker.broker_socket_path)
                .await
                .map_err(|error|native("dependency_io_failed","socket_io",&error,None))?;
            let mut bytes = protocol::codec::encode(&call.broker_request, broker::MAX_CONTROL)
                .map_err(|error|native("request_limit","encode_request",&error,None))?;
            bytes.push(b'\n');
            // Read-only exchange: failure does not mutate or commission an endpoint.
            socket
                .write_all(&bytes)
                .await
                .map_err(|error|native("dependency_io_failed","socket_io",&error,None))?;
            Ok::<_, &str>(socket)
        })
        .await
        .map_err(|error|native("dependency_timeout","socket_deadline",&error,None))??;
        if let Some(input) = &call.read {
            let mut reader = BufReader::new(socket);
            let mut bytes = Vec::new();
            // Attach reply and output may arrive together; preserve buffered output.
            tokio::time::timeout_at(
                handshake_deadline,
                (&mut reader)
                    .take((broker::MAX_RESPONSE + 1) as u64)
                    .read_until(b'\n', &mut bytes),
            )
            .await
            .map_err(|error|native("dependency_timeout","socket_deadline",&error,None))?
            .map_err(|error|native("dependency_io_failed","socket_io",&error,None))?;
            if bytes.len() > broker::MAX_RESPONSE {
                return Err(native("dependency_response_limit","validate_reply",&protocol::validation::Invalid("service reply exceeds byte limit"),Some((&bytes,false,protocol::report::EndedBy::SourceLimit))));
            }
            if bytes.last() != Some(&b'\n') {
                return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof))));
            }
            let response: broker::Response = protocol::codec::decode_detailed(&bytes, broker::MAX_RESPONSE)
                .map_err(|error|native("dependency_response_invalid","validate_reply",&error,Some((&bytes,true,protocol::report::EndedBy::Eof))))?;
            if response.request_id!=call.broker_request.request_id{return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof))));}
            match response.reply {
                broker::Reply::Attached { target_id } if target_id == input.target_id => {}
                broker::Reply::Error { code, effects_uncertain:false } if code == "not_found" => {
                    let mut failure=output::failure("failed","not_found",false);failure["causes"]=json!(response.report_id.into_iter().collect::<Vec<_>>());return Ok(failure);
                }
                _ => return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof)))),
            }
            let read = observe(&mut reader, input, call).await;
            return Ok(output::completed(json!(EndpointResult::Read { read })));
        }
        let mut bytes = Vec::new();
        socket
            .take((broker::MAX_RESPONSE + 2) as u64)
            .read_to_end(&mut bytes)
            .await
            .map_err(|error|native("dependency_io_failed","socket_io",&error,None))?;
        if bytes.len() > broker::MAX_RESPONSE + 1 {
            return Err(native("dependency_response_limit","validate_reply",&protocol::validation::Invalid("service reply exceeds byte limit"),Some((&bytes,false,protocol::report::EndedBy::SourceLimit))));
        }
        if bytes.last() != Some(&b'\n') || bytes[..bytes.len() - 1].contains(&b'\n') {
            return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof))));
        }
        let response: broker::Response = protocol::codec::decode_detailed(&bytes, broker::MAX_RESPONSE + 1)
            .map_err(|error|native("dependency_response_invalid","validate_reply",&error,Some((&bytes,true,protocol::report::EndedBy::Eof))))?;
        if response.request_id!=call.broker_request.request_id{return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof))));}
        let result = match response.reply {
            broker::Reply::CollectionRead { target_id, collection, offset, next_offset, data_base64 } =>
                EndpointResult::CollectionRead { target_id, collection, offset, next_offset, data_base64 },
            broker::Reply::Endpoint { endpoint } => EndpointResult::Endpoint { endpoint },
            broker::Reply::Targets { target_ids } => EndpointResult::Targets { target_ids },
            broker::Reply::Error { code, effects_uncertain:false } if code == "not_found" => {
                let mut failure=output::failure("failed","not_found",false);failure["causes"]=json!(response.report_id.into_iter().collect::<Vec<_>>());return Ok(failure);
            }
            broker::Reply::Error { code, effects_uncertain:false }
                if matches!(&call.broker_request.command, broker::Command::ReadCollection { .. })
                    && matches!(code.as_str(), "collection_disabled" | "collection_changed" | "collection_unavailable" | "invalid_cursor") => {
                let mut failure = output::failure("failed", &code, false);
                failure["causes"] = json!(response.report_id.into_iter().collect::<Vec<_>>());
                return Ok(failure);
            }
            _ => return Err(native("dependency_response_invalid","validate_reply",&protocol::validation::Invalid("service reply framing, correlation or operation does not match request"),Some((&bytes,true,protocol::report::EndedBy::Eof)))),
        };
        call.validate_result(&result)
            .map_err(|error|native("dependency_response_invalid","validate_reply",&error,Some((&bytes,true,protocol::report::EndedBy::Eof))))?;
        Ok(output::completed(json!(result)))
    };
    tokio::pin!(work);
    let wait_ms = match &call.broker_request.command {
        broker::Command::ReadCollection { wait_ms, .. } => *wait_ms,
        _ => 0,
    };
    let deadline = tokio::time::sleep(Duration::from_secs(
        call.broker.timeout_seconds + call.read.as_ref().map_or(0, |r| r.limits.duration_seconds),
    ) + Duration::from_millis(u64::from(wait_ms)));
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    loop {
        // Prefer an available authoritative reply over a simultaneous cancellation.
        let failure = tokio::select! {
            biased;
            result = &mut work => match result { Ok(value) => return finish(value), Err(code) => (if code == "dependency_timeout" { "limit" } else { "failed" }, code) },
            _ = &mut deadline => ("limit",native("dependency_timeout","socket_deadline",&std::io::Error::new(std::io::ErrorKind::TimedOut,"service exchange deadline expired"),None)),
            _ = tick.tick() => {
                if !session::cancelled() { continue; }
                ("cancelled", "cancelled")
            }
        };
        return finish(output::failure(failure.0, failure.1, false));
    }
}

/// Owns one ephemeral consumer connection. Only complete, validated native records
/// are returned; no republishing, replay, correlation inference or endpoint mutation.
async fn observe(reader: &mut BufReader<tokio::net::UnixStream>, input: &ReadInput, call: &Call) -> LiveRead {
    let mut result = LiveRead {
        target_id: input.target_id.clone(),
        records: Vec::new(),
        bytes_read: 0,
        end_reason: ReadEnd::Deadline,
    };
    let mut frame = Vec::new();
    let deadline = tokio::time::sleep(Duration::from_secs(input.limits.duration_seconds));
    tokio::pin!(deadline);
    loop {
        let available = tokio::select! {
            biased;
            _ = &mut deadline => break,
            available = reader.fill_buf() => match available {
                Ok([]) => {
                    result.end_reason = if frame.is_empty() { ReadEnd::Disconnected } else { ReadEnd::MalformedRecord };
                    if !frame.is_empty() {
                        let error=protocol::validation::Invalid("live output ended before the record delimiter");
                        let _=report(call,"decode_live_output",&error,Some((&frame,false,protocol::report::EndedBy::Eof)));
                    }
                    break;
                },
                Ok(bytes) => bytes,
                Err(error) => {let _=report(call,"read_live_output",&error,None);result.end_reason = ReadEnd::TransportError; break; },
            },
        };
        let remaining = input.limits.max_bytes - result.bytes_read;
        let count = available
            .iter()
            .position(|b| *b == b'\n')
            .map_or(available.len(), |n| n + 1)
            .min(remaining);
        frame.extend_from_slice(&available[..count]);
        reader.consume(count);
        result.bytes_read += count;
        if frame.last() == Some(&b'\n') {
            match protocol::codec::decode_detailed::<protocol::output::Record>(
                &frame,
                input.limits.max_bytes,
            ) {
                Ok(record) if record.target_id == input.target_id => result.records.push(record),
                bad => {
                    let error=match bad{Err(error)=>error,Ok(_)=>protocol::codec::DecodeError::Validation(protocol::validation::Invalid("live output target mismatch"))};
                    let _=report(call,"decode_live_output",&error,Some((&frame,true,protocol::report::EndedBy::Eof)));
                    result.end_reason = ReadEnd::MalformedRecord;
                    break;
                }
            }
            frame.clear();
            if result.records.len() == input.limits.max_records {
                result.end_reason = ReadEnd::RecordLimit;
                break;
            }
        }
        if result.bytes_read == input.limits.max_bytes {
            result.end_reason = ReadEnd::ByteLimit;
            break;
        }
    }
    result
}

fn report(call:&Call,phase:&str,error:&(dyn std::error::Error+'static),evidence:Option<(&[u8],bool,protocol::report::EndedBy)>)->Option<String>{
 let context=mrc_reporting::Reporter::new(COMPONENT,env!("CARGO_PKG_VERSION")).context(Some(call.trace_id),call.correlation.clone(),Some("service_exchange".into()));
 let mut facts=mrc_reporting::native_facts(error);facts.extend(json!({"phase":phase,"socket_path":call.broker.broker_socket_path,"service_request_id":call.broker_request.request_id}).as_object().unwrap().clone());
 if let Some(input)=&call.read{facts.insert("target_id".into(),input.target_id.clone().into());}
 let header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"dependency_rpc_failed","Service exchange failed",facts).ok()?;
 let result=if let Some((bytes,complete,ended_by))=evidence{context.bytes(header,protocol::report::Attachment{name:"rejected_reply".into(),source:if phase=="decode_live_output"{"broker.output_record"}else{"service.reply"}.into(),media_type:"application/octet-stream".into(),representation:protocol::report::Representation::ObservedBytes,transformations:None},bytes,complete,ended_by)}else{context.emit(header)};
 result.ok().map(|report|report.id().into())
}
