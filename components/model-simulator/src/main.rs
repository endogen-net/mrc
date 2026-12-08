use clap::{Parser, Subcommand};
use mrc_model_simulator::{engine::Engine, evidence::Evidence, scenario::{Scenario, MAX_SCENARIO_BYTES}, service};
use serde_json::json;
use std::{fs::File, io::{self, Read, Write}, net::SocketAddr, path::PathBuf, process::ExitCode, time::Duration};

#[derive(Parser)]
#[command(version, about = "Standalone scripted Responses provider for isolated integration tests")]
struct Args { #[command(subcommand)] command: Command }

#[derive(Subcommand)]
enum Command {
    /// Validate the entire scenario without opening a listener or evidence file.
    Validate { #[arg(long)] scenario: PathBuf },
    /// Serve one scenario, then exit. No implicit restart or request replay.
    Serve {
        #[arg(long)] scenario: PathBuf,
        /// New JSONL file; existing paths are never overwritten.
        #[arg(long)] evidence: PathBuf,
        #[arg(long, default_value = "127.0.0.1:0")] listen: SocketAddr,
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=3600))]
        exchange_timeout_seconds: u64,
        /// Capture complete JSON request bodies. Use isolated test data only.
        #[arg(long)] capture_requests: bool,
    },
}

fn load(path: &PathBuf) -> Result<Scenario, String> {
    let file = File::open(path).map_err(|e| format!("open scenario: {e}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_SCENARIO_BYTES as u64 + 1).read_to_end(&mut bytes)
        .map_err(|e| format!("read scenario: {e}"))?;
    Scenario::decode(&bytes)
}

fn emit(value: serde_json::Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &value)?;
    out.write_all(b"\n")?;
    out.flush()
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = Args::parse();
    let path = match &args.command { Command::Validate { scenario } | Command::Serve { scenario, .. } => scenario };
    let scenario = match load(path) {
        Ok(value) => value,
        Err(error) => { eprintln!("{}", json!({"event":"invalid_scenario","error":error})); return ExitCode::from(2); }
    };
    let engine = Engine::new(scenario);
    match args.command {
        Command::Validate { .. } => match emit(json!({"event":"scenario_valid","scenario":engine.name()})) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => failed(e),
        },
        Command::Serve { evidence, listen, exchange_timeout_seconds, capture_requests, .. } => {
            if !listen.ip().is_loopback() {
                eprintln!("simulator accepts loopback listeners only; run beside the runtime in the test guest");
                return ExitCode::from(2);
            }
            let result = async {
                let evidence = Evidence::create(&evidence, engine.name(), capture_requests)?;
                let listener = tokio::net::TcpListener::bind(listen).await?;
                emit(json!({"event":"listening","response_url":format!("http://{}/v1/responses",listener.local_addr()?),
                    "scenario":engine.name()}))?;
                let summary = service::run(listener, engine, evidence,
                    Duration::from_secs(exchange_timeout_seconds), shutdown()).await?;
                emit(json!({"event":"simulator_ended","summary":summary}))?;
                Ok::<_, io::Error>(summary.outcome == service::Outcome::Finished)
            }.await;
            match result { Ok(true) => ExitCode::SUCCESS, Ok(false) => ExitCode::from(1), Err(e) => failed(e) }
        }
    }
}

async fn shutdown() -> io::Result<()> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! { result = tokio::signal::ctrl_c() => result, _ = terminate.recv() => Ok(()) }
}

fn failed(error: io::Error) -> ExitCode {
    eprintln!("{}", json!({"event":"simulator_failed","error":error.to_string(),"kind":format!("{:?}",error.kind())}));
    ExitCode::from(1)
}
