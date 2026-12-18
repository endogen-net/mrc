use protocol as error_test_wire;
#[path="../../support/reports.rs"]
#[allow(dead_code)] mod error_test;
// Executable protocol tests against a local synthetic SSE provider, never live auth.
use protocol::codec;
use mrc_wire_provider::turn::{StreamData, StreamFrame, TextChannel};
use serde_json::{Value, json};
use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener, process::{Command, Stdio}, sync::mpsc, time::Duration};
const TRACE: &str = "12345678-1234-4234-8234-123456789abc";
fn event(value: Value) -> Vec<u8> { format!("data: {value}\n\n").into_bytes() }
fn answer(text: &str) -> Value {
    json!({"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":text}]})
}
fn terminal(text: &str) -> Value {
    json!({"type":"response.completed","response":{"status":"completed","output":[answer(text)]}})
}
fn delta(channel: &str, text: &str) -> Value {
    match channel {
        "answer" => json!({"type":"response.output_text.delta","output_index":1,"content_index":0,"delta":text}),
        _ => json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":text}),
    }
}
fn server(events: Vec<Value>, gate: Option<mpsc::Receiver<()>>) -> (String, std::thread::JoinHandle<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/responses", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut length = 0;
        loop {
            let mut line = String::new(); reader.read_line(&mut line).unwrap();
            if line == "\r\n" { break; }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("content-length") { length = value.trim().parse().unwrap(); }
        }
        let mut request = vec![0; length]; reader.read_exact(&mut request).unwrap();
        let request: Value = serde_json::from_slice(&request).unwrap();
        let events = events.into_iter().map(event).collect::<Vec<_>>();
        let size: usize = events.iter().map(Vec::len).sum();
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n").unwrap();
        for (index, bytes) in events.iter().enumerate() {
            if index + 1 == events.len() && let Some(gate) = &gate { let _ = gate.recv_timeout(Duration::from_secs(5)); }
            // Deliberately split JSON, framing and multi-byte UTF-8 across chunks.
            for chunk in bytes.chunks(3) {
                if socket.write_all(chunk).is_err() { return request; }
            }
            let _ = socket.flush();
        }
        request
    });
    (url, handle)
}
fn request(url: &str, mode: Option<&str>, summary: &str) -> Value {
    let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"stream-test","operation":"turn",
        "input":{"context":[{"type":"message","message":{"role":"user","content":"synthetic test"}}]},
        "config":{"response_url":url,"credentials":{"access_token":"secret-token","expires_at":9999999999u64},
            "request_timeout_seconds":10,"settings":{"model":"synthetic","instructions":"","reasoning_effort":"low","reasoning_summary":summary,"reasoning_context":"current_turn"}}});
    if let Some(mode) = mode { request["config"]["output_mode"] = json!(mode); }
    request
}
fn start(request: &Value) -> std::process::Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mrc-turn")).arg("invoke")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap(); writeln!(stdin, "{request}").unwrap(); drop(stdin);
    child
}
fn frames(output: &[u8]) -> Vec<StreamFrame> {
    output.split(|b| *b == b'\n').filter(|line| !line.is_empty()).map(|line| {
        let frame: StreamFrame = codec::decode(line, 16*1024*1024).unwrap();
        assert_eq!(frame.0.trace_id.to_string(), TRACE);
        assert_eq!(frame.0.request_id.as_deref(), Some("stream-test"));
        frame
    }).collect()
}
#[test]
fn automatic_compaction_replays_sealed_checkpoint_and_latest_settings_on_the_wire() {
    let cp = json!({"type":"compaction","id":"cp_1","encrypted_content":"SEALED_CHECKPOINT"});
    let update = json!({"type":"configuration_update","reasoning":{"effort":"high"}});
    let call = json!({"type":"function_call","status":"completed","name":"read","call_id":"c1","arguments":"{}"});
    let (url, provider) = server(vec![
        json!({"type":"response.output_item.done","output_index":0,"item":cp}),
        json!({"type":"response.output_item.done","output_index":1,"item":update}),
        json!({"type":"response.output_item.done","output_index":2,"item":call}),
        json!({"type":"response.completed","response":{"status":"completed","output":[]}})
    ], None);
    let mut first = request(&url, None, "none");
    first["config"]["compact_threshold"] = json!(16_384);
    first["input"]["tools"] = json!([{"name":"read","description":"read fixture","parameters":{"type":"object"}}]);
    first["input"]["context"].as_array_mut().unwrap().push(json!({
        "type":"continuation","continuation":mrc_wire_provider::turn::effort_update(&mrc_wire_provider::turn::Effort::High)
    }));
    let out = start(&first).wait_with_output().unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    let sent = provider.join().unwrap();
    assert_eq!(sent["context_management"], json!([{"type":"compaction","compact_threshold":16_384}]));
    assert_eq!(sent["reasoning"]["effort"], "low");
    assert_eq!(sent["input"][1], update);
    let mut product: Value = serde_json::from_slice(&out.stdout).unwrap();
    let replay = product["result"]["turn"]["continuation"].take();
    assert_eq!(replay["output"], json!([cp, update, call]));
    assert!(!product.to_string().contains("SEALED_CHECKPOINT"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SEALED_CHECKPOINT"));

    let (url, provider) = server(vec![terminal("done")], None);
    first["config"]["response_url"] = json!(url);
    first["input"]["context"] = json!([
        {"type":"continuation","continuation":replay},
        {"type":"tool_result","id":"c1","output":{"ok":true}}
    ]);
    let out = start(&first).wait_with_output().unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    let sent = provider.join().unwrap();
    assert_eq!(sent["context_management"], json!([{"type":"compaction","compact_threshold":16_384}]));
    assert_eq!(sent["input"], json!([cp, update, call,
        {"type":"function_call_output","call_id":"c1","output":json!({"ok":true}).to_string()}]));
}

#[test]
fn updates_arrive_before_completion_and_final_answer_does_not_contain_reasoning() {
    let (release, wait) = mpsc::channel();
    let (url, provider) = server(vec![delta("summary", "Public summary"), delta("answer", "Hello 界"), terminal("Hello 界")], Some(wait));
    let mut child = start(&request(&url, Some("stream"), "detailed"));
    let stdout = child.stdout.take().unwrap();
    let (first, received) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut stdout = BufReader::new(stdout); let mut line = Vec::new();
        stdout.read_until(b'\n', &mut line).unwrap(); first.send(line.clone()).unwrap();
        stdout.read_to_end(&mut line).unwrap(); line
    });
    let line = received.recv_timeout(Duration::from_secs(5)).expect("update before terminal event");
    assert!(matches!(frames(&line)[0].0.result, StreamData::Delta(_)));
    assert!(child.try_wait().unwrap().is_none());
    release.send(()).unwrap();
    let output = child.wait_with_output().unwrap(); assert!(output.status.success(), "{:?}", output.stderr);
    assert!(output.stderr.is_empty());
    let frames = frames(&reader.join().unwrap()); assert_eq!(frames.len(), 3);
    for (index, frame) in frames[..2].iter().enumerate() {
        let StreamData::Delta(data) = &frame.0.result else { panic!("expected delta") };
        assert_eq!(data.sequence, index as u64 + 1); assert!(data.timestamp_ms > 0);
        assert_eq!(data.delta.channel, if index == 0 { TextChannel::ReasoningSummary } else { TextChannel::Answer });
    }
    let StreamData::Final(evidence) = &frames[2].0.result else { panic!("expected terminal product") };
    assert!(evidence.result_complete);
    let mrc_wire_provider::turn::ResponseResult::Complete(turn) = evidence.turn.as_ref().unwrap() else { panic!("completed answer") };
    assert_eq!(turn.text, "Hello 界"); assert!(turn.calls.is_empty());
    let sent = provider.join().unwrap(); assert_eq!(sent["reasoning"]["summary"], "detailed");
}
#[test]
fn none_suppresses_summary_and_single_mode_keeps_exactly_one_product() {
    for (mode, summary) in [(Some("stream"), "none"), (None, "concise"), (Some("single"), "detailed")] {
        let (url, provider) = server(vec![delta("summary", "Do not replay"), delta("answer", "Answer"), terminal("Answer")], None);
        let output = start(&request(&url, mode, summary)).wait_with_output().unwrap();
        assert!(output.status.success()); assert!(output.stderr.is_empty());
        let frames = frames(&output.stdout);
        assert_eq!(frames.len(), if mode == Some("stream") { 2 } else { 1 });
        for frame in &frames {
            if let StreamData::Delta(data) = &frame.0.result { assert_eq!(data.delta.channel, TextChannel::Answer); }
        }
        if mode != Some("stream") {
            let _: mrc_wire_provider::turn::Product = codec::decode(&output.stdout, 16*1024*1024).unwrap();
        }
        let sent = provider.join().unwrap();
        assert_eq!(sent["reasoning"]["summary"], if summary == "none" { Value::Null } else { json!(summary) });
    }
}
#[test]
fn failure_or_missing_completion_never_promotes_partial_text_or_arguments() {
    for end in [Some(json!({"type":"response.failed","response":{"status":"failed"}})), None] {
        let mut events = vec![delta("answer", "Partial"), json!({"type":"response.function_call_arguments.delta","delta":"{}"})];
        let reported_failure=end.is_some();
        if let Some(end) = end { events.push(end); }
        let (url, provider) = server(events, None);
        let output = start(&request(&url, Some("stream"), "detailed")).wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(if reported_failure {0}else{1}));
        let frames = frames(&output.stdout); assert_eq!(frames.len(), 2);
        let StreamData::Final(evidence) = &frames[1].0.result else { panic!("terminal evidence") };
        assert!(!evidence.result_complete); assert!(evidence.turn.is_none());
        if reported_failure {let reports=error_test::headers(&output.stderr);assert!(!reports.is_empty());assert!(reports.iter().all(|r|r["disposition"]=="observation"));assert_eq!(evidence.provider_response.as_ref().unwrap()["status"],"failed");}
        else {let error: Value = error_test::terminal(&output.stderr).unwrap(); assert_eq!(error["trace_id"], TRACE);}
        provider.join().unwrap();
    }
}
#[test]
fn malformed_delta_rejects_and_echoed_split_credential_never_reaches_text_updates() {
    let (url, provider) = server(vec![delta("answer", "hello sec"), delta("answer", "ret-token world"), terminal("hello secret-token world")], None);
    let output = start(&request(&url, Some("stream"), "detailed")).wait_with_output().unwrap();
    assert!(output.status.success());
    let mut text = String::new();
    for frame in frames(&output.stdout) {
        if let StreamData::Delta(data) = frame.0.result { text.push_str(&data.delta.text); }
    }
    assert_eq!(text, "hello [credential omitted] world");
    provider.join().unwrap();
    let (url, provider) = server(vec![json!({"type":"response.output_text.delta","delta":"missing index"}), terminal("Answer")], None);
    let output = start(&request(&url, Some("stream"), "detailed")).wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(error_test::terminal(&output.stderr).unwrap()["code"], "provider_event_invalid");
    assert!(matches!(&frames(&output.stdout)[0].0.result, StreamData::Final(e) if !e.result_complete));
    provider.join().unwrap();
}

