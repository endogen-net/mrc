//! Live attachment backlog on private temporary storage. A slow consumer never
//! turns a 16-record burst into an attachment failure or holds producer memory.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};
struct Buffer {
    file: File,
    read: u64,
    end: u64,
    failed: bool,
    closed: bool,
}
struct Inbox {
    buffer: Mutex<Buffer>,
    changed: tokio::sync::watch::Sender<()>,
}
pub struct Reader {
    inbox: Arc<Inbox>,
    changed: tokio::sync::watch::Receiver<()>,
}
pub struct Fanout {
    directory: PathBuf,
    subscribers: Mutex<Vec<Weak<Inbox>>>,
}
impl Fanout {
    pub fn new(directory: &Path) -> Self {
        Self {
            directory: directory.into(),
            subscribers: Mutex::new(vec![]),
        }
    }
    pub fn subscribe(&self) -> io::Result<Reader> {
        let file = tempfile::tempfile_in(&self.directory)?;
        let (changed, receiver) = tokio::sync::watch::channel(());
        let inbox = Arc::new(Inbox {
            buffer: Mutex::new(Buffer {
                file,
                read: 0,
                end: 0,
                failed: false,
                closed: false,
            }),
            changed,
        });
        self.subscribers
            .lock()
            .unwrap()
            .push(Arc::downgrade(&inbox));
        Ok(Reader {
            inbox,
            changed: receiver,
        })
    }
    pub fn send(&self, bytes: &[u8]) {
        self.subscribers.lock().unwrap().retain(|weak| {
            let Some(inbox) = weak.upgrade() else {
                return false;
            };
            let mut b = inbox.buffer.lock().unwrap();
            if !b.failed && !b.closed {
                let write = (|| -> io::Result<()> {
                    if b.read == b.end {
                        b.file.set_len(0)?;
                        b.read = 0;
                        b.end = 0;
                    }
                    let end = b.end;
                    b.file.seek(SeekFrom::Start(end))?;
                    b.file.write_all(&(bytes.len() as u32).to_be_bytes())?;
                    b.file.write_all(bytes)?;
                    b.end += 4 + bytes.len() as u64;
                    Ok(())
                })();
                if write.is_err() {
                    b.failed = true;
                }
            }
            inbox.changed.send_replace(());
            true
        });
    }
    pub fn close(&self) {
        for inbox in self
            .subscribers
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
        {
            inbox.buffer.lock().unwrap().closed = true;
            inbox.changed.send_replace(());
        }
    }
}
impl Reader {
    pub async fn recv(&mut self) -> io::Result<Vec<u8>> {
        loop {
            self.changed.borrow_and_update();
            {
                let mut b = self.inbox.buffer.lock().unwrap();
                if b.failed {
                    return Err(io::Error::other("attachment storage failed"));
                }
                if b.read < b.end {
                    let offset = b.read;
                    b.file.seek(SeekFrom::Start(offset))?;
                    let mut length = [0; 4];
                    b.file.read_exact(&mut length)?;
                    let length = u32::from_be_bytes(length) as usize;
                    if length > protocol::output::MAX_RECORD {
                        return Err(io::Error::other("record bound"));
                    }
                    let mut bytes = vec![0; length];
                    b.file.read_exact(&mut bytes)?;
                    b.read += 4 + length as u64;
                    return Ok(bytes);
                }
                if b.closed {
                    return Err(io::Error::other("target closed"));
                }
            }
            self.changed.changed().await.map_err(io::Error::other)?;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn burst_survives_a_paused_consumer_and_reclaims_backlog() {
        let directory = tempfile::tempdir().unwrap();
        let fanout = Fanout::new(directory.path());
        let mut slow = fanout.subscribe().unwrap();
        for n in 0..4000 {
            fanout.send(format!("record {n}\n").as_bytes());
        }
        for n in 0..4000 {
            assert_eq!(
                slow.recv().await.unwrap(),
                format!("record {n}\n").as_bytes()
            );
        }
        fanout.send(b"next\n");
        assert_eq!(slow.recv().await.unwrap(), b"next\n");
        assert_eq!(
            slow.inbox
                .buffer
                .lock()
                .unwrap()
                .file
                .metadata()
                .unwrap()
                .len(),
            9
        );
        fanout.close();
        assert!(slow.recv().await.is_err());
    }
}
