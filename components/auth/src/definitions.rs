//! Auth-owned executable input definitions. CLI parsing and discovery project these rules.
//! This is not an integration library: consumers invoke the executable.
use clap::{Arg, ArgAction, Command};
use mrc_discovery_protocol::{Component, Contract, Discovery};
use serde_json::{Map, Value, json};
use std::{
    ffi::OsStr,
    path::Path,
};

pub const CALLBACK_MAX_BYTES: usize = 16 * 1024;
pub const LOOPBACK_MAX_BYTES: usize = 20 * 1024;
pub const LOOPBACK_READ_SECONDS: u64 = 2;
pub const LOOPBACK_WRITE_SECONDS: u64 = 1;
pub const LOGIN_TIMEOUT_SECONDS: u64 = 600;
pub const LOGIN_CODE_RESTARTS: u8 = 1;
pub const REFRESH_MARGIN_SECONDS: u64 = 60;

/// Storage setup policy attached to the directory field, projected and enforced
/// by the storage adapter. Definitions do not perform filesystem effects.
pub struct DirectoryProtection {
    pub create_mode: u32,
    pub forbidden_permission_bits: u32,
    pub reject_symlink_ancestors: bool,
    pub require_effective_owner: bool,
}
pub const DIRECTORY_PROTECTION: DirectoryProtection = DirectoryProtection {
    create_mode: 0o700,
    forbidden_permission_bits: 0o077,
    reject_symlink_ancestors: false,
    require_effective_owner: true,
};
pub const OBSERVATION_ATTEMPT_MILLIS: u64 = 100;

#[derive(Clone, Copy)]
enum Kind {
    Account,
    Port,
    Flag,
    Directory,
    Observation,
    EnvironmentBase,
    Callback,
    Method,
}
#[derive(Clone, Copy)]
struct Field {
    name: &'static str,
    long: Option<&'static str>,
    kind: Kind,
    required: bool,
    description: &'static str,
}
const ACCOUNT: Field = Field {
    name: "account",
    long: None,
    kind: Kind::Account,
    required: true,
    description: "Exact saved account ID from status. No default account, identity inference, or fallback. Unknown IDs fail account_not_found.",
};
const LOGIN_ACCOUNT: Field = Field {
    long: Some("account"),
    required: false,
    description: "Reauthorize this exact saved account using its issued client ID. Omission starts dynamic registration for a new account; no account is inferred.",
    ..ACCOUNT
};
const METHOD: Field = Field { name: "method", long: Some("method"), kind: Kind::Method, required: false,
    description: "New-account login method: dynamic (MRC public API) or codex (experimental ChatGPT backend). Reauthorization uses the saved method; conflicting explicit method fails." };
const PORT: Field = Field {
    name: "port",
    long: Some("port"),
    kind: Kind::Port,
    required: false,
    description: "Loopback callback listener port on 127.0.0.1. Zero asks the OS for an available port for dynamic login; Codex-compatible login defaults to localhost:1455; unavailable binding fails listener_unavailable.",
};
const ENABLE_PLAN: Field = Field {
    name: "enable_plan",
    long: Some("enable-plan"),
    kind: Kind::Flag,
    required: false,
    description: "Explicitly request consent for ChatGPT plan usage. Omission does not request renewed consent. Dynamic login only; rejected for codex.",
};
const DESCRIBE_JSON: Field = Field {
    name: "json",
    long: Some("json"),
    kind: Kind::Flag,
    required: true,
    description: "Required --json flag. Emit one discovery-v1 JSON plus newline with no runtime effects.",
};
const DIRECTORY: Field = Field {
    name: "directory",
    long: Some("directory"),
    kind: Kind::Directory,
    required: false,
    description: "Protected credential directory. Human commands use the ordinary entry when --directory is omitted. Structured operations receive an absolute directory in request.config. Missing directories are created owner-only; credentials are stored in protected files.",
};
const OBSERVATION: Field = Field {
    name: "observation_socket_path",
    long: Some("observation-socket-path"),
    kind: Kind::Observation,
    required: false,
    description: "Optional global observation/1 Unix SOCK_STREAM connection. Omission performs zero observation work. Configured operations connect and send connected identity under a total 100ms deadline, then publish fixed operation start/outcome payloads using single nonblocking writes. Unavailable observers cannot change auth result. No retries, acknowledgements, credentials, account identifiers, or arbitrary diagnostics.",
};
const XDG: Field = Field {
    name: "XDG_CONFIG_HOME",
    long: None,
    kind: Kind::EnvironmentBase,
    required: false,
    description: "Locates the ordinary config.yaml for human commands with no explicit credential directory.",
};
const HOME: Field = Field {
    name: "HOME",
    description: "Home directory for locating the ordinary entry when XDG_CONFIG_HOME is unset.",
    ..XDG
};
const CALLBACK: Field = Field {
    name: "callback_url",
    long: None,
    kind: Kind::Callback,
    required: false,
    description: "Optional complete final redirect URL pasted in the hidden private terminal prompt. Omission waits for browser loopback delivery. Never accepted in argv or JSON stdin. Pending redirect URI, state, issued client ID and identity are validated identically for both paths; malformed/error callbacks fail without replacing existing credentials.",
};
const GLOBALS: &[Field] = &[DIRECTORY, OBSERVATION];
const ENVIRONMENT: &[Field] = &[XDG, HOME];