#[test]
fn cancellation_after_delta_keeps_text_provisional() {
    let (release, wait) = mpsc::channel();
    let (url, provider) = server(vec![delta("answer", "Partial"), terminal("Must not complete")], Some(wait));
    let mut child = start(&request(&url, Some("stream"), "detailed"));
    let stdout = child.stdout.take().unwrap();
    let (first, received) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut stdout = BufReader::new(stdout); let mut line = Vec::new();
        stdout.read_until(b'\n', &mut line).unwrap(); first.send(()).unwrap();
        stdout.read_to_end(&mut line).unwrap(); line
    });
    received.recv_timeout(Duration::from_secs(5)).unwrap();
    // SAFETY: the PID belongs to this test's still-owned child.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let output = child.wait_with_output().unwrap(); assert_eq!(output.status.code(), Some(1));
    let frames = frames(&reader.join().unwrap()); assert_eq!(frames.len(), 2);
    assert!(matches!(&frames[1].0.result, StreamData::Final(e) if !e.result_complete && e.turn.is_none()));
    let error: Value = error_test::terminal(&output.stderr).unwrap();
    assert_eq!(error["code"], "cancelled"); assert_eq!(error["settlement"], "uncertain");
    release.send(()).unwrap(); provider.join().unwrap();
}

