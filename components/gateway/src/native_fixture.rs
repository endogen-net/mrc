//! Test-only byte-stream seam for restricted environments without AF_UNIX bind.
//! Default tests still use real Unix sockets. Production never consults this map.
use crate::session::{Error, NativeIo};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use tokio::{io::DuplexStream, net::UnixListener, sync::mpsc};
fn registry() -> &'static Mutex<HashMap<PathBuf, mpsc::Sender<DuplexStream>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, mpsc::Sender<DuplexStream>>>> =
        OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}
pub struct Listener {
    path: PathBuf,
    unix: Option<UnixListener>,
    memory: Option<mpsc::Receiver<DuplexStream>>,
}
impl Listener {
    pub fn bind(path: &Path) -> std::io::Result<Self> {
        if std::env::var_os("MRC_TEST_MEMORY_NATIVE").is_some() {
            let (tx, rx) = mpsc::channel(32);
            registry().lock().unwrap().insert(path.into(), tx);
            Ok(Self {
                path: path.into(),
                unix: None,
                memory: Some(rx),
            })
        } else {
            Ok(Self {
                path: path.into(),
                unix: Some(UnixListener::bind(path)?),
                memory: None,
            })
        }
    }
    pub async fn accept(&mut self) -> std::io::Result<(Box<dyn NativeIo>, ())> {
        if let Some(listener) = &self.unix {
            return listener
                .accept()
                .await
                .map(|(s, _)| (Box::new(s) as Box<dyn NativeIo>, ()));
        }
        Ok((
            Box::new(
                self.memory
                    .as_mut()
                    .unwrap()
                    .recv()
                    .await
                    .ok_or(std::io::ErrorKind::BrokenPipe)?,
            ),
            (),
        ))
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        registry().lock().unwrap().remove(&self.path);
    }
}
pub async fn connect(path: &Path) -> Result<Option<Box<dyn NativeIo>>, Error> {
    let tx = registry().lock().unwrap().get(path).cloned();
    let Some(tx) = tx else { return Ok(None) };
    let (client, server) = tokio::io::duplex(128 * 1024);
    tx.send(server)
        .await
        .map_err(|_| Error::new("route_unavailable", false))?;
    Ok(Some(Box::new(client)))
}
