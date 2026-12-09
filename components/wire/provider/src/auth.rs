//! Auth machine requests and products. Storage selection, authentication and
//! expiry decisions belong to Auth and its callers, not this protocol module.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use crate::{component, validation::{Invalid, Validate}};

mod account_data;
pub use account_data::*;

/// Credential acquisition method, owned and interpreted by Auth.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoginMethod { #[default] Dynamic, Codex }

pub const MAX_REQUEST_BYTES: usize = 65_536;
pub const MAX_RESPONSE_BYTES: usize = 2_097_152;
pub const MAX_ACCOUNT_ID_BYTES: usize = 256;

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountInput { #[schemars(schema_with = "account_id_schema")] pub account_id: String }
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum Input { Query(AccountQueryInput), Default(DefaultInput), Rename(RenameInput), Account(AccountInput), Empty(Empty) }
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_default)]
pub struct DefaultInput { #[serde(deserialize_with = "required_nullable")] pub default_account: Option<String> }
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_name)]
pub struct RenameInput { #[schemars(schema_with = "account_id_schema")] pub account_id: String, #[serde(deserialize_with = "required_nullable")] #[schemars(schema_with = "optional_name_schema")] pub name: Option<String> }
pub fn valid_name(name: &str) -> bool { !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control) }
#[derive(Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub directory: String,
}
/// Operations retain their existing serialized names in the common envelope.
#[derive(Debug, PartialEq, Eq)]
pub enum Operation {
    AccountQuery(AccountQueryInput),
    Status,
    DefaultGet,
    AccountDefaultGet,
    AccountDefaultSet { account_id: Option<String> },
    DefaultSet { account_id: Option<String> },
    Rename { account_id: String, name: Option<String> },
    Check { account_id: String },
    Credentials { account_id: String },
    Logout { account_id: String },
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Request(pub component::Request<Input, Config>);
impl Request {
    pub fn credentials(trace_id: crate::TraceId, account_id: String, directory:String) -> Self {
        Self(component::Request { mailbox:None,
            trace_id, protocol: component::ComponentProtocol::Component, version: 1,
            operation: "credentials".into(), input: Input::Account(AccountInput { account_id }),
            config: Config{directory}, request_id: None, output_targets: vec![], result_delivery: Default::default(),
        })
    }
    /// Extract an operation only after validating the shared request contract.
    pub fn operation(&self) -> Result<Operation, Invalid> {
        self.validate()?;
        let account = || match &self.0.input {
            Input::Account(input) => input.account_id.clone(),
            Input::Query(_) | Input::Empty(_) | Input::Rename(_) | Input::Default(_) => unreachable!("validated Auth input"),
        };
        Ok(match self.0.operation.as_str() {
            "account_query" => match &self.0.input { Input::Query(i) => Operation::AccountQuery(i.clone()), _ => unreachable!("validated query") },
            "status" => Operation::Status,
            "default_get" => Operation::DefaultGet,
            "account_default_get" => Operation::AccountDefaultGet,
            "account_default_set" => match &self.0.input { Input::Default(i) => Operation::AccountDefaultSet { account_id: i.default_account.clone() }, _ => unreachable!("validated default") },
            "default_set" => match &self.0.input { Input::Default(i) => Operation::DefaultSet { account_id: i.default_account.clone() }, _ => unreachable!("validated default") },
            "rename" => match &self.0.input { Input::Rename(i) => Operation::Rename { account_id: i.account_id.clone(), name: i.name.clone() }, _ => unreachable!("validated rename") },
            "check" => Operation::Check { account_id: account() },
            "credentials" => Operation::Credentials { account_id: account() },
            "logout" => Operation::Logout { account_id: account() },
            _ => unreachable!("validated Auth operation"),
        })
    }
}
pub fn valid_account_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_ACCOUNT_ID_BYTES && !value.chars().any(char::is_control)
}
/// Syntactic protected-directory shape only; no filesystem queries.
pub fn valid_directory(path: &std::path::Path) -> bool {
    path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0)
        && !path.components().any(|part| matches!(part, std::path::Component::ParentDir))
}
impl Validate for Request {
    fn validate(&self) -> Result<(), Invalid> {
        self.0.validate()?;
        match (self.0.operation.as_str(), &self.0.input) {
            ("account_query", Input::Query(i)) => i.validate()?,
            ("status" | "default_get" | "account_default_get", Input::Empty(_)) => {},
            ("default_set" | "account_default_set", Input::Default(i)) if i.default_account.as_deref().is_none_or(valid_account_id) => {},
            ("rename", Input::Rename(i)) if valid_account_id(&i.account_id) && i.name.as_deref().is_none_or(valid_name) => {},
            ("check" | "credentials" | "logout", Input::Account(input)) if valid_account_id(&input.account_id) => {},
            _ => return Err(Invalid("invalid Auth operation or input")),
        }
        if !valid_directory(std::path::Path::new(&self.0.config.directory)) {
            return Err(Invalid("invalid Auth directory shape"));
        }
        Ok(())
    }
}
/// No Debug implementation: credential-bearing products must not expose tokens
/// through diagnostic formatting. Owners remain responsible for secret lifetime.
#[derive(Serialize, Deserialize, zeroize::Zeroize, zeroize::ZeroizeOnDrop, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialResult {
    #[schemars(schema_with = "account_id_schema")] pub account_id: String,
    #[schemars(length(min = 1), extend("x-mrc-sensitive" = true))]
    pub access_token: String,
    pub expires_at: u64,
}
impl Validate for CredentialResult {
    fn validate(&self) -> Result<(), Invalid> {
        if !valid_account_id(&self.account_id) || self.access_token.is_empty()
            || self.access_token.chars().any(char::is_control) {
            return Err(Invalid("invalid Auth credentials shape"));
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct CredentialProduct(pub component::Product<CredentialResult>);
impl Validate for CredentialProduct {
    fn validate(&self) -> Result<(), Invalid> { self.0.validate() }
}

/// Reported account state. Determining expiry and permissions remains Auth work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    Authenticated,
    RefreshRequired,
    RefreshUncertain,
    PlanPermissionDisabled,
    AuthenticationRequired,
}
impl std::fmt::Display for AccountState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Authenticated => "authenticated",
            Self::RefreshRequired => "refresh_required",
            Self::RefreshUncertain => "refresh_uncertain",
            Self::PlanPermissionDisabled => "plan_permission_disabled",
            Self::AuthenticationRequired => "authentication_required",
        })
    }
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_nullable_fields)]
pub struct AccountStatus {
    #[serde(default)]
    pub method: LoginMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "optional_name_schema")] pub name: Option<String>,
    #[schemars(schema_with = "account_id_schema")] pub account_id: String,
    pub client_id: String,
    pub subject: String,
    // Both fields are required on the wire, but may explicitly be null.
    #[serde(deserialize_with = "required_nullable")]
    #[schemars(with = "Option<String>")]
    pub email: Option<String>,
    pub state: AccountState,
    #[serde(deserialize_with = "required_nullable")]
    #[schemars(with = "Option<u64>")]
    pub expires_at: Option<u64>,
}
fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where D: serde::Deserializer<'de>, T: Deserialize<'de> {
    Option::<T>::deserialize(deserializer)
}
impl Validate for AccountStatus {
    fn validate(&self) -> Result<(), Invalid> {
        if !valid_account_id(&self.account_id) || self.name.as_deref().is_some_and(|n| !valid_name(n)) { return Err(Invalid("invalid Auth account metadata")); }
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = required_default)]
pub struct DefaultResult { #[serde(deserialize_with = "required_nullable")] pub default_account: Option<String> }
impl Validate for DefaultResult { fn validate(&self) -> Result<(), Invalid> { if self.default_account.as_deref().is_some_and(|id| !valid_account_id(id)) { return Err(Invalid("invalid default account")); } Ok(()) } }
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatusResult { pub accounts: Vec<AccountStatus> }
impl Validate for StatusResult {
    fn validate(&self) -> Result<(), Invalid> {
        for account in &self.accounts { account.validate()?; }
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckResult {
    #[schemars(schema_with = "account_id_schema")] pub account_id: String,
    #[schemars(extend("const" = true))]
    pub usable: bool,
    pub expires_at: u64,
}
impl Validate for CheckResult {
    fn validate(&self) -> Result<(), Invalid> {
        if !valid_account_id(&self.account_id) || !self.usable {
            return Err(Invalid("invalid Auth check product"));
        }
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogoutResult {
    #[schemars(schema_with = "account_id_schema")] pub account_id: String,
    #[schemars(extend("const" = true))]
    pub local_tokens_cleared: bool,
    #[schemars(extend("const" = true))]
    pub remote_revocation_confirmed: bool,
}
impl Validate for LogoutResult {
    fn validate(&self) -> Result<(), Invalid> {
        if !valid_account_id(&self.account_id) || !self.local_tokens_cleared || !self.remote_revocation_confirmed {
            return Err(Invalid("invalid Auth logout product"));
        }
        Ok(())
    }
}
/// Only successful machine products. Partial logout facts belong in error details.
/// No Debug: one variant contains credentials.
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum MachineResult {
    AccountData(AccountData),
    Default(DefaultResult),
    Status(StatusResult),
    Rename(AccountStatus),
    Credentials(CredentialResult),
    Check(CheckResult),
    Logout(LogoutResult),
}
impl Validate for MachineResult {
    fn validate(&self) -> Result<(), Invalid> {
        match self {
            Self::AccountData(result) => result.validate(),
            Self::Default(result) => result.validate(),
            Self::Status(result) => result.validate(),
            Self::Rename(result) => result.validate(),
            Self::Credentials(result) => result.validate(),
            Self::Check(result) => result.validate(),
            Self::Logout(result) => result.validate(),
        }
    }
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct MachineProduct(pub component::Product<MachineResult>);
impl Validate for MachineProduct {
    fn validate(&self) -> Result<(), Invalid> { self.0.validate() }
}

fn account_id_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    json!({"type":"string","minLength":1,"x-mrc-max-utf8-bytes":MAX_ACCOUNT_ID_BYTES,
        "x-mrc-control-characters":false}).try_into().expect("account schema")
}
pub fn account_schema() -> Value {
    serde_json::to_value(account_id_schema(&mut schemars::SchemaGenerator::default())).expect("account schema")
}
fn required_nullable_fields(schema: &mut schemars::Schema) {
    // Serde requires these fields despite their nullable Option representation.
    let required = schema.ensure_object().entry("required").or_insert(json!([])).as_array_mut().expect("required fields");
    for field in ["email", "expires_at"] {
        if !required.contains(&json!(field)) { required.push(json!(field)); }
    }
}
/// Machine operation projection. Auth owns terminal-login CLI contracts.
pub fn request_schema(operation: &str) -> Option<Value> {
    let mut schema = match operation {
        "account_query" => crate::schemas::generated::<component::Request<AccountQueryInput, Config>>(),
        "status" | "default_get" | "account_default_get" => crate::schemas::generated::<component::Request<Empty, Config>>(),
        "default_set" | "account_default_set" => crate::schemas::generated::<component::Request<DefaultInput, Config>>(),
        "rename" => crate::schemas::generated::<component::Request<RenameInput, Config>>(),
        "check" | "credentials" | "logout" => crate::schemas::generated::<component::Request<AccountInput, Config>>(),
        _ => return None,
    };
    schema["properties"]["operation"]["const"] = json!(operation);
    Some(schema)
}
pub fn product_schema(operation: &str) -> Value {
    match operation {
        "account_query" => crate::schemas::generated::<component::Product<AccountData>>(),
        "default_get" | "default_set" | "account_default_get" | "account_default_set" => crate::schemas::generated::<component::Product<DefaultResult>>(),
        "status" => crate::schemas::generated::<component::Product<StatusResult>>(),
        "rename" => crate::schemas::generated::<component::Product<AccountStatus>>(),
        "credentials" => crate::schemas::generated::<CredentialProduct>(),
        "check" => crate::schemas::generated::<component::Product<CheckResult>>(),
        "logout" => crate::schemas::generated::<component::Product<LogoutResult>>(),
        _ => panic!("unknown Auth machine operation"),
    }
}

fn optional_name_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    json!({"anyOf":[{"type":"null"},{"type":"string","minLength":1,"x-mrc-max-utf8-bytes":128,"x-mrc-control-characters":false,"x-mrc-nonblank":true}]}).try_into().expect("name schema")
}
fn required_name(schema: &mut schemars::Schema) {
    let required = schema.ensure_object().entry("required").or_insert(json!([])).as_array_mut().expect("required fields");
    if !required.contains(&json!("name")) { required.push(json!("name")); }
}
#[cfg(test)]
mod profile_name_tests {
    use super::*;
    #[test]
    fn rename_is_strict_and_name_is_optional_in_old_status() {
        let base = json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"rename","input":{"account_id":"id","name":"Work"},"config":{"directory":"/test/auth"}});
        let request: Request = serde_json::from_value(base.clone()).unwrap();
        assert!(matches!(request.operation().unwrap(), Operation::Rename { name: Some(_), .. }));
        for name in [json!(""), json!("  "), json!("bad\nname"), json!("a".repeat(129))] {
            let mut value = base.clone(); value["input"]["name"] = name;
            assert!(serde_json::from_value::<Request>(value).unwrap().validate().is_err());
        }
        let mut value = base.clone(); value["input"].as_object_mut().unwrap().remove("name");
        assert!(crate::codec::decode::<Request>(&serde_json::to_vec(&value).unwrap(), MAX_REQUEST_BYTES).is_err());
        let mut value = base; value["input"]["name"] = Value::Null;
        assert!(serde_json::from_value::<Request>(value).unwrap().validate().is_ok());
        let old: AccountStatus = serde_json::from_value(json!({"account_id":"id","client_id":"client","subject":"subject","email":null,"state":"authenticated","expires_at":null})).unwrap();
        assert!(old.name.is_none());
    }
}

fn required_default(schema: &mut schemars::Schema) {
    let required = schema.ensure_object().entry("required").or_insert(json!([])).as_array_mut().expect("required fields");
    if !required.contains(&json!("default_account")) { required.push(json!("default_account")); }
}

#[cfg(test)]
mod default_tests {
    use super::*;
    #[test]
    fn explicit_default_selection_and_nullable_result_contract() {
        let base = json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"default_set","input":{"default_account":null},"config":{"directory":"/test/auth"}});
        let request: Request = serde_json::from_value(base.clone()).unwrap();
        assert!(matches!(request.operation().unwrap(), Operation::DefaultSet { account_id: None }));
        let mut missing = base.clone(); missing["input"] = json!({});
        assert!(serde_json::from_value::<Request>(missing).unwrap().validate().is_err());
        assert!(serde_json::from_value::<DefaultResult>(json!({})).is_err());
        let schema = request_schema("default_set").unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&base));
        let mut missing = base; missing["input"] = json!({});
        assert!(!validator.is_valid(&missing));
    }
}

#[derive(Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CredentialSource {
    #[serde(default,skip_serializing_if="Option::is_none")] pub directory:Option<String>,
    pub endpoint: super::invocation::Endpoint,
    pub account_id: String,
}
impl Validate for CredentialSource {
    fn validate(&self) -> Result<(), Invalid> {
        self.endpoint.validate()?;
        if let Some(directory) = &self.directory { super::invocation::absolute(directory)?; }
        crate::validation::identifier(&self.account_id)
    }
}