#[test]
fn broken_stdout_is_a_delivery_failure_not_success() {
    let (url, provider) = server(vec![delta("answer", "Partial"), terminal("Answer")], None);
    let mut child = start(&request(&url, Some("stream"), "detailed"));
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap(); assert_eq!(output.status.code(), Some(3));
    let error: Value = error_test::terminal(&output.stderr).unwrap();
    assert_eq!(error["code"], "output_delivery_failed");
    provider.join().unwrap();
}

fn reasoning(parts: &[&str]) -> Value {
    json!({"type":"reasoning","id":"rs_synthetic","summary":parts.iter()
        .map(|text| json!({"type":"summary_text","text":text})).collect::<Vec<_>>(),
        "encrypted_content":"PRIVATE_ENCRYPTED"})
}
fn summary_text(frames: &[StreamFrame]) -> String {
    frames.iter().filter_map(|frame| match &frame.0.result {
        StreamData::Delta(data) if data.delta.channel == TextChannel::ReasoningSummary => Some(data.delta.text.as_str()),
        _ => None,
    }).collect()
}
fn assert_answer(frames: &[StreamFrame], expected: &str) {
    let StreamData::Final(evidence) = &frames.last().unwrap().0.result else { panic!("terminal product") };
    assert!(evidence.result_complete);
    let mrc_wire_provider::turn::ResponseResult::Complete(turn) = evidence.turn.as_ref().unwrap() else { panic!("completed answer") };
    assert_eq!(turn.text, expected);
}

