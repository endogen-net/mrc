//! Auth-owned native facts. Credential-bearing representations are never copied.
use crate::AuthError;
use serde_json::{json, Map, Value};
impl AuthError {
    /// Public explanation composed only from Auth-owned classifications, never
    /// endpoint bodies, native messages or credential-bearing evidence.
    pub fn public_message(&self) -> String {
        if let Self::Evidence { facts, prior, .. } = self {
            if self.category() == &Self::Network && (facts.get("phase").and_then(Value::as_str) == Some("token_request")
                || (facts.get("phase").and_then(Value::as_str) == Some("provider_request") && facts.contains_key("grant"))) {
                return match (facts.get("timeout").and_then(Value::as_bool), facts.get("connect").and_then(Value::as_bool)) {
                    (Some(true), Some(true)) => "Authentication could not complete: token-endpoint connection timed out",
                    (Some(true), _) => "Authentication could not complete: token request timed out",
                    (_, Some(true)) => "Authentication could not complete: token-endpoint connection failed",
                    _ => "Authentication could not complete: token request failed",
                }.into();
            }
            if matches!(self.category(), Self::RefreshUncertain | Self::AuthorizationUncertain) {
                if let Some(cause) = prior.first() {
                    return format!("{}: {}", self.category(), cause.public_message());
                }
            }
            if self.category() == &Self::Network && facts.get("phase").and_then(Value::as_str) == Some("token_response") {
                if let Some(status) = facts.get("http_status").and_then(Value::as_u64) {
                    return format!("Authentication could not complete: token endpoint returned HTTP {status}");
                }
            }
        }
        self.category().to_string()
    }
    pub fn category(&self) -> &Self { match self { Self::Evidence { category, .. } => category.category(), value => value } }
    pub fn with_facts(self, facts: Map<String,Value>) -> Self {
        match self { Self::Evidence { category, facts:mut owned, prior } => { owned.extend(facts); Self::Evidence { category, facts:owned, prior } },
            category => Self::Evidence { category:Box::new(category), facts, prior:Vec::new() } }
    }
    pub fn caused_by(self, error: Self) -> Self {
        match self { Self::Evidence { category, facts, mut prior } => { prior.push(error); Self::Evidence {category,facts,prior} },
            category => Self::Evidence {category:Box::new(category),facts:Map::new(),prior:vec![error]} }
    }
    pub fn io(self, error: &std::io::Error, phase:&str, path:Option<&std::path::Path>) -> Self {
        let mut facts=mrc_reporting::io_facts(error); facts.insert("phase".into(),json!(phase));
        if let Some(path)=path {facts.insert("path".into(),json!(path));} self.with_facts(facts)
    }
    /// Only for native errors whose representation cannot include input/credentials.
    pub fn safe_native(self, error:&dyn std::error::Error, phase:&str) -> Self {
        self.with_facts(json!({"phase":phase,"native":{"message":error.to_string()}}).as_object().unwrap().clone())
    }
    pub fn json_error(self, error:&serde_json::Error, phase:&str) -> Self {
        self.with_facts(json!({"phase":phase,"native":{"library":"serde_json","category":format!("{:?}",error.classify()),"line":error.line(),"column":error.column()},"coverage":{"input":"excluded_credentials","native_message":"excluded_may_contain_input"}}).as_object().unwrap().clone())
    }
    pub fn network(self, error:reqwest::Error, phase:&str) -> Self {
        let endpoint=error.url().map(|url|{let mut binding=url.clone();let _=binding.set_username("");let _=binding.set_password(None);binding.set_query(None);binding.set_fragment(None);binding.to_string()});
        let mut facts=json!({"phase":phase,"endpoint":endpoint,"timeout":error.is_timeout(),"connect":error.is_connect(),"request":error.is_request(),"body":error.is_body(),"decode":error.is_decode(),"coverage":{"url_query":"excluded_credentials","request_body":"excluded_credentials","response_body":"excluded_credentials"}}).as_object().unwrap().clone();
        // Hyper/TLS/I/O source chains have transport facts; JSON bodies are never
        // decoded through reqwest's JSON-error path in Auth.
        facts.extend(mrc_reporting::native_facts(&error.without_url()));self.with_facts(facts)
    }

