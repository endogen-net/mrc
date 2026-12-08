//! Queue-owned facts survive until delivery, including secondary cleanup failures.
use serde::Serialize;
use serde_json::{Value,json};
#[derive(Debug, Serialize)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
    #[serde(skip)] pub uncertain: bool,
    #[serde(skip)] pub effects: Option<Value>,
    #[serde(skip)] pub facts: serde_json::Map<String,Value>,
    #[serde(skip)] pub prior: Vec<Error>,
}
impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code,message:message.into(),uncertain:false,effects:None,facts:Default::default(),prior:Vec::new() }
    }
    pub fn invalid(message: impl Into<String>) -> Self { Self::new("invalid_request",message) }
    pub fn io(code:&'static str,error:std::io::Error,phase:&str)->Self {
        let mut e=Self::new(code,"Native filesystem operation failed");
        e.facts=mrc_reporting::io_facts(&error);e.facts.insert("phase".into(),json!(phase));e
    }
}
impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        let code=match &error {
            rusqlite::Error::SqliteFailure(e,_) if e.code==rusqlite::ErrorCode::ConstraintViolation=>"conflict",
            _=>"database_error",
        };
        let mut e=Self::new(code,"SQLite operation failed");
        let mut native=json!({"library":"rusqlite","message":error.to_string(),"variant":format!("{error:?}")});
        if let rusqlite::Error::SqliteFailure(sqlite,message)=&error {
            native["code"]=json!(format!("{:?}",sqlite.code));
            native["extended_code"]=json!(sqlite.extended_code);
            native["primary_code"]=json!(sqlite.extended_code & 255);
            if let Some(message)=message {native["sqlite_message"]=json!(message);}
        }
        e.facts.insert("native".into(),native);e
    }
}
impl From<mrc_discovery_protocol::validation::Invalid> for Error {
 fn from(error:mrc_discovery_protocol::validation::Invalid)->Self{Self::invalid(error.0)}
}