struct Operation {
    name: &'static str,
    description: &'static str,
    fields: &'static [Field],
    transport: &'static str,
    invocation: &'static [&'static str],
}
const OPERATIONS: &[Operation] = &[
    Operation { name: "account_query", description: "Read local account identity or return an explicit unsupported capability for queries without an established API for this OAuth grant. No speculative requests, account switching or model inference. Selected data uses account.data; provider rejection remains a distinct product outcome.", fields: &[], transport: "stdin-json-line/stdout-json-line", invocation: &["invoke"] },
    Operation { name: "default_get", description: "Read the explicitly selected default account; null means unset.", fields: &[], transport: "stdin-json-line/stdout-json-line", invocation: &["invoke"] },
    Operation { name: "default_set", description: "Select a saved account as default; null clears the selection. Does not authenticate or refresh.", fields: &[], transport: "stdin-json-line/stdout-json-line", invocation: &["invoke"] },
    Operation { name: "account_default_get", description: "Read the independent account-data default; null means unset. No fallback to model default.", fields: &[], transport: "stdin-json-line/stdout-json-line", invocation: &["invoke"] },
    Operation { name: "account_default_set", description: "Set or clear the account-data default only. No authentication or refresh.", fields: &[], transport: "stdin-json-line/stdout-json-line", invocation: &["invoke"] },
    Operation { name: "rename", description: "Set an optional display name (128 UTF-8 bytes, no controls); null clears it. UUID remains the identifier; no credential or provider changes.", fields: &[], transport: "stdin-json-line/stdout-json-line", invocation: &["invoke"] },
    Operation {
        name: "login",
        description: "Interactive dynamic-registration browser login or saved-account reauthorization. Requires private terminal stdin/stdout; prints a URL without launching a browser. Receives loopback callback or hidden terminal paste with the same state/identity validation. Existing credentials survive rejected login. Each attempt expires after 600 seconds; one expired-code restart is allowed. No API keys/device login.",
        fields: &[LOGIN_ACCOUNT, PORT, ENABLE_PLAN, METHOD],
        transport: "interactive-terminal-and-loopback-http",
        invocation: &["login"],
    },
    Operation {
        name: "status",
        description: "Pretty JSON array of saved registration status including account/client IDs, subject/email, state and expiry (personal metadata, no tokens). Does not refresh; storage setup and locking still occur.",
        fields: &[],
        transport: "argv",
        invocation: &["status"],
    },
    Operation {
        name: "logout",
        description: "Revoke renewable session and remove local tokens, retaining registration. Prints local/remote outcomes; exits nonzero when remote revocation is unconfirmed even after successful local cleanup.",
        fields: &[ACCOUNT],
        transport: "argv",
        invocation: &["logout", "<account>"],
    },
    Operation {
        name: "credentials",
        description: "Noninteractive private credential access. Loads canonical storage, coordinates on-demand refresh, persists before returning. Returns account_id, sensitive access_token and expires_at in the common result envelope, or structured fixed-vocabulary error. Only completed delivered products exit 0; failures use structured stderr and exits 1–3; unknown settlement is explicit. Never initiates login. Requests within the 60-second expiry margin refresh subject to provider earliest-refresh timing; interrupted rotation requires reauthorization.",
        fields: &[],
        transport: "stdin-json-line/stdout-json-line",
        invocation: &["invoke"],
    },
    Operation {
        name: "check",
        description: "Obtain usable credentials using the same coordinated refresh as credentials, but print only a fixed success message, never credentials. No forced-refresh or separate refresh operation exists.",
        fields: &[ACCOUNT],
        transport: "argv",
        invocation: &["check", "<account>"],
    },
    Operation {
        name: "describe",
        description: "Side-effect-free executable contract discovery. Accepts exactly describe --json, no other arguments/configuration; needs no stdin, storage, credentials, network, dependency executable, signals, or observation.",
        fields: &[DESCRIBE_JSON],
        transport: "argv-json-stdout",
        invocation: &["describe", "--json"],
    },
];

