//! Auth emits its own bounded safe facts; credentials never enter this output.
use mrc_discovery_protocol::{output::{Target,Selection,Kind},validation::Validate};
pub(super) fn validate(path:&std::path::Path)->Result<Vec<Target>,()> {
 let target=Target{producer_sockets:Default::default(), id:"auth-cli".into(),socket_path:path.to_str().ok_or(())?.into(),select:Selection{kinds:vec![Kind::Diagnostic],components:vec!["mrc-auth".into()], surfaces:vec![], fields:vec![]}};
 target.validate().map_err(|_|())?;Ok(vec![target])
}
pub(super) struct Publisher {publisher:mrc_auth::publication::Publisher,instance_id:String}
pub(super) async fn connect(targets:&[Target],trace:mrc_discovery_protocol::TraceId)->Option<Publisher>{
 let instance_id=mrc_reporting::instance_id().to_owned();Some(Publisher{publisher:mrc_auth::publication::Publisher::new(targets,trace,"mrc-auth",&instance_id),instance_id})
}
// Only fixed CLI operation names and locally defined error codes enter payloads.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    AccountQuery,
    Login,
    Rename,
    Default,
    Status,
    Logout,
    Credentials,
    Check,
}

#[derive(serde::Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Payload {
    Started {
        operation: Operation,
    },
    Outcome {
        operation: Operation,
        status: &'static str,
        error_code: Option<&'static str>,
    },
}

impl Publisher {
 pub fn instance_id(&self)->&str {&self.instance_id}
 pub(super) fn started(&mut self,operation:Operation){self.publisher.emit(Kind::Diagnostic,&Payload::Started{operation});}
 pub(super) fn finished(&mut self,operation:Operation,result:&mrc_auth::Result<()>) {self.publisher.emit(Kind::Diagnostic,&Payload::Outcome{operation,status:if result.is_ok(){"completed"}else{"failed"},error_code:result.as_ref().err().map(super::error_code)});}
}
