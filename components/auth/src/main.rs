#[cfg(not(unix))]
compile_error!("mrc-auth currently supports Unix protected-file storage and terminal input only");

mod observation;

use mrc_auth::{Auth, AuthError, Loopback, Result};
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::Duration,
};
use zeroize::Zeroizing;

struct Cli {
    directory: Option<PathBuf>,
    observation_socket_path: Option<std::ffi::OsString>,
    command: Command,
}
enum Command {
    Invoke,
    Login {
        account: Option<String>,
        port: u16,
        enable_plan: bool,
        method: Option<mrc_auth::LoginMethod>,
    },
    Status,
    DefaultAccount { account: Option<String>, clear: bool, account_domain: bool },
    Logout {
        account: String,
    },
    Check {
        account: String,
    },
    Describe,
}
impl Cli {
    fn try_parse_from(
        args: impl IntoIterator<Item = impl Into<std::ffi::OsString> + Clone>,
    ) -> std::result::Result<Self, clap::Error> {
        let args: Vec<std::ffi::OsString> = args.into_iter().map(Into::into).collect();
        if mrc_auth::definitions::selects_discovery(&args)
            && !mrc_auth::definitions::discovery_syntax(&args)
        {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::ArgumentConflict,
                "describe accepts exactly describe --json",
            ));
        }
        let matches = mrc_auth::definitions::command().try_get_matches_from(&args)?;
        let (name, sub) = matches.subcommand().expect("required subcommand");
        if name == "invoke" && (matches.get_one::<PathBuf>("directory").is_some()
            || matches.get_one::<std::ffi::OsString>("observation_socket_path").is_some()) {
            return Err(clap::Error::raw(clap::error::ErrorKind::ArgumentConflict,
                "invoke accepts configuration only in its request"));
        }
        let account = || {
            sub.get_one::<String>("account")
                .expect("required account")
                .clone()
        };
        let command = match name {
            "invoke" => Command::Invoke,
            "login" => Command::Login {
                account: sub.get_one::<String>("account").cloned(),
                port: *sub.get_one::<u16>("port").expect("defined port default"),
                enable_plan: sub.get_flag("enable_plan"),
                method: sub.get_one::<String>("method").map(|s| if s == "codex" { mrc_auth::LoginMethod::Codex } else { mrc_auth::LoginMethod::Dynamic }),
            },
            "status" => Command::Status,
            "default-account" => Command::DefaultAccount { account: sub.get_one::<String>("account").cloned(), clear: sub.get_flag("clear"), account_domain: sub.get_one::<String>("domain").map(String::as_str) == Some("account") },
            "logout" => Command::Logout { account: account() },
            "check" => Command::Check { account: account() },
            "describe" => Command::Describe,
            _ => unreachable!("defined subcommand"),
        };
        Ok(Self {
            directory: if matches!(command, Command::Invoke | Command::Describe) { None } else { sub.get_one::<PathBuf>("directory").cloned() },
            observation_socket_path: if matches!(command, Command::Invoke | Command::Describe) { None } else { sub.get_one::<std::ffi::OsString>("observation_socket_path").cloned() },
            command,
        })
    }
}
fn runtime()->tokio::runtime::Runtime{tokio::runtime::Runtime::new().unwrap_or_else(|error|terminal_failure("runtime_failed","failed",false,Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))),None,None,1))}