// The constraint kind is the single rule source for validation and projection.
#[derive(Clone, Copy)]
enum PathRule {
    ProtectedDirectory,
    UnixSocket,
    EnvironmentBase,
}
impl PathRule {
    fn valid(self, path: &Path) -> bool {
        if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&0) {
            return false;
        }
        match self {
            Self::ProtectedDirectory => mrc_discovery_protocol::interfaces::auth::valid_directory(path),
            Self::EnvironmentBase => true,
            Self::UnixSocket => path.to_str().is_some_and(|text| {
                !text.is_empty() && !text.as_bytes().contains(&0) && text.len() < socket_capacity()
            }),
        }
    }
    fn schema(self, description: &str) -> Value {
        match self {
            Self::ProtectedDirectory => {
                json!({"id":"protected-directory", "description":description, "absolute":true, "parent_components":false, "symlink_ancestors":!DIRECTORY_PROTECTION.reject_symlink_ancestors, "create_mode":DIRECTORY_PROTECTION.create_mode, "forbidden_permission_bits":DIRECTORY_PROTECTION.forbidden_permission_bits, "effective_owner_required":DIRECTORY_PROTECTION.require_effective_owner})
            }
            Self::EnvironmentBase => {
                json!({"id":"conditional-environment-base", "description":description, "absolute":true, "entry_suffix":ENTRY_SUFFIX, "home_base_suffix":HOME_BASE_SUFFIX})
            }
            Self::UnixSocket => {
                json!({"id":"unix-socket-path", "description":description, "absolute":true, "nul":false, "encoding":"UTF-8", "max_path_bytes":socket_capacity() - 1, "capacity_source":"execution-host sockaddr_un.sun_path", "attempt_deadline_millis":OBSERVATION_ATTEMPT_MILLIS, "omission":"disabled; zero observation work", "nonempty":true})
            }
        }
    }
}
fn socket_capacity() -> usize {
    unsafe { std::mem::zeroed::<libc::sockaddr_un>() }
        .sun_path
        .len()
}
const ENTRY_SUFFIX: &str = "mrc/config.yaml";
const HOME_BASE_SUFFIX: &str = ".config";
fn machine_path_schema(field: Field) -> Value {
    let mut schema = field.schema();
    let properties = schema.as_object_mut().expect("field schema");
    properties.remove("x-mrc-cli");
    properties.remove("x-mrc-input-location");
    schema
}
pub(crate) fn directory_schema() -> Value { machine_path_schema(DIRECTORY) }
pub fn valid_directory(path: &Path) -> bool {
    DIRECTORY.path_rule().expect("directory rule").valid(path)
}
pub fn observation_path(path: &Path) -> Option<String> {
    OBSERVATION
        .path_rule()
        .expect("socket rule")
        .valid(path)
        .then(|| path.to_str().expect("validated UTF-8").to_owned())
}
pub fn default_directory() -> crate::Result<std::path::PathBuf> {
    mrc_entry_config::ordinary().and_then(|entry|entry.auth())
        .map_err(|e|crate::AuthError::Storage.io(&e,"load_instance_entry",None))
}

