//! TLS/OPAQUE transport bridge to explicitly configured MRC service sockets.
mod auth;
mod bridge;
mod session;
mod recovery;
mod live;
mod watch;
mod client;
mod failure;
mod network;
mod network_log;

use bridge::{Config, Gateway};
use failure::Failure;
use network::{Admission, Pending, Rejection, ESTABLISH_TIMEOUT};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{io::BufReader, net::TcpListener, task::JoinSet};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("mrc-gateway: {}", error.code);
        std::process::exit(1);
    }
}
async fn run() -> Result<(), Failure> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or_else(|| client::failure("usage_mrc_gateway_CONFIG_JSON"))?;
    if args.next().is_some() { return Err(client::failure("usage_mrc_gateway_CONFIG_JSON")); }
    if path == "--help" || path == "-h" {
        println!("Usage: mrc-gateway CONFIG_JSON\n\nTLS/OPAQUE bridge to configured native MRC socket routes.\nClients enter IP, port and key phrase only.\nSee gateway/README.md. Does not install or start backend services.");
        return Ok(());
    }
    let bytes = std::fs::read(path).map_err(|_| client::failure("config_read_failed"))?;
    let config: Config = network::decode(&bytes, 64 * 1024, "config")
        .map_err(|_| client::failure("invalid_config"))?;
    config.validate()?;
    let credentials = Arc::new(auth::Credentials::load(&config.key_phrase_file)?);
    let acceptor = auth::tls_acceptor()?;
    let listener = TcpListener::bind(&config.bind).await.map_err(|_| client::failure("bind_failed"))?;
    let gateway = Arc::new(Gateway::new(config)?);
    let admission = Admission::new();
    let mut connections = JoinSet::new();
    let stop = CancellationToken::new();
    let mut log = network_log::NetworkLog::default();
    let mut ticks = tokio::time::interval(Duration::from_secs(60));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticks.tick().await;
    eprintln!("mrc-gateway listening on {}", listener.local_addr().map_err(|_| client::failure("listener_failed"))?);
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|_| client::failure("signal_failed"))?;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate.recv() => break,
            Some(result) = connections.join_next(), if !connections.is_empty() => network_log::completed(&mut log, result),
            _ = ticks.tick() => { for record in log.flush() { network_log::write(record); } },
            accepted = listener.accept() => {
                let (socket, _) = accepted.map_err(|_| client::failure("accept_failed"))?;
                let pending = match admission.pending() {
                    Ok(pending) => pending,
                    Err(error) => {
                        if let Some(record) = log.record(None, &error) { network_log::write(record); }
                        drop(socket);
                        continue;
                    }
                };
                let gateway = gateway.clone();
                let acceptor = acceptor.clone();
                let credentials = credentials.clone();
                let stop = stop.clone();
                let id = uuid::Uuid::new_v4();
                connections.spawn(async move {
                    (id, serve(socket, acceptor, gateway, credentials, stop, pending).await)
                });
            }
        }
    }
    // Only close transports. Gateway owns no hosted work and sends no control
    // request on disconnect/shutdown. In-flight native effects may be uncertain.
    stop.cancel();
    drop(listener);
    if tokio::time::timeout(Duration::from_secs(25), async {
        while let Some(result) = connections.join_next().await { network_log::completed(&mut log, result); }
    }).await.is_err() {
        connections.abort_all();
        while let Some(result) = connections.join_next().await { network_log::completed(&mut log, result); }
        eprintln!("mrc-gateway: transport cleanup incomplete; native request outcomes may be unknown");
    }
    for record in log.flush() { network_log::write(record); }
    Ok(())
}

async fn serve<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    socket: S, acceptor: TlsAcceptor, gateway: Arc<Gateway>,
    credentials: Arc<auth::Credentials>, stop: CancellationToken, pending: Pending,
) -> Result<(), Rejection> {
    let stream = tokio::select! {
        _ = stop.cancelled() => return Ok(()),
        result = tokio::time::timeout(ESTABLISH_TIMEOUT, acceptor.accept(socket)) => result
            .map_err(|_| Rejection::new("tls", "tls_timeout"))?
            .map_err(|error| Rejection::io("tls", &error))?,
    };
    let binding = stream.get_ref().1.export_keying_material([0u8; 32], auth::EXPORTER_LABEL, Some(&[]))
        .map_err(|_| Rejection::new("tls", "channel_binding_failed"))?;
    let (read, mut write) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);
    let authenticated = tokio::select! {
        _ = stop.cancelled() => return Ok(()),
        result = tokio::time::timeout(ESTABLISH_TIMEOUT,
            auth::authenticate(&mut reader, &mut write, &credentials, binding)) =>
            result.map_err(|_| Rejection::new("hello", "auth_timeout"))??,
    };
    if !authenticated { return network::close(&mut write).await; }
    let _authenticated = pending.authenticate()?;
    client::write(&mut write, &json!({"type":"welcome","protocol":"mrc-gateway",
        "version":auth::VERSION,"epoch":gateway.epoch,"transport":bridge::TRANSPORT,
        "transport_version":bridge::TRANSPORT_VERSION,"max_frame":bridge::FRAME_LIMIT}))
        .await.map_err(|_| Rejection::new("write", "transport_failed"))?;
    gateway.connect(&mut reader, &mut write, &stop).await?;
    network::close(&mut write).await
}

#[cfg(test)] mod acceptance;
#[cfg(test)] mod auth_tests;
#[cfg(test)] mod network_tests;

#[cfg(test)] mod native_fixture;
