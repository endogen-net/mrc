//! Presentation only: selected pipe portions are not Error reports or model messages.
use super::{Entry, Fields};
use protocol::{
    interfaces::tool_exec::{Encoding, PipeStream, ShellOutput},
    output::Record,
};
#[derive(Default)]
pub(super) struct View {
    identity: Option<(String, String, String)>,
    offsets: [u64; 2],
    commands: std::collections::VecDeque<((String, String, String), String)>,
}
impl View {
    // Presentation cache only: bounded command previews, never execution state.
    pub fn component(&mut self, record: &Record) -> String {
        let fallback = super::diagnostic_component(record);
        if record.component != "mrc-tool-exec"
            || !matches!(record.surface.as_str(), "shell.execution" | "shell.output") {
            return fallback;
        }
        let Some(value) = record.values.get("") else { return fallback; };
        let Some(request) = value["request_id"].as_str() else { return fallback; };
        let key = (record.trace_id.to_string(), record.instance_id.clone(), request.to_owned());
        if value["event"] == "launch_attempted" {
            if let Some(command) = value["command"].as_str() {
                let mut preview = String::new();
                for word in command.split_whitespace() {
                    if !preview.is_empty() { preview.push(' '); }
                    for ch in word.chars() {
                        if preview.chars().count() >= 240 { break; }
                        preview.push(ch);
                    }
                    if preview.chars().count() >= 240 { preview.push('…'); break; }
                }
                self.commands.retain(|(identity, _)| identity != &key);
                if self.commands.len() == 64 { self.commands.pop_front(); }
                self.commands.push_back((key.clone(), preview));
            }
        }
        let heading = self.commands.iter().find(|(identity, _)| identity == &key)
            .map(|(_, command)| format!("mrc-tool-exec · {command}"))
            .unwrap_or(fallback);
        if matches!(value["event"].as_str(), Some("completed" | "launch_failed")) {
            self.commands.retain(|(identity, _)| identity != &key);
        }
        heading
    }
    pub fn record(&mut self, record: &Record, value: &serde_json::Value) -> Vec<Entry> {
        let Ok(event) = serde_json::from_value::<ShellOutput>(value.clone()) else {
            return vec![];
        };
        let (request, stream) = match &event {
            ShellOutput::Chunk {
                request_id, stream, ..
            }
            | ShellOutput::Omitted { request_id, stream, .. }
            | ShellOutput::End {
                request_id, stream, ..
            } => (request_id, *stream),
        };
        let identity = (
            record.trace_id.to_string(),
            record.instance_id.clone(),
            request.clone(),
        );
        if self.identity.as_ref() != Some(&identity) {
            self.identity = Some(identity);
            self.offsets = [0; 2];
        }
        let (index, label) = match stream {
            PipeStream::Stdout => (0, "stdout"),
            PipeStream::Stderr => (1, "stderr"),
        };
        let mut rows = vec![];
        let mut gap = |offset: u64| {
            if offset != self.offsets[index] {
                rows.push(Entry::Status(Fields::from(format!(
                    "Shell {label} · display discontinuity · expected byte {}, received {offset}",
                    self.offsets[index]
                ))));
            }
        };
        match event {
            ShellOutput::Chunk {
                offset,
                encoding,
                data,
                ..
            } => {
                use base64::Engine;
                let (text, len) = match encoding {
                    Encoding::Utf8 => (data.clone(), data.len()),
                    Encoding::Base64 => {
                        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&data)
                        else {
                            return vec![];
                        };
                        (format!("[{} binary bytes]", bytes.len()), bytes.len())
                    }
                };
                gap(offset);
                self.offsets[index] = offset.saturating_add(len as u64);
                // Shared diagnostics renderer owns sanitation, wrapping, and prompt restoration.
                rows.push(Entry::Status(
                    // The labelled renderer supplies the row terminator. Do not add an
                    // empty row for the command's own final newline.
                    Fields::from(format!("{label}: ")).value(text.strip_suffix('\n').unwrap_or(&text)),
                ));
            }
            ShellOutput::Omitted { offset, bytes, lines, .. } => {
                gap(offset);
                self.offsets[index] = offset.saturating_add(bytes);
                rows.push(Entry::Status(Fields::from(format!("{label}: … {lines} newline(s), {bytes} bytes omitted from live diagnostics"))));
            }
            ShellOutput::End {
                bytes_observed,
                eof,
                ..
            } => {
                gap(bytes_observed);
                self.offsets[index] = bytes_observed;
                if !eof {
                    rows.push(Entry::Status(Fields::from(format!(
                        "Shell {label} · pipe EOF unconfirmed"
                    ))));
                }
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record() -> Record {
        serde_json::from_value(serde_json::json!({"protocol":"mrc-output","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","timestamp_ms":0,"target_id":"t","component":"mrc-tool-exec","instance_id":"i","kind":"data","surface":"shell.output","values":{}})).unwrap()
    }
    #[test]
    fn intentional_omissions_are_not_transport_discontinuities() {
        let mut view = View::default();
        let events = [
            serde_json::json!({"event":"omitted","request_id":"r","stream":"stdout","offset":0,"bytes":42,"lines":4}),
            serde_json::json!({"event":"chunk","request_id":"r","stream":"stdout","offset":42,"encoding":"utf-8","data":"latest\n"}),
            serde_json::json!({"event":"end","request_id":"r","stream":"stdout","bytes_observed":49,"eof":true}),
        ];
        let rows: Vec<_> = events.iter().flat_map(|e| view.record(&record(),e)).collect();
        assert_eq!(rows.len(), 2);
    }
    #[test]
    fn command_preview_follows_identity_not_interleaved_output() {
        let mut view = View::default();
        let mut r = record();
        let event = |event: &str, request: &str, command: &str| serde_json::json!({"event":event,"request_id":request,"command":command});
        r.values.insert("".into(), event("launch_attempted", "a", "printf 'hello'\n; sleep 1"));
        assert_eq!(view.component(&r), "mrc-tool-exec · printf 'hello' ; sleep 1");
        r.values.insert("".into(), event("launch_attempted", "b", "other"));
        view.component(&r);
        r.surface = "shell.output".into();
        r.values.insert("".into(), event("chunk", "a", ""));
        assert!(view.component(&r).contains("printf 'hello'"));
        r.values.insert("".into(), event("chunk", "unknown", ""));
        assert_eq!(view.component(&r), "mrc-tool-exec");
        r.surface = "shell.execution".into();
        r.values.insert("".into(), event("launch_attempted", "long", &"x".repeat(10000)));
        assert!(view.component(&r).chars().count() < 270);
    }

    #[test]
    fn actual_content_has_no_synthetic_blank_row() {
        let mut view = View::default();
        let event = serde_json::json!({"event":"chunk","request_id":"r","stream":"stderr","offset":0,"encoding":"utf-8","data":"compiler warning 界\n"});
        let rows = view.record(&record(), &event);
        let [Entry::Status(fields)] = rows.as_slice() else { panic!("missing output"); };
        assert_eq!(fields.plain(), "stderr: compiler warning 界");
        let rendered = fields.render("[tool-exec]", &Default::default(), 11, 80).plain();
        assert!(rendered.contains("compiler warning 界"));
        assert!(!rendered.contains("\n\n"));
    }

    #[test]
    fn output_and_missing_ranges_are_diagnostics_not_errors() {
        let r = record();
        let mut view = View::default();
        let chunk = |offset, data| serde_json::json!({"event":"chunk","request_id":"r","stream":"stdout","offset":offset,"encoding":"utf-8","data":data});
        let rows = view.record(&r, &chunk(0, "hello 界\n"));
        assert!(matches!(&rows[..],[Entry::Status(f)] if f.plain().contains("hello 界")));
        let rows = view.record(&r, &chunk(20, "later"));
        assert_eq!(rows.len(), 2);
        assert!(matches!(&rows[0],Entry::Status(f) if f.plain().contains("display discontinuity")));
        let rows=view.record(&r,&serde_json::json!({"event":"end","request_id":"r","stream":"stdout","bytes_observed":30,"eof":false}));
        assert_eq!(rows.len(), 2);
    }
}