#[test]
fn summary_completion_surfaces_recover_text_without_replaying_snapshots() {
    let full = "**Heading**\n\nProvider supplied body 界";
    for source in ["text", "part", "item", "response"] {
        for prefix in ["", "**Heading**", full] {
            let item = reasoning(&[full]);
            let mut events = Vec::new();
            if !prefix.is_empty() { events.push(delta("summary", prefix)); }
            if source == "text" {
                events.push(json!({"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":full}));
            }
            if matches!(source, "text" | "part") {
                events.push(json!({"type":"response.reasoning_summary_part.done","output_index":0,"summary_index":0,"part":{"type":"summary_text","text":full}}));
            }
            if source != "response" {
                events.push(json!({"type":"response.output_item.done","output_index":0,"item":item}));
                events.push(json!({"type":"response.output_item.done","output_index":1,"item":answer("Answer")}));
            }
            events.push(json!({"type":"response.completed","response":{"status":"completed","output":[item,answer("Answer")]}}));
            let (url, provider) = server(events, None);
            let output = start(&request(&url, Some("stream"), "detailed")).wait_with_output().unwrap();
            assert!(output.status.success(), "{source}: {:?}", output.stderr);
            assert!(output.stderr.is_empty());
            let frames = frames(&output.stdout);
            assert_eq!(summary_text(&frames), full, "{source}, prefix={prefix:?}");
            assert_answer(&frames, "Answer");
            provider.join().unwrap();
        }
    }
}

#[test]
fn completed_summary_parts_keep_indices_and_empty_terminal_snapshot_does_not_replay() {
    let mut first = delta("summary", "First"); first["summary_index"] = json!(1);
    let (url, provider) = server(vec![first,
        json!({"type":"response.output_item.done","output_index":0,"item":reasoning(&["Zero", "First body"])}),
        json!({"type":"response.output_item.done","output_index":1,"item":answer("Answer")}),
        json!({"type":"response.completed","response":{"status":"completed","output":[]}}),
    ], None);
    let output = start(&request(&url, Some("stream"), "concise")).wait_with_output().unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let frames = frames(&output.stdout);
    let mut parts = std::collections::BTreeMap::<(u64, u64), String>::new();
    for frame in &frames {
        if let StreamData::Delta(data) = &frame.0.result {
            assert_eq!(data.delta.channel, TextChannel::ReasoningSummary);
            parts.entry((data.delta.output_index, data.delta.part_index)).or_default().push_str(&data.delta.text);
        }
    }
    assert_eq!(parts[&(0, 0)], "Zero"); assert_eq!(parts[&(0, 1)], "First body");
    assert_answer(&frames, "Answer");
    provider.join().unwrap();
}

#[test]
fn completion_reconciliation_uses_existing_redaction_and_summary_none_policy() {
    for summary in ["detailed", "none"] {
        let full = "Heading secret-token body";
        let (url, provider) = server(vec![delta("summary", "Heading sec"),
            json!({"type":"response.reasoning_text.delta","output_index":0,"content_index":0,"delta":"PRIVATE_REASONING"}),
            json!({"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":full}),
            json!({"type":"response.reasoning_summary_part.done","output_index":0,"summary_index":0,"part":{"type":"summary_text","text":full}}),
            json!({"type":"response.completed","response":{"status":"completed","output":[reasoning(&[full]),answer("Answer")]}}),
        ], None);
        let output = start(&request(&url, Some("stream"), summary)).wait_with_output().unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        let frames = frames(&output.stdout);
        assert_eq!(summary_text(&frames), if summary == "none" { "" } else { "Heading [credential omitted] body" });
        assert_answer(&frames, "Answer");
        for frame in &frames {
            if let StreamData::Delta(data) = &frame.0.result {
                assert!(!data.delta.text.contains("PRIVATE_REASONING"));
                assert!(!data.delta.text.contains("PRIVATE_ENCRYPTED"));
            }
        }
        assert!(!String::from_utf8_lossy(&output.stdout).contains("secret-token"));
        provider.join().unwrap();
    }
}

#[test]
fn conflicting_summary_snapshot_never_fabricates_or_authorizes_an_answer() {
    let (url, provider) = server(vec![delta("summary", "Already emitted"),
        json!({"type":"response.completed","response":{"status":"completed","output":[reasoning(&["Different"]),answer("Not authorized")]}}),
    ], None);
    let output = start(&request(&url, Some("stream"), "detailed")).wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let frames = frames(&output.stdout);
    assert_eq!(summary_text(&frames), "Already emitted");
    assert!(matches!(&frames.last().unwrap().0.result, StreamData::Final(e) if !e.result_complete && e.turn.is_none()));
    assert_eq!(error_test::terminal(&output.stderr).unwrap()["code"], "provider_conflicting_output");
    let StreamData::Final(evidence) = &frames.last().unwrap().0.result else { panic!("terminal evidence") };
    assert_eq!(evidence.provider_response.as_ref().unwrap()["output"][0]["summary"][0]["text"], "Different");
    provider.join().unwrap();
}
