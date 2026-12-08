//! Opt-in pipe facts; transport and bounded best-effort delivery remain Output-owned.
use base64::{Engine, engine::general_purpose::STANDARD};
use mrc_discovery_protocol::{
    TraceId,
    interfaces::tool_exec::{Encoding, PipeStream, ShellOutput, ShellOutputMode},
    output::{Kind, Target},
};
use std::sync::Arc;

const INITIAL_PORTIONS: usize = 3;
const TAIL_PORTIONS: usize = 3;
const PORTION_BYTES: usize = 1024;
const SAMPLE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

pub struct Publisher {
    output: crate::publication::Publisher,
    request_id: String,
    mode: ShellOutputMode,
    #[cfg(test)]
    emitted: std::sync::Mutex<Vec<serde_json::Value>>,
}
impl Publisher {
    pub fn selected(
        targets: &[Target],
        trace: TraceId,
        instance: &str,
        request_id: &str,
    ) -> Option<Arc<Self>> {
        Self::selected_with_mode(targets, trace, instance, request_id, ShellOutputMode::Sampled)
    }
    pub fn selected_with_mode(targets: &[Target], trace: TraceId, instance: &str, request_id: &str, mode: ShellOutputMode) -> Option<Arc<Self>> {
        let targets: Vec<_> = targets
            .iter()
            .filter(|t| t.selects_surface("mrc-tool-exec", Kind::Data, "shell.output"))
            .cloned()
            .collect();
        if targets.is_empty() {
            return None;
        }
        Some(Arc::new(Self {
            output: crate::publication::Publisher::new(&targets, trace, "mrc-tool-exec", instance),
            request_id: request_id.into(),
            mode,
            #[cfg(test)]
            emitted: Default::default(),
        }))
    }
    fn emit(&self, event: ShellOutput) {
        #[cfg(test)]
        self.emitted.lock().unwrap().push(serde_json::to_value(&event).unwrap());
        self.output.emit_surface(Kind::Data, "shell.output", &event);
    }
}
pub(crate) struct Pipe {
    publisher: Arc<Publisher>,
    stream: PipeStream,
    pending: Vec<u8>,
    offset: u64,
    initial: usize,
    tail: std::collections::VecDeque<(u64, Vec<u8>)>,
    omitted: Option<(u64, u64, u64)>,
    last_sample: std::time::Instant,
}
impl Pipe {
    pub fn new(publisher: Arc<Publisher>, stream: PipeStream) -> Self {
        Self {
            publisher,
            stream,
            pending: Vec::new(),
            offset: 0,
            initial: 0,
            tail: Default::default(),
            omitted: None,
            last_sample: std::time::Instant::now(),
        }
    }
    pub fn push(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        if self.publisher.mode == ShellOutputMode::Full {
            let n = match std::str::from_utf8(&self.pending) {
                Ok(_) => self.pending.len(),
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => self.pending.len(),
            };
            self.emit(n);
            return;
        }
        // Line samples are capped at 1024 bytes, including newline-free output.
        loop {
            let cap = self.pending.len().min(PORTION_BYTES);
            let mut n = self.pending[..cap].iter().position(|b| *b == b'\n').map(|n| n + 1)
                .unwrap_or(if cap == PORTION_BYTES { cap } else { 0 });
            if n == 0 { break; }
            if let Err(e) = std::str::from_utf8(&self.pending[..n]) {
                if e.error_len().is_none() && e.valid_up_to() > 0 { n = e.valid_up_to(); }
            }
            self.sample(n);
        }
    }
    fn sample(&mut self, n: usize) {
        let bytes: Vec<_> = self.pending.drain(..n).collect();
        let offset = self.offset;
        self.offset += n as u64;
        if self.initial < INITIAL_PORTIONS {
            self.initial += 1;
            self.chunk(offset, &bytes);
            return;
        }
        self.tail.push_back((offset, bytes));
        if self.tail.len() > TAIL_PORTIONS {
            self.omit_oldest();
        }
        if self.last_sample.elapsed() >= SAMPLE_INTERVAL {
            while self.tail.len() > 1 {
                self.omit_oldest();
            }
            self.flush_tail();
            self.last_sample = std::time::Instant::now();
        }
    }
    fn omit_oldest(&mut self) {
        let (offset, bytes) = self.tail.pop_front().expect("nonempty sample tail");
        let omitted = self.omitted.get_or_insert((offset, 0, 0));
        omitted.1 += bytes.len() as u64;
        omitted.2 += bytes.iter().filter(|b| **b == b'\n').count() as u64;
    }
    fn flush_tail(&mut self) {
        if let Some((offset, bytes, lines)) = self.omitted.take() {
            self.publisher.emit(ShellOutput::Omitted { request_id: self.publisher.request_id.clone(), stream: self.stream, offset, bytes, lines });
        }
        // The tail is contiguous. Publish it as one portion, avoiding a burst of
        // tiny events into the existing bounded best-effort Output queue.
        if let Some((offset, mut bytes)) = self.tail.pop_front() {
            for (_, portion) in self.tail.drain(..) { bytes.extend_from_slice(&portion); }
            self.chunk(offset, &bytes);
        }
    }
    fn emit(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        let bytes: Vec<_> = self.pending.drain(..n).collect();
        self.chunk(self.offset, &bytes);
        self.offset += n as u64;
    }
    fn chunk(&self, offset: u64, bytes: &[u8]) {
        let (encoding, data) = match std::str::from_utf8(bytes) {
            Ok(text) => (Encoding::Utf8, text.to_owned()),
            Err(_) => (Encoding::Base64, STANDARD.encode(bytes)),
        };
        self.publisher.emit(ShellOutput::Chunk {
            request_id: self.publisher.request_id.clone(),
            stream: self.stream,
            offset,
            encoding,
            data,
        });

    }
    pub fn finish(&mut self, eof: bool) {
        if self.publisher.mode == ShellOutputMode::Full { self.emit(self.pending.len()); }
        else {
            if !self.pending.is_empty() { self.sample(self.pending.len()); }
            self.flush_tail();
        }
        self.publisher.emit(ShellOutput::End {
            request_id: self.publisher.request_id.clone(),
            stream: self.stream,
            bytes_observed: self.offset,
            eof,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        os::unix::net::UnixListener,
        time::Duration,
    };
    fn target(path: &std::path::Path, surface: &str) -> Target {
        serde_json::from_value(serde_json::json!({"id":"test","socket_path":path,"select":{"kinds":["data"],"surfaces":[surface]}})).unwrap()
    }
    fn sampled_events(feed: impl FnOnce(&mut Pipe)) -> Vec<serde_json::Value> {
        let d = tempfile::tempdir().unwrap();
        let socket = d.path().join("out");
        let listener = UnixListener::bind(&socket).unwrap();
        let trace = "12345678-1234-4234-8234-123456789abc".parse().unwrap();
        let publisher = Publisher::selected(&[target(&socket, "shell.output")], trace, "test", "call").unwrap();
        let mut pipe = Pipe::new(publisher.clone(), PipeStream::Stdout);
        feed(&mut pipe);
        pipe.finish(true);
        // Inspect the emitted domain facts independently of best-effort transport
        // delivery. Socket acceptance tests cover the real transport separately.
        let events = publisher.emitted.lock().unwrap().clone();
        drop(pipe);
        drop(publisher);
        drop(listener);
        events
    }

    #[test]
    fn sampled_burst_keeps_head_tail_and_accounts_for_every_byte() {
        let data: String = (0..100).map(|n| format!("line {n}\n")).collect();
        let events = sampled_events(|pipe| pipe.push(data.as_bytes()));
        let chunks: Vec<_> = events.iter().filter(|e| e["event"] == "chunk").collect();
        assert_eq!(chunks.len(), 4);
        assert_eq!(chunks[0]["data"], "line 0\n");
        assert_eq!(chunks[3]["data"], "line 97\nline 98\nline 99\n");
        let omitted = events.iter().find(|e| e["event"] == "omitted").unwrap();
        assert_eq!(omitted["lines"], 94);
        let mut offset = 0;
        for event in &events {
            match event["event"].as_str().unwrap() {
                "chunk" => { assert_eq!(event["offset"], offset); offset += event["data"].as_str().unwrap().len() as u64; }
                "omitted" => { assert_eq!(event["offset"], offset); offset += event["bytes"].as_u64().unwrap(); }
                "end" => { assert_eq!(event["bytes_observed"], offset); assert_eq!(offset, data.len() as u64); }
                _ => panic!("unexpected event"),
            }
        }
    }
    #[test]
    fn sampled_periodic_recent_line_is_emitted_before_finish() {
        let events = sampled_events(|pipe| {
            pipe.push(b"one\ntwo\nthree\nfour\nfive\n");
            pipe.last_sample = std::time::Instant::now() - Duration::from_secs(3);
            pipe.push(b"six\n");
            assert!(pipe.tail.is_empty());
            assert!(pipe.omitted.is_none());
            pipe.push(b"seven\neight\n");
        });
        assert!(events.iter().any(|e| e["event"] == "chunk" && e["data"] == "six\n"));
        assert!(events.iter().any(|e| e["event"] == "omitted" && e["lines"] == 2));
    }
    #[test]
    fn sampled_newline_free_output_has_bounded_buffers_and_preserves_unicode() {
        let data = "界".repeat(10000);
        let events = sampled_events(|pipe| {
            for bytes in data.as_bytes().chunks(7) {
                pipe.push(bytes);
                assert!(pipe.pending.len() < 1024);
                assert!(pipe.tail.len() <= 3);
                assert!(pipe.tail.iter().all(|(_, bytes)| bytes.len() <= 1024));
            }
        });
        assert!(events.iter().filter(|e| e["event"] == "chunk").all(|e| e["encoding"] == "utf-8"));
        assert_eq!(events.last().unwrap()["bytes_observed"], data.len());
        assert!(events.iter().any(|e| e["event"] == "omitted" && e["lines"] == 0));
    }
    #[test]
    fn sampled_short_binary_is_lossless() {
        let events = sampled_events(|pipe| pipe.push(&[255, 0, 10]));
        assert_eq!(events[0]["encoding"], "base64");
        assert_eq!(STANDARD.decode(events[0]["data"].as_str().unwrap()).unwrap(), vec![255, 0, 10]);
        assert_eq!(events.len(), 2);
    }
    #[test]
    fn unselected_does_not_create_a_publisher_or_connect() {
        let d = tempfile::tempdir().unwrap();
        let socket = d.path().join("out");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let trace = "12345678-1234-4234-8234-123456789abc".parse().unwrap();
        assert!(
            Publisher::selected(&[target(&socket, "shell.execution")], trace, "test", "call")
                .is_none()
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
    #[test]
    fn split_unicode_and_binary_keep_exact_pipe_offsets() {
        let d = tempfile::tempdir().unwrap();
        let socket = d.path().join("out");
        let listener = UnixListener::bind(&socket).unwrap();
        let trace = "12345678-1234-4234-8234-123456789abc".parse().unwrap();
        let publisher =
            Publisher::selected_with_mode(&[target(&socket, "shell.output")], trace, "test", "call", ShellOutputMode::Full).unwrap();
        let mut pipe = Pipe::new(publisher, PipeStream::Stdout);
        pipe.push(&[0xe7]);
        pipe.push(&[0x95, 0x8c]);
        pipe.push(&[0xff]);
        pipe.finish(true);
        drop(pipe);
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let events: Vec<serde_json::Value> = BufReader::new(socket)
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(&l.unwrap()).unwrap()["values"][""]
                    .clone()
            })
            .collect();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["data"], "界");
        assert_eq!(events[0]["encoding"], "utf-8");
        assert_eq!(events[0]["offset"], 0);
        assert_eq!(events[1]["encoding"], "base64");
        assert_eq!(events[1]["offset"], 3);
        assert_eq!(events[2]["bytes_observed"], 4);
        assert_eq!(events[2]["eof"], true);
    }
}