impl Field {
    fn path_rule(self) -> Option<PathRule> {
        match self.kind {
            Kind::Directory => Some(PathRule::ProtectedDirectory),
            Kind::Observation => Some(PathRule::UnixSocket),
            Kind::EnvironmentBase => Some(PathRule::EnvironmentBase),
            _ => None,
        }
    }
    fn default_text(self) -> Option<&'static str> {
        match self.kind {
            Kind::Port => Some("0"),
            Kind::Flag if !self.required => Some("false"),
            _ => None,
        }
    }

    fn argument(self, global: bool) -> Arg {
        let mut arg = Arg::new(self.name)
            .help(self.description)
            .required(self.required)
            .global(global);
        if let Some(long) = self.long {
            arg = arg.long(long);
        }
        arg = match self.kind {
            Kind::Flag => arg.action(ArgAction::SetTrue),
            Kind::Port => arg.value_parser(clap::value_parser!(u16)),
            Kind::Directory => arg.value_parser(clap::value_parser!(std::path::PathBuf)),
            Kind::Observation => arg.value_parser(clap::value_parser!(std::ffi::OsString)),
            Kind::Method => arg.value_parser(["dynamic", "codex"]),
            Kind::Account => arg.value_parser(clap::value_parser!(String)),
            Kind::EnvironmentBase | Kind::Callback => unreachable!("non-argv field"),
        };
        if let Some(default) = self.default_text() {
            arg = arg.default_value(default);
        }
        arg
    }
    fn schema(self) -> Value {
        self.schema_with_setup(true)
    }
    fn schema_with_setup(self, setup: bool) -> Value {
        let mut value = match self.kind {
            Kind::Flag if self.required => json!({"type":"boolean", "const":true}),
            Kind::Flag => json!({"type":"boolean"}),
            Kind::Port => json!({"type":"integer", "minimum":u16::MIN, "maximum":u16::MAX}),
            Kind::Method => json!({"type":"string","enum":["dynamic","codex"]}),
            Kind::Account => crate::input::account_schema(),
            _ => json!({"type":"string"}),
        };
        if let Some(default) = self.default_text() {
            value["default"] = serde_json::from_str(default).expect("defined default");
        }
        if setup && matches!(self.kind, Kind::Observation) {
            value["minLength"] = 1.into();
        }
        value["description"] = if setup { self.description.to_owned() } else { format!("Accepted global argv option but ignored by this informational operation. No default resolution, semantic path validation, storage setup or observation connection. {}", self.description) }.into();
        value["x-mrc-sensitive"] = matches!(self.kind, Kind::Account | Kind::Callback).into();
        value["x-mrc-input-location"] = match self.kind {
            Kind::EnvironmentBase => "environment",
            Kind::Callback => "hidden-terminal-or-loopback",
            _ => "argv",
        }
        .into();
        if !matches!(self.kind, Kind::EnvironmentBase | Kind::Callback) {
            value["x-mrc-cli"] = match self.long {
                Some(long) => json!({"flag":format!("--{long}")}),
                None => json!({"position":1}),
            };
        }
        let constraints = match self.kind {
            Kind::Account => vec![
                json!({"id":"saved-account", "description":"Lookup requires exact equality with a saved account ID; not an email, token, or OAuth client ID."}),
            ],
            Kind::Directory | Kind::EnvironmentBase | Kind::Observation => vec![
                self.path_rule()
                    .expect("path rule")
                    .schema(self.description),
            ],
            Kind::Callback => vec![
                json!({"id":"pending-callback", "description":self.description, "hidden_paste_max_bytes":CALLBACK_MAX_BYTES, "loopback_http_max_bytes":LOOPBACK_MAX_BYTES, "loopback_http_read_timeout_seconds":LOOPBACK_READ_SECONDS, "loopback_http_reply_timeout_seconds":LOOPBACK_WRITE_SECONDS, "attempt_timeout_seconds":LOGIN_TIMEOUT_SECONDS}),
            ],
            _ => vec![],
        };
        if setup && !constraints.is_empty() {
            value["x-mrc-runtime-constraints"] = constraints.into();
        }
        value
    }
}
fn schema(fields: &[Field]) -> Value {
    let properties: Map<String, Value> = fields
        .iter()
        .map(|f| (f.name.to_owned(), f.schema()))
        .collect();
    let required: Vec<_> = fields
        .iter()
        .filter(|f| f.required)
        .map(|f| f.name)
        .collect();
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema", "type":"object", "properties":properties, "required":required, "additionalProperties":false})
}
pub fn command() -> Command {
    let mut cli = Command::new("mrc-auth")
        .version(env!("CARGO_PKG_VERSION"))
        .about("MRC OpenAI account authentication (no API keys)")
        .subcommand_required(true)
        .arg_required_else_help(true);
    for field in GLOBALS { cli = cli.arg(field.argument(true)); }
    cli = cli.subcommand(Command::new("invoke").about("One bounded newline-framed machine request"));
    for op in OPERATIONS {
        if matches!(op.name, "account_query" | "credentials" | "rename" | "default_get" | "default_set" | "account_default_get" | "account_default_set") { continue; }
        let mut sub = Command::new(op.name).about(op.description);
        for field in op.fields {
            sub = sub.arg(field.argument(false));
        }
        cli = cli.subcommand(sub);
    }
    cli = cli.subcommand(Command::new("default-account")
        .about("Read, set or clear Auth's saved default account; no authentication or refresh")
        .arg(Arg::new("domain").long("domain").value_parser(["model", "account"]).default_value("model"))
        .arg(Arg::new("account"))
        .arg(Arg::new("clear").long("clear").action(ArgAction::SetTrue).conflicts_with("account")));
    cli
}
pub fn discovery() -> Discovery {
    Discovery {
        live_interfaces: vec![],
        discovery_version: 2,
        component: Component { role: Some(mrc_discovery_protocol::ComponentRole::Auth), id: "auth".into(), executable: "mrc-auth".into(), version: env!("CARGO_PKG_VERSION").into(), description: "Native OpenAI account authentication owner: login, canonical protected storage, coordinated on-demand refresh, status and logout. No execution or universal auth framework.".into() },
        contracts: OPERATIONS.iter().map(|op| {
            if let Some(request) = crate::input::schema(op.name) {
                return Contract { owner: Some("auth".into()), id: op.name.into(), version: 1, invocation: vec!["invoke".into()],
                    transport: "stdin-json-line/stdout-json-line".into(),
                    max_input_bytes: crate::input::MAX_REQUEST_BYTES as u64,
                    max_output_bytes: Some(crate::output::MAX_RESPONSE_BYTES as u64),
                    response: Some(crate::output::schema(op.name)), configuration: request["properties"]["config"].clone(), request,
                    execution: Some(serde_json::from_value(crate::records::metadata()).expect("Auth execution metadata")), configuration_location: "request.config".into() };
            }
            let is_discovery = op.name == "describe";
            let mut fields = op.fields.to_vec();
            if !is_discovery { fields.extend_from_slice(GLOBALS); fields.extend_from_slice(ENVIRONMENT); }
            if op.name == "login" { fields.push(CALLBACK); }
            let mut request = schema(&fields);
            request["description"] = op.description.into();
            if op.name == "login" {
                request["x-mrc-runtime-constraints"] = json!([
                    {"id":"private-terminal-login", "description":op.description, "attempt_timeout_seconds":LOGIN_TIMEOUT_SECONDS, "expired_code_restarts":LOGIN_CODE_RESTARTS}
                ]);
            }
            if matches!(op.name, "credentials" | "check") {
                request["x-mrc-runtime-constraints"] = json!([{"id":"on-demand-refresh", "description":op.description, "expiry_margin_seconds":REFRESH_MARGIN_SECONDS}]);
            }
            let configuration = if is_discovery { schema(&[]) } else {
                let mut config = GLOBALS.to_vec(); config.extend_from_slice(ENVIRONMENT); schema(&config)
            };
            Contract { owner: Some("auth".into()), id: op.name.into(), version: 1, invocation: op.invocation.iter().map(|s| (*s).into()).collect(), transport: op.transport.into(), max_input_bytes: if op.name == "login" { LOOPBACK_MAX_BYTES as u64 } else { 0 }, max_output_bytes: None, response: None, request, configuration, execution: None, configuration_location: if is_discovery { "none" } else { "argv-and-environment" }.into() }
        }).chain(informational_contracts()).collect(),
    }
}
/// Discovery syntax is deliberately exact, unlike operational commands with globals.
pub fn discovery_syntax(args: &[std::ffi::OsString]) -> bool {
    let operation = OPERATIONS
        .iter()
        .find(|op| op.name == "describe")
        .expect("discovery operation");
    args.len() == operation.invocation.len() + 1
        && args
            .iter()
            .skip(1)
            .zip(operation.invocation)
            .all(|(arg, expected)| arg == OsStr::new(expected))
}