    pub fn identity_error(self,error:&jsonwebtoken::errors::Error,phase:&str)->Self {
        // The JSON variant can contain a credential value. Retain its variant and
        // decoder position, never its Display payload or the token under validation.
        let kind=format!("{:?}",error.kind());let variant=kind.split(['(', '{']).next().unwrap_or("Unknown").trim();
        let mut facts=json!({"phase":phase,"native":{"library":"jsonwebtoken","variant":variant},"coverage":{"token":"excluded_credentials","native_payload":"excluded_may_contain_claims"}});
        if let jsonwebtoken::errors::ErrorKind::Json(error)=error.kind(){facts["native"]["line"]=json!(error.line());facts["native"]["column"]=json!(error.column());facts["native"]["category"]=json!(format!("{:?}",error.classify()));}
        self.with_facts(facts.as_object().unwrap().clone())
    }
    pub fn report_evidence(&self,context:&mrc_reporting::Context)->std::io::Result<Option<String>> {
        if let Self::Evidence {facts,prior,..}=self {
            let mut causes=Vec::new();for error in prior {causes.push(error.report_observation(context)?);}
            let mut header=context.header(mrc_reporting::report::Level::Error,mrc_reporting::report::Disposition::Observation,"auth_native_failure",self.public_message(),facts.clone())?;
            if !causes.is_empty(){header.causes=Some(causes);}return Ok(Some(context.emit(header)?.id().into()));
        } Ok(None)
    }
    pub fn report_observation(&self,context:&mrc_reporting::Context)->std::io::Result<String> {
        if let Some(id)=self.report_evidence(context)? {return Ok(id);}
        Ok(context.error("auth_operation_failed",&self.to_string(),Map::new(),None,false)?.id().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[derive(Clone)] struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl Write for Capture {fn write(&mut self,bytes:&[u8])->std::io::Result<usize>{self.0.lock().unwrap().extend_from_slice(bytes);Ok(bytes.len())}fn flush(&mut self)->std::io::Result<()>{Ok(())}}
    #[test]
    fn public_explanation_preserves_classification_without_native_payload() {
        let error=AuthError::Network.with_facts(json!({"phase":"token_request","timeout":true,"connect":true,"native":"synthetic-secret"}).as_object().unwrap().clone());
        assert_eq!(error.public_message(), "Authentication could not complete: token-endpoint connection timed out");
        let wrapped=AuthError::RefreshUncertain.caused_by(error);
        assert!(wrapped.public_message().contains("connection timed out"));
        assert!(!wrapped.public_message().contains("synthetic-secret"));
        assert!(!AuthError::ReauthenticationRequired.public_message().contains("timed out"));
    }
    #[test]
    fn native_storage_cause_survives_uncertain_publication_and_is_linked() {
        let capture=Capture(Default::default());
        let context=mrc_reporting::Reporter::with_writer("mrc-auth","test",capture.clone()).context(None,Some("external-root".into()),Some("save".into()));
        let primary=AuthError::Storage.io(&std::io::Error::from_raw_os_error(libc::ENOSPC),"write_credential_staging",Some(std::path::Path::new("/private/auth")));
        let error=AuthError::PersistenceUncertain.caused_by(primary);
        assert_eq!(error.category(),&AuthError::PersistenceUncertain);
        let last=error.report_evidence(&context).unwrap().unwrap();
        let bytes=capture.0.lock().unwrap();
        let reports:Vec<Value>=bytes.split(|b|*b==b'\n').filter(|b|!b.is_empty()).map(|b|serde_json::from_slice(b).unwrap()).collect();
        assert_eq!(reports.len(),2);assert_eq!(reports[0]["facts"]["native"]["errno"],libc::ENOSPC);
        assert_eq!(reports[0]["facts"]["path"],"/private/auth");assert_eq!(reports[1]["causes"][0],reports[0]["report_id"]);
        assert_eq!(reports[1]["report_id"],last);assert_eq!(reports[0]["request_id"],"external-root");
    }
    #[test]
    fn credential_json_failure_retains_position_without_echoing_value() {
        let error=serde_json::from_str::<u64>("\"synthetic-secret-token\"").unwrap_err();
        assert!(error.to_string().contains("synthetic-secret-token"));
        let owned=AuthError::TokenResponse.json_error(&error,"decode_token_response");
        let AuthError::Evidence{facts,..}=owned else{panic!("native evidence absent")};
        let text=serde_json::to_string(&facts).unwrap();assert!(!text.contains("synthetic-secret-token"));
        assert_eq!(facts["native"]["line"],1);assert_eq!(facts["coverage"]["input"],"excluded_credentials");
    }
}
