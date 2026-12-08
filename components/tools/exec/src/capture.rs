//! Pipe-byte owner: bounded wire excerpts, optional exact raw files, honest completeness.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncRead, AsyncReadExt};

pub struct Retention {
    file: File,
    path: PathBuf,
    written: u64,
    error: Option<String>,
}
impl Retention {
    fn create(path: PathBuf) -> std::io::Result<Self> {
        Ok(Self {
            file: std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?,
            path,
            written: 0,
            error: None,
        })
    }
    fn write(&mut self, mut bytes: &[u8]) -> std::io::Result<()> {
        while !bytes.is_empty() {
            match self.file.write(bytes) {
                Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.written += n as u64;
                    bytes = &bytes[n..];
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
pub fn destinations(
    directory: Option<&Path>,
) -> Result<(Option<Retention>, Option<Retention>), (Vec<PathBuf>,std::io::Error)> {
    let Some(directory) = directory else {
        return Ok((None, None));
    };
    // No truncation/overwrite of existing user evidence, and no alternate destination.
    let [stdout, stderr] = crate::contract::capture_paths(directory);
    let out = Retention::create(stdout.clone()).map_err(|error| (Vec::new(),error))?;
    let err = Retention::create(stderr).map_err(|error| (vec![stdout],error))?;
    Ok((Some(out), Some(err)))
}
// State is never replaced when a drain is interrupted.
pub struct Capture<R> {
    pub(crate) live:Option<crate::live_output::Pipe>,
    context:mrc_reporting::Context,
    reader: R,
    bytes: Vec<u8>,
    limit: usize,
    observed: u64,
    eof: bool,
    read_error: Option<String>,
    retention: Option<Retention>,
}
impl<R: AsyncRead + Unpin> Capture<R> {
    pub fn new(reader: R, limit: usize, retention: Option<Retention>,context:mrc_reporting::Context) -> Self {
        Self {
            live:None,
            context,
            reader,
            bytes: vec![],
            limit,
            observed: 0,
            eof: false,
            read_error: None,
            retention,
        }
    }
    pub fn finish_live(&mut self) { if let Some(live)=&mut self.live { live.finish(self.eof); } }
    pub fn write_failed(&self) -> bool {
        self.retention.as_ref().is_some_and(|r| r.error.is_some())
    }
    pub async fn drain(&mut self) -> std::io::Result<()> {
        let mut buf = [0; 8192];
        while !self.eof {
            if self.read_error.is_some() {
                return Err(std::io::Error::other("capture read failed"));
            }
            let n = match self.reader.read(&mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    let mut facts=mrc_reporting::io_facts(&e);facts.insert("phase".into(),serde_json::json!("read_command_pipe"));facts.insert("bytes_observed".into(),serde_json::json!(self.observed));let _=self.context.error("command_pipe_failed","External command pipe read failed",facts,None,false);
                    self.read_error = Some(e.to_string());
                    return Err(e);
                }
            };
            if n == 0 {
                self.eof = true;
                break;
            }
            if let Some(live)=&mut self.live { live.push(&buf[..n]); }
            self.observed += n as u64;
            let keep = n.min(self.limit.saturating_sub(self.bytes.len()));
            self.bytes.extend_from_slice(&buf[..keep]);
            if let Some(r) = &mut self.retention
                && r.error.is_none()
                && let Err(e) = r.write(&buf[..n])
            {
                let mut facts=mrc_reporting::io_facts(&e);facts.extend(serde_json::json!({"phase":"write_command_capture","path":r.path,"bytes_written":r.written,"bytes_observed":self.observed}).as_object().unwrap().clone());let _=self.context.error("command_capture_failed","Required command capture write failed",facts,None,false);
                r.error = Some(e.to_string());
                // Trigger command cleanup; a resumed drain keeps reading but never
                // pretends subsequent bytes were recorded after a failed write.
                return Err(e);
            }
        }
        Ok(())
    }
    pub fn observation(&self) -> Value {
        use mrc_discovery_protocol::interfaces::tool_exec::{Stream,Excerpt,Retained,Encoding};
        let (encoding,data)=match std::str::from_utf8(&self.bytes) {
            Ok(text)=>(Encoding::Utf8,text.to_owned()),
            Err(_)=>(Encoding::Base64,STANDARD.encode(&self.bytes)),
        };
        serde_json::to_value(Stream {
            excerpt:Excerpt {encoding,data,truncated:self.observed>self.bytes.len() as u64},
            bytes_observed:self.observed,eof:self.eof,read_error:self.read_error.clone(),
            retained:self.retention.as_ref().map(|r|Retained {path:r.path.clone(),encoding:"raw".into(),bytes_written:r.written,write_error:r.error.clone(),complete:self.eof && self.read_error.is_none() && r.error.is_none() && r.written==self.observed}),
        }).expect("owned stream shape")
    }
}
/// On failure, one broken pipe must not prevent consuming the other's evidence.
pub async fn drain_remaining<A: AsyncRead + Unpin, B: AsyncRead + Unpin>(
    stdout: &mut Capture<A>,
    stderr: &mut Capture<B>,
) -> std::io::Result<()> {
    let (out, err) = tokio::join!(stdout.drain(), stderr.drain());
    out.and(err)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use std::{
        io,
        pin::Pin,
        task::{Context, Poll},
    };
    use tokio::io::{AsyncWriteExt, ReadBuf};
    #[tokio::test]
    async fn interrupted_drain_preserves_exact_file_and_bounded_prefix() {
        let d = tempfile::tempdir().unwrap();
        let (out, _) = destinations(Some(d.path())).unwrap();
        let (mut writer, reader) = tokio::io::duplex(16);
        let mut capture = Capture::new(reader, 3, out,mrc_reporting::Reporter::with_writer("mrc-tool-exec","test",std::io::sink()).context(None,None,None));
        writer.write_all(b"123\xff5").await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(1), capture.drain())
                .await
                .is_err()
        );
        assert_eq!(capture.bytes, b"123");
        writer.write_all(b"67").await.unwrap();
        drop(writer);
        capture.drain().await.unwrap();
        assert_eq!(
            std::fs::read(d.path().join("stdout.bin")).unwrap(),
            b"123\xff567"
        );
        let o = capture.observation();
        assert_eq!(o["retained"]["complete"], true);
        assert_eq!(o["excerpt"]["truncated"], true);
    }
    #[tokio::test]
    async fn excerpts_use_text_exactly_when_the_captured_prefix_is_utf8() {
        let unicode="Tests passed. 日本語 🦀\n".as_bytes();
        for (bytes,limit,encoding) in [
            (b"".as_slice(), 10, "utf-8"),
            (b"ordinary output\n".as_slice(), 100, "utf-8"),
            (unicode, 100, "utf-8"),
            (b"\0\x01\t\r\n\"\\".as_slice(), 100, "utf-8"),
            (b"text\xff".as_slice(), 100, "base64"),
            (unicode, unicode.len()-3, "base64"),
            (b"text\xff".as_slice(), 4, "utf-8"),
        ] {
            let mut capture=Capture::new(bytes,limit,None,
                mrc_reporting::Reporter::with_writer("mrc-tool-exec","test",std::io::sink()).context(None,None,None));
            capture.drain().await.unwrap();
            let result=capture.observation();
            let excerpt=&result["excerpt"];
            assert_eq!(excerpt["encoding"],encoding,"{bytes:?}/{limit}");
            let data=excerpt["data"].as_str().unwrap();
            let decoded=if encoding=="utf-8" {data.as_bytes().to_vec()} else {STANDARD.decode(data).unwrap()};
            assert_eq!(decoded,&bytes[..bytes.len().min(limit)]);
            assert_eq!(result["bytes_observed"],bytes.len());
            assert_eq!(excerpt["truncated"],bytes.len()>limit);
            assert_eq!(result["eof"],true);
            assert!(result["retained"].is_null());
        }
    }
    struct BrokenReader(bool);
    impl AsyncRead for BrokenReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if self.0 {
                return Poll::Ready(Err(io::Error::other("fixture read failure")));
            }
            self.0 = true;
            buf.put_slice(b"partial\xff");
            Poll::Ready(Ok(()))
        }
    }
    #[tokio::test]
    async fn read_failure_retains_partial_bytes_and_cannot_become_eof() {
        let d = tempfile::tempdir().unwrap();
        let (out, _) = destinations(Some(d.path())).unwrap();
        let mut c = Capture::new(BrokenReader(false), 100, out,mrc_reporting::Reporter::with_writer("mrc-tool-exec","test",std::io::sink()).context(None,None,None));
        assert!(c.drain().await.is_err());
        assert!(c.drain().await.is_err());
        assert_eq!(
            std::fs::read(d.path().join("stdout.bin")).unwrap(),
            b"partial\xff"
        );
        assert_eq!(c.observation()["retained"]["complete"], false);
        assert!(!c.eof);
    }
    #[tokio::test]
    async fn failed_file_write_is_partial_not_retried_and_drain_stays_bounded() {
        let retention = Retention {
            file: std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
            path: "/dev/full".into(),
            written: 0,
            error: None,
        };
        let raw = vec![0xff; 40_000];
        let mut c = Capture::new(&raw[..], 3, Some(retention),mrc_reporting::Reporter::with_writer("mrc-tool-exec","test",std::io::sink()).context(None,None,None));
        assert!(c.drain().await.is_err());
        c.drain().await.unwrap();
        assert!(c.write_failed() && c.eof);
        assert_eq!(c.bytes, [0xff; 3]);
        let o = c.observation();
        assert_eq!(o["bytes_observed"], 40_000);
        assert_eq!(o["retained"]["bytes_written"], 0);
        assert_eq!(o["retained"]["complete"], false);
    }
    #[tokio::test]
    async fn failed_read_does_not_discard_other_stream_during_cleanup_drain() {
        let mut out = Capture::new(BrokenReader(false), 4, None,mrc_reporting::Reporter::with_writer("mrc-tool-exec","test",std::io::sink()).context(None,None,None));
        let mut err = Capture::new(&b"other\xffevidence"[..], 100, None,mrc_reporting::Reporter::with_writer("mrc-tool-exec","test",std::io::sink()).context(None,None,None));
        assert!(drain_remaining(&mut out, &mut err).await.is_err());
        assert_eq!(out.bytes, b"part");
        assert_eq!(err.bytes, b"other\xffevidence");
        assert!(err.eof && !out.eof);
    }
}
