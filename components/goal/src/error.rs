use serde::Serialize;
#[derive(Debug, Serialize)]
pub struct Error {
    #[serde(skip)] pub facts:serde_json::Map<String,serde_json::Value>,
    #[serde(skip)] pub prior:Vec<Error>,
    #[serde(skip)] pub causes:Vec<String>,
    #[serde(skip)] pub dependencies:Vec<mrc_discovery_protocol::report::ObservationRef>,
    pub code: &'static str,
    pub message: String,
    #[serde(skip)] pub uncertain: bool,
    #[serde(skip)] pub effects: Option<serde_json::Value>,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {facts:Default::default(),prior:Vec::new(),causes:Vec::new(),dependencies:Vec::new(),code,
            message: message.into(), uncertain: false, effects: None,
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message)
    }

}
impl From<rusqlite::Error> for Error {
 fn from(error:rusqlite::Error)->Self {
  let mut e=Self::new("database_error","SQLite operation failed");
  let mut native=serde_json::json!({"library":"rusqlite","message":error.to_string(),"variant":format!("{error:?}")});
  if let rusqlite::Error::SqliteFailure(sqlite,message)=&error {
   native["code"]=serde_json::json!(format!("{:?}",sqlite.code));
   native["primary_code"]=serde_json::json!(sqlite.extended_code & 255);
   native["extended_code"]=serde_json::json!(sqlite.extended_code);
   if let Some(message)=message {native["sqlite_message"]=serde_json::json!(message);}
   if sqlite.code==rusqlite::ErrorCode::ConstraintViolation {e.code="conflict";}
  }
  e.facts.insert("native".into(),native);e
 }
}
impl Error {
 pub fn native(mut self,error:std::io::Error)->Self{self.facts.extend(mrc_reporting::io_facts(&error));self}
 pub fn phase(mut self,phase:&str)->Self{self.facts.insert("phase".into(),serde_json::json!(phase));self}
}

impl From<mrc_discovery_protocol::validation::Invalid> for Error {
 fn from(error: mrc_discovery_protocol::validation::Invalid) -> Self { Self::invalid(error.0) }
}

impl From<mrc_reporting::sqlite::Failure> for Error {
 fn from(error:mrc_reporting::sqlite::Failure)->Self {let mut owned=Self::from(error.native);owned.facts.extend(error.facts);owned}
}