/// Identify the selected root subcommand without evaluating any configuration.
/// Global option values named "describe" are not subcommands.
pub fn selects_discovery(args: &[std::ffi::OsString]) -> bool {
    let mut values = args.iter().skip(1);
    while let Some(value) = values.next() {
        if GLOBALS
            .iter()
            .any(|f| value == OsStr::new(&format!("--{}", f.long.expect("global flag"))))
        {
            let _ = values.next();
        } else if !value.as_encoded_bytes().starts_with(b"-") {
            return value == OsStr::new("describe");
        }
    }
    false
}

fn informational_configuration() -> Value {
    let mut configuration = schema(&[]);
    for field in GLOBALS {
        configuration["properties"][field.name] = field.schema_with_setup(false);
    }
    configuration
}

// These operations are implemented by clap itself, so project its built definitions
// rather than constructing another help/version parser or validator.
fn informational_contracts() -> Vec<Contract> {
    let mut cli = command();
    cli.build();
    let mut contracts = Vec::new();
    for id in ["help", "version"] {
        let arg = cli
            .get_arguments()
            .find(|arg| arg.get_id() == id)
            .expect("clap information flag");
        let long = arg.get_long().expect("long information flag");
        let description = if id == "help" {
            "Display clap-generated help and exit without runtime effects. --help/-h also applies to each subcommand; 'help [command]' displays command help."
        } else {
            "Display build version and exit without runtime effects. Root --version/-V is informational only."
        };
        let property = json!({"type":"boolean", "const":true, "description":description, "x-mrc-sensitive":false, "x-mrc-input-location":"argv", "x-mrc-cli":{"flag":format!("--{long}"), "short":arg.get_short().map(|c| format!("-{c}"))}});
        let mut request = schema(&[]);
        request["properties"][id] = property;
        request["required"] = json!([id]);
        request["description"] = description.into();
        let configuration = informational_configuration();
        for field in GLOBALS {
            request["properties"][field.name] = configuration["properties"][field.name].clone();
        }
        contracts.push(Contract {
            owner: Some("auth".into()),
            id: id.into(),
            version: 1,
            invocation: vec![format!("--{long}")],
            transport: "argv-text-stdout".into(),
            max_input_bytes: 0,
            max_output_bytes: None,
            response: None,
            request,
            configuration,
            execution: None, configuration_location: "argv".into(),
        });
    }
    let help = cli.find_subcommand("help").expect("clap help subcommand");
    let mut request = schema(&[]);
    request["description"] =
        "Display help only, without runtime effects; omission displays root help.".into();
    request["properties"]["command"] = json!({"type":"array", "items":{"type":"string", "enum":help.get_subcommands().map(|c| c.get_name()).collect::<Vec<_>>()}, "description":help.get_about().map(|h| h.to_string()).unwrap_or_default(), "x-mrc-sensitive":false, "x-mrc-input-location":"argv", "x-mrc-cli":{"position":Some(1), "variadic":true}, "x-mrc-runtime-constraints":[{"id":"clap-help-command-path", "description":"Clap resolves this path through known subcommands; invalid or excessive nesting fails. Omission displays root help."}]});
    let configuration = informational_configuration();
    for field in GLOBALS {
        request["properties"][field.name] = configuration["properties"][field.name].clone();
    }
    request["x-mrc-runtime-constraints"] = json!([{"id":"informational-globals", "description":"Global options supplied before help are ignored. The generated help command otherwise accepts a command path, not operational arguments."}]);
    contracts.push(Contract {
        owner: Some("auth".into()),
        id: "help-command".into(),
        version: 1,
        invocation: vec!["help".into()],
        transport: "argv-text-stdout".into(),
        max_input_bytes: 0,
        max_output_bytes: None,
        response: None,
        request,
        configuration,
        execution: None, configuration_location: "argv".into(),
    });
    contracts
}

/// Shared description for the same executable machine input and discovery schema.
pub(crate) fn command_description(name:&str)->Option<&'static str> {
    OPERATIONS.iter().find(|operation|operation.name==name).map(|operation|operation.description)
}