fn main() {
    let cli = match Cli::try_parse_from(std::env::args_os()) {
        Ok(cli) => cli,
        Err(error) if matches!(error.kind(), clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion) => {
            if let Err(error)=mrc_auth::records::deliver(1,error.to_string().as_bytes()){terminal_failure("output_delivery_failed","delivery_failed",false,Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))),None,None,3);}
            return;
        }
        Err(_) => terminal_failure("invalid_cli", "rejected", false, None, None, None, 2),
    };
    // Discovery returns before even creating a runtime or resolving ambient configuration.
    if matches!(cli.command, Command::Describe) {
        let mut bytes=serde_json::to_vec(&mrc_auth::definitions::discovery()).expect("static discovery");
        bytes.push(b'\n');
        if let Err(error)=mrc_auth::records::deliver(1,&bytes) {
            terminal_failure("output_delivery_failed","delivery_failed",false,Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))),None,None,3);
        }
        return;
    }
    if matches!(cli.command, Command::Invoke) {
        runtime().block_on(async {
            let mut signals = Cancellation::new().unwrap_or_else(|error| {
                let context=mrc_reporting::Reporter::new("mrc-auth",env!("CARGO_PKG_VERSION")).context(None,None,None);
                let mut records=mrc_auth::records::Records::new();if let Ok(Some(id))=error.report_evidence(&context){records.causes.push(id);}
                let result=records.error("input_read_failed","Could not read the Auth request","failed",false,None);std::process::exit(if result.is_ok()&&!mrc_reporting::delivery_failed(){1}else{3});
            });
            let request = tokio::select! { biased;
                result = read_request() => result,
                _ = signals.cancelled() => Err(("cancelled",1,None)),
            };
            match request {
                Ok((request, rejected_id, trace)) => machine(request, rejected_id, trace, signals).await,
                Err((code,exit,facts)) => terminal_failure(code,if exit==2 {"rejected"} else if code=="cancelled" {"cancelled"} else {"failed"},false,facts,None,None,exit),
            }
        });
        return;
    }
    runtime()
        .block_on(operational(cli));
}
// Bound accumulation before parsing or any operational effect. Newline completes the frame.
async fn read_request() -> std::result::Result<(Result<mrc_auth::input::Request>, Option<String>, Option<mrc_discovery_protocol::correlation::TraceId>), (&'static str, i32,Option<serde_json::Value>)> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut byte = [0];
    loop {
        let mut fd = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut fd, 1, 0) };
        if ready < 0 { if io::Error::last_os_error().kind()==io::ErrorKind::Interrupted {continue;} return Err(("input_read_failed",1,Some(serde_json::Value::Object(mrc_reporting::io_facts(&io::Error::last_os_error()))))); }
        if ready == 0 { tokio::time::sleep(Duration::from_millis(20)).await; continue; }
        let n=unsafe { libc::read(libc::STDIN_FILENO, byte.as_mut_ptr().cast(), 1) };
        if n==0 {return Err(("input_framing_failed",2,None));}
        if n<0 {if io::Error::last_os_error().kind()==io::ErrorKind::Interrupted {continue;} return Err(("input_read_failed",1,Some(serde_json::Value::Object(mrc_reporting::io_facts(&io::Error::last_os_error())))));}
        if byte[0] == b'\n' { break; }
        if bytes.len() == mrc_auth::input::MAX_REQUEST_BYTES { return Err(("input_framing_failed",2,None)); }
        bytes.push(byte[0]);
    }
    let value: serde_json::Value = match mrc_discovery_protocol::codec::decode_value_detailed(&bytes,mrc_auth::input::MAX_REQUEST_BYTES) {
        Ok(value) => value,
        Err(error) => return Ok((Err(AuthError::InvalidRequest.with_facts(serde_json::json!({"validation":error.location(),"source_exclusion":"credential-bearing request"}).as_object().unwrap().clone())), None, None)),
    };
    let trace = value.get("trace_id").and_then(serde_json::Value::as_str).and_then(|id| mrc_discovery_protocol::correlation::TraceId::parse(id).ok());
    let candidate_id = value.get("request_id").cloned();
    let request = mrc_auth::input::normalize(value, io::stdout().is_terminal());
    let rejected_id = if request.is_err() {
        candidate_id.as_ref().and_then(mrc_auth::input::rejected_request_id)
    } else { None };
    Ok((request, rejected_id, trace))
}
fn failure_facts(error: &AuthError) -> (bool, Option<serde_json::Value>) {
    let uncertain=matches!(error.category(),AuthError::RefreshUncertain|AuthError::PersistenceUncertain|AuthError::AuthorizationUncertain|AuthError::RevocationUnconfirmed|AuthError::LogoutUncertain { .. }|AuthError::CleanupFailed);
    let details=match error.category() {
        AuthError::PersistenceUncertain=>Some(serde_json::json!({"store_publication_observed":true,"durability_confirmed":false})),
        AuthError::RefreshUncertain=>Some(serde_json::json!({"refresh_outcome_confirmed":false})),
        AuthError::RevocationUnconfirmed=>Some(serde_json::json!({"local_tokens_cleared":true,"remote_revocation_confirmed":false})),
        AuthError::LogoutUncertain { remote_revocation_confirmed }=>Some(serde_json::json!({"remote_revocation_confirmed":remote_revocation_confirmed,"local_tokens_cleared":null})),
        _=>None,
    };
    (uncertain,details)
}
fn terminal_failure(code: &str, outcome: &str, uncertain: bool, details: Option<serde_json::Value>, id: Option<String>, trace: Option<mrc_discovery_protocol::correlation::TraceId>, exit: i32) -> ! {
    let mut records=mrc_auth::records::Records::new(); records.request_id=id; records.trace_id=trace;
    let message=match code {"output_delivery_failed"=>"Could not deliver the Auth output", "runtime_failed"=>"Could not start the Auth runtime", "cancelled"=>"Auth operation cancelled", _=>"Auth request could not be admitted"};
    let exit=if records.error(code,message,outcome,uncertain,details).is_ok(){exit}else{3};
    std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit})
}
async fn machine(request: Result<mrc_auth::input::Request>, _rejected_id: Option<String>, _trace: Option<mrc_discovery_protocol::correlation::TraceId>, mut signals: Cancellation) {
    let request = match request {
        Ok(request) => request,
        Err(error) => {
            let context=mrc_reporting::Reporter::new("mrc-auth",env!("CARGO_PKG_VERSION")).context(None,None,None);
            let mut records=mrc_auth::records::Records::new();if let Ok(Some(id))=error.report_evidence(&context){records.causes.push(id);}
            let result=records.error(error_code(&error),&error.public_message(),"rejected",false,None);std::process::exit(if result.is_ok()&&!mrc_reporting::delivery_failed(){2}else{3});
        },
    };
    let operation = match &request.operation {
        mrc_auth::input::Operation::Rename { .. } => observation::Operation::Rename,
        mrc_auth::input::Operation::DefaultGet | mrc_auth::input::Operation::DefaultSet { .. } | mrc_auth::input::Operation::AccountDefaultGet | mrc_auth::input::Operation::AccountDefaultSet { .. } => observation::Operation::Default,
        mrc_auth::input::Operation::AccountQuery(_) => observation::Operation::AccountQuery,
        mrc_auth::input::Operation::Status => observation::Operation::Status,
        mrc_auth::input::Operation::Check { .. } => observation::Operation::Check,
        mrc_auth::input::Operation::Credentials { .. } => observation::Operation::Credentials,
        mrc_auth::input::Operation::Logout { .. } => observation::Operation::Logout,
    };
    let mut records=mrc_auth::records::Records::new();
    records.request_id=request.request_id.clone(); records.trace_id=Some(request.trace_id);
        let mut publisher=observation::connect(&request.output_targets,request.trace_id).await;
    let confidential=matches!(request.operation,mrc_auth::input::Operation::Credentials{..});
    if let Some(publisher) = &mut publisher { records.instance_id=publisher.instance_id().to_owned(); publisher.started(operation); }
    records.select(&request.output_targets,request.result_delivery);
    let report_context=mrc_reporting::Reporter::new("mrc-auth",env!("CARGO_PKG_VERSION")).context(Some(request.trace_id),request.request_id.clone(),None);
    let auth = Auth::new(request.directory).map(|auth|auth.with_reporting_context(report_context.clone()));
    let result = match auth {
        Ok(auth) => {
            let work = run_machine(&auth, request.operation);
            tokio::pin!(work);
            tokio::select! { biased;
                result = &mut work => result,
                _ = signals.cancelled() => {
                    auth.request_cancel();
                    // Await the owner, including its blocking lock task. Never detach it.
                    work.await
                }
            }
        }
        Err(error) => Err(error),
    };
    let observed = result.as_ref().map(|_| ()).map_err(Clone::clone);
    if let Some(publisher) = &mut publisher { publisher.finished(operation, &observed); }
    let mut exit=0;
    match result {
        Ok(result)=>{
            let product = mrc_discovery_protocol::interfaces::auth::MachineProduct(
                mrc_discovery_protocol::component::Product {
                    protocol: mrc_discovery_protocol::component::ComponentProtocol::Component,
                    version: 1, trace_id: request.trace_id, request_id: request.request_id, result,
                });
            match mrc_auth::output::encode_product(&product) {
                Some(mut bytes)=>{if matches!(&product.0.result,mrc_discovery_protocol::interfaces::auth::MachineResult::AccountData(_)) { records.publish_surface(mrc_discovery_protocol::output::Kind::Data,"account.data",&product); } bytes.push(b'\n'); if let Err(error)=if confidential {mrc_auth::records::deliver(1,&bytes)}else{records.deliver_product(&bytes)} {
                    exit=3; let _=records.error("output_delivery_failed","Could not deliver the Auth output","delivery_failed",false,Some(serde_json::Value::Object(mrc_reporting::io_facts(&error))));
                }},
                None=>{exit=1; if records.error("response_limit","Auth response exceeded the declared byte limit","limit",false,None).is_err(){exit=3;}},
            }
        }
        Err(error)=>{
            if let Ok(Some(id))=error.report_evidence(&report_context){records.causes.push(id);}
            let (uncertain,details)=failure_facts(&error);
            let outcome=if uncertain {"failed"}else if error.category()==&AuthError::Cancelled {"cancelled"}else if matches!(error.category(),AuthError::Expired|AuthError::ResponseLimit) {"limit"}else {"failed"};
            exit=if records.error(error_code(&error),&error.public_message(),outcome,uncertain,details).is_ok(){1}else{3};
        }
    }
    drop(publisher); drop(records);
    std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit});
}

async fn run_machine(auth: &Auth, operation: mrc_auth::input::Operation) -> Result<mrc_discovery_protocol::interfaces::auth::MachineResult> {
    use mrc_auth::input::Operation;
    use mrc_discovery_protocol::interfaces::auth::{MachineResult, StatusResult, CheckResult, LogoutResult};
    let result = match operation {
        Operation::AccountQuery(input) => MachineResult::AccountData(auth.account_query(input).await?),
        Operation::DefaultGet => MachineResult::Default(mrc_discovery_protocol::interfaces::auth::DefaultResult { default_account: auth.default_account().await? }),
        Operation::DefaultSet { account_id } => MachineResult::Default(mrc_discovery_protocol::interfaces::auth::DefaultResult { default_account: auth.set_default_account(account_id).await? }),
        Operation::AccountDefaultGet => MachineResult::Default(mrc_discovery_protocol::interfaces::auth::DefaultResult { default_account: auth.account_data_default().await? }),
        Operation::AccountDefaultSet { account_id } => MachineResult::Default(mrc_discovery_protocol::interfaces::auth::DefaultResult { default_account: auth.set_account_data_default(account_id).await? }),
        Operation::Rename { account_id, name } => MachineResult::Rename(auth.rename(&account_id, name).await?),
        Operation::Status => MachineResult::Status(StatusResult { accounts: auth.status().await? }),
        Operation::Credentials { account_id } => {
            let credentials = auth.usable_credentials(&account_id).await?;
            let result = mrc_discovery_protocol::interfaces::auth::CredentialResult {
                account_id: credentials.account_id.clone(), access_token: credentials.access_token().to_owned(),
                expires_at: credentials.expires_at,
            };
            MachineResult::Credentials(result)
        }
        Operation::Check { account_id } => {
            let credentials = auth.usable_credentials(&account_id).await?;
            MachineResult::Check(CheckResult { account_id, usable: true, expires_at: credentials.expires_at })
        }
        Operation::Logout { account_id } => {
            let result = auth.logout(&account_id).await?;
            if !result.remote_revocation_confirmed {
                // Known local completion, unknown required remote settlement.
                // Emit partial settlement facts on stderr rather than a success product.
                return Err(AuthError::RevocationUnconfirmed);
            }
            MachineResult::Logout(LogoutResult { account_id,
                local_tokens_cleared: result.local_tokens_cleared,
                remote_revocation_confirmed: result.remote_revocation_confirmed })
        }
    };
    mrc_discovery_protocol::validation::Validate::validate(&result).map_err(|_| AuthError::InvalidProduct)?;
    Ok(result)
}
async fn operational(cli: Cli) {
    let trace_id = mrc_discovery_protocol::correlation::TraceId::parse(&uuid::Uuid::new_v4().to_string()).expect("generated UUID");
    // Syntax rejection precedes credential access, directory creation, and networking.
    let observation_config = match cli
        .observation_socket_path
        .as_deref()
        .map(|path| observation::validate(std::path::Path::new(path)))
        .transpose()
    {
        Ok(config) => config,
        Err(_) => {
            print_failure(
                "invalid_configuration",
                "invalid observation socket configuration",
            );
            std::process::exit(1);
        }
    };
    let account = match &cli.command {
        Command::Check { account } | Command::Logout { account } => Some(account.as_str()),
        Command::Login { account, .. } => account.as_deref(),
        _ => None,
    };
    if account.is_some_and(|account| !mrc_auth::input::valid_account_id(account)) {
        print_failure("invalid_request", "invalid account selection");
        std::process::exit(1);
    }
    // Resolve owned configuration before connecting any adapter.
    // Interactive terminal suitability is an Input fact, not a Core fallback.
    if matches!(cli.command, Command::Login { .. })
        && (!io::stdin().is_terminal() || !io::stdout().is_terminal())
    {
        eprintln!("Login requires a private interactive terminal. Do not paste callback URLs into chat, shell commands, or logs.");
        print_failure("cancelled", &AuthError::Cancelled.to_string());
        std::process::exit(130);
    }
    let directory = match mrc_auth::input::directory(cli.directory.clone()) {
        Ok(directory) => directory,
        Err(error) => {
            print_failure("invalid_storage", &error.to_string());
            std::process::exit(1);
        }
    };
    // Retain the descriptor through result reporting; normal return drops it,
    // process exit/signals close it through the OS. No shutdown I/O is needed.
    let mut observation = match observation_config {
        Some(config) => observation::connect(&config, trace_id).await,
        None => None,
    };
    let operation = observation.as_ref().map(|_| match &cli.command {
        Command::Login { .. } => observation::Operation::Login,
        Command::Status => observation::Operation::Status,
        Command::DefaultAccount { .. } => observation::Operation::Default,
        Command::Logout { .. } => observation::Operation::Logout,
        Command::Check { .. } => observation::Operation::Check,
        Command::Invoke | Command::Describe => unreachable!("discovery handled before runtime"),
    });
    if let (Some(publisher), Some(operation)) = (&mut observation, operation) {
        publisher.started(operation);
    }
    let result = async {
        let mut signals = Cancellation::new()?;
        let auth = Auth::new(directory)?.with_reporting_context(mrc_reporting::Reporter::new("mrc-auth",env!("CARGO_PKG_VERSION")).context(Some(trace_id),None,None));
        let work = run(cli.command, &auth);
        tokio::pin!(work);
        tokio::select! { biased;
            result = &mut work => result,
            _ = signals.cancelled() => { auth.request_cancel(); work.await }
        }
    }.await;
    if let (Some(publisher), Some(operation)) = (&mut observation, operation) {
        publisher.finished(operation, &result);
    }
    if let Err(error) = result {
        let context=mrc_reporting::Reporter::new("mrc-auth",env!("CARGO_PKG_VERSION")).context(Some(trace_id),None,None);
        let mut records=mrc_auth::records::Records::new();records.trace_id=Some(trace_id);
        if let Ok(Some(id))=error.report_evidence(&context){records.causes.push(id);}
        let (uncertain,details)=failure_facts(&error);
        let exit=if records.error(error_code(&error),&error.public_message(),if error.category()==&AuthError::Cancelled {"cancelled"}else{"failed"},uncertain,details).is_ok(){1}else{3};
        std::process::exit(if mrc_reporting::delivery_failed(){3}else{exit});

    }
}
fn print_failure(code: &str, _diagnostic: &str) {
    terminal_failure(code,"rejected",false,None,None,None,2);
}
fn error_code(error: &AuthError) -> &'static str {
    match error.category() {
        AuthError::Evidence { .. } => unreachable!("category unwraps evidence"),
        AuthError::InvalidRequest => "invalid_request",
        AuthError::ProviderResponse => "provider_response_invalid",
        AuthError::ResponseLimit => "response_limit",
        AuthError::AccountDefaultMissing => "account_default_missing",
        AuthError::AccountMissing => "account_not_found",
        AuthError::ReauthenticationRequired => "login_required",
        AuthError::RefreshUncertain => "refresh_uncertain",
        AuthError::MissingScope => "permission_required",
        AuthError::Storage => "invalid_storage",
        AuthError::PersistenceUncertain => "persistence_uncertain",
        AuthError::AuthorizationUncertain => "authorization_uncertain",
        AuthError::LogoutUncertain { .. } => "logout_uncertain",
        AuthError::CleanupFailed => "cleanup_failed",
        AuthError::Busy => "busy",
        AuthError::UnsafeOutput => "unsafe_output",
        AuthError::Network => "network_failure",
        AuthError::ClientConfiguration => "client_configuration",
        AuthError::TokenResponse => "invalid_token_response",
        AuthError::InvalidProduct => "output_product_invalid",
        AuthError::Identity => "invalid_identity",
        AuthError::RevocationUnconfirmed => "revocation_unconfirmed",
        AuthError::Declined => "declined",
        AuthError::AuthorizationFailed => "authorization_failed",
        AuthError::Callback => "invalid_callback",
        AuthError::RegistrationIncomplete => "registration_incomplete",
        AuthError::CodeExpired => "code_expired",
        AuthError::Conflict => "conflict",
        AuthError::Expired => "expired",
        AuthError::Cancelled => "cancelled",
        AuthError::Listener => "listener_unavailable",
    }
}
macro_rules! terminal_line {
 ($($arg:tt)*) => { writeln!(io::stdout().lock(),$($arg)*).map_err(|error|AuthError::UnsafeOutput.io(&error,"terminal_output",None))? };
}
async fn run(command: Command, auth: &Auth) -> Result<()> {
    match command {
        Command::Invoke | Command::Describe => unreachable!("discovery handled before runtime"),
        Command::DefaultAccount { account, clear, account_domain } => {
            if account_domain {
                let id = if clear { auth.set_account_data_default(None).await? }
                    else if let Some(account) = account { auth.set_account_data_default(Some(account)).await? }
                    else { auth.account_data_default().await? };
                terminal_line!("{}", serde_json::json!({"domain":"account","default_account":id}));
                return Ok(());
            }
            let default_account = if clear { auth.set_default_account(None).await? }
                else if let Some(account) = account { auth.set_default_account(Some(account)).await? }
                else { auth.default_account().await? };
            terminal_line!("{}", serde_json::json!({"default_account": default_account}));
        }
        Command::Status => {
            let mut status = auth.status().await?;
            // Display names are setup metadata, not part of the terminal status view.
            for account in &mut status { account.name = None; }
            terminal_line!(
                "{}",
                serde_json::to_string_pretty(&status).map_err(|_| AuthError::Storage)?
            );
        }
        Command::Logout { account } => {
            let result = auth.logout(&account).await?;
            terminal_line!("Local credentials removed; account registration retained.");
            if result.remote_revocation_confirmed {
                terminal_line!("Remote session revocation confirmed.");
            } else {
                terminal_line!(
                    "Remote revocation NOT confirmed. Disconnect MRC in ChatGPT Settings if needed."
                );
                return Err(AuthError::RevocationUnconfirmed);
            }
        }
        Command::Check { account } => {
            let _credentials = auth.usable_credentials(&account).await?;
            terminal_line!("Usable credentials available (not printed).");
        }
        Command::Login {
            account,
            port,
            enable_plan,
            method,
        } => {
            let saved_method = if let Some(id) = account.as_deref() {
                Some(auth.status().await?.into_iter().find(|a| a.account_id == id).ok_or(AuthError::AccountMissing)?.method)
            } else { None };
            if saved_method.zip(method).is_some_and(|(a,b)| a != b) { return Err(AuthError::Conflict); }
            let effective = saved_method.or(method).unwrap_or_default();
            if effective == mrc_auth::LoginMethod::Codex {
                terminal_line!("Experimental Codex-compatible login; provider compatibility for MRC is unverified. This does not select an account default.");
            }
            let listener = Loopback::bind_with_method(if port == 0 && effective == mrc_auth::LoginMethod::Codex { 1455 } else { port }, effective).await?;
            let mut pending = auth
                .begin_login_with_method(account.as_deref(), listener.redirect_uri(), enable_plan, method)
                .await?;
            let mut retries = 0;
            loop {
                let mut input_guard = HiddenInput::new()?;
                let callback = async {
                terminal_line!("Continue with ChatGPT — MRC");
                terminal_line!(
                    "Open this URL in your browser (do not share or log it):\n{}",
                    pending.authorization_url()
                );
                terminal_line!(
                    "Waiting for the loopback callback. If it cannot reach this host, paste the COMPLETE final redirect URL here."
                );
                terminal_line!("Paste is hidden. Ctrl+C cancels; this attempt expires in 10 minutes.");
                io::stdout().flush().map_err(|error| AuthError::Cancelled.io(&error,"terminal_or_signal_io",None))?;
                tokio::select! {
                    result = listener.receive(&pending) => result.map(Zeroizing::new),
                    result = read_hidden_line() => result,
                    _ = auth.cancelled() => Err(AuthError::Cancelled),
                    _ = tokio::time::sleep(Duration::from_secs(mrc_auth::definitions::LOGIN_TIMEOUT_SECONDS)) => Err(AuthError::Expired),
                } }.await;
                input_guard.restore()?;
                let callback = callback?;
                terminal_line!();
                // Cancellation during exchange preserves existing credentials.
                let result = auth.complete_login(&mut pending, callback.trim()).await;
                if result.as_ref().is_err_and(|error|error.category()==&AuthError::CodeExpired)
                    && retries < mrc_auth::definitions::LOGIN_CODE_RESTARTS
                {
                    retries += 1;
                    pending = auth.retry_login(pending)?;
                    terminal_line!(
                        "The authorization code expired. Restarting once with the issued client ID and fresh authorization values."
                    );
                    continue;
                }
                let status = result?;
                terminal_line!("Saved account {}: {}", status.account_id, status.state);
                if status.state == mrc_auth::AccountState::PlanPermissionDisabled {
                    return Err(AuthError::MissingScope);
                }
                break;
            }
        }
    }
    Ok(())
}
struct HiddenInput {
    original: libc::termios,
    restored: bool,
}
impl HiddenInput {
    fn new() -> Result<Self> {
        let mut original = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut original) } != 0 {
            return Err(AuthError::Cancelled.io(&io::Error::last_os_error(),"read_terminal_mode",None));
        }
        let mut hidden = original;
        hidden.c_lflag &= !(libc::ECHO | libc::ECHONL);
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &hidden) } != 0 {
            return Err(AuthError::Cancelled.io(&io::Error::last_os_error(),"hide_terminal_input",None));
        }
        Ok(Self { original, restored: false })
    }
    fn restore(&mut self) -> Result<()> {
        if !self.restored {
            restore_terminal(libc::STDIN_FILENO, &self.original)?;
            self.restored = true;
        }
        Ok(())
    }
}
fn restore_terminal(fd: libc::c_int, original: &libc::termios) -> Result<()> {
    if unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, original) } != 0 {
        return Err(AuthError::CleanupFailed.io(&io::Error::last_os_error(),"restore_terminal_mode",None));
    }
    Ok(())
}
impl Drop for HiddenInput {
    fn drop(&mut self) {
        // Flush unconsumed pasted material before the shell regains the terminal.
        if let Err(error)=self.restore(){let context=mrc_reporting::Reporter::new("mrc-auth",env!("CARGO_PKG_VERSION")).context(None,None,None);let _=error.report_observation(&context);}
    }
}
async fn read_hidden_line() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new(Vec::new());
    loop {
        let mut fd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut fd, 1, 0) };
        if ready < 0 {
            return Err(AuthError::Cancelled.io(&io::Error::last_os_error(),"poll_terminal_input",None));
        }
        if ready > 0 {
            let mut chunk = Zeroizing::new([0u8; 1024]);
            let n =
                unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
            if n <= 0 {
                return Err(if n<0 {AuthError::Cancelled.io(&io::Error::last_os_error(),"read_terminal_input",None)}else{AuthError::Cancelled});
            }
            bytes.extend_from_slice(&chunk[..n as usize]);
            if bytes.len() > mrc_auth::definitions::CALLBACK_MAX_BYTES {
                return Err(AuthError::Callback);
            }
            if bytes.contains(&b'\n') {
                let text = String::from_utf8(bytes.to_vec()).map_err(|error| AuthError::Callback.safe_native(&error.utf8_error(),"decode_callback_input"))?;
                return Ok(Zeroizing::new(text));
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

struct Cancellation {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
}
impl Cancellation {
    fn new() -> Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt()).map_err(|error| AuthError::Cancelled.io(&error,"terminal_or_signal_io",None))?,
            terminate: signal(SignalKind::terminate()).map_err(|error| AuthError::Cancelled.io(&error,"terminal_or_signal_io",None))?,
            hangup: signal(SignalKind::hangup()).map_err(|error| AuthError::Cancelled.io(&error,"terminal_or_signal_io",None))?,
        })
    }
    async fn cancelled(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => (),
            _ = self.terminate.recv() => (),
            _ = self.hangup.recv() => (),
        }
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn failed_restoration_and_rotation_are_uncertain_not_cancelled() {
        for error in [restore_terminal(-1,&unsafe { std::mem::zeroed() }).unwrap_err(),AuthError::RefreshUncertain,AuthError::PersistenceUncertain] {
            assert!(failure_facts(&error).0);
        }
    }
    #[test]
    fn default_account_cli_requires_explicit_selection_or_clear() {
        for args in [vec!["mrc-auth", "default-account"], vec!["mrc-auth", "default-account", "account-id"], vec!["mrc-auth", "default-account", "--clear"]] {
            assert!(Cli::try_parse_from(args).is_ok());
        }
        assert!(Cli::try_parse_from(["mrc-auth", "default-account", "account-id", "--clear"]).is_err());
    }
    #[test]
    fn login_has_one_manual_browser_path() {
        assert!(Cli::try_parse_from(["mrc-auth", "login"]).is_ok());
        assert!(Cli::try_parse_from(["mrc-auth", "login", "--no-browser"]).is_err());
    }
}

