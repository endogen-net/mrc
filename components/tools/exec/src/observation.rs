use mrc_discovery_protocol::{output::{Target,Kind},TraceId};
pub struct Publisher {publisher:crate::publication::Publisher,instance_id:String}
pub async fn connect(targets:&[Target],trace:TraceId)->Option<Publisher>{
 let instance_id=mrc_reporting::instance_id().to_owned();Some(Publisher{publisher:crate::publication::Publisher::new(targets,trace,"mrc-tool-exec",&instance_id),instance_id})
}
impl Publisher {
 pub fn instance_id(&self)->&str {&self.instance_id}
 pub fn emit(&mut self,payload:serde_json::Value){self.publisher.emit(Kind::Diagnostic,&payload);}
}
/// Project only tool-owned fixed codes and scalar settlement/output facts.
/// The response is constructed locally, never decoded from shell output.
pub fn outcome(response: &crate::outcome::Response) -> serde_json::Value {
    use serde_json::json;
    let output = response.result.as_ref().unwrap_or(&serde_json::Value::Null);
    let complete = |name: &str| -> Option<bool> {
        let stream = output.get(name)?;
        Some(
            stream["eof"] == true
                && stream["read_error"].is_null()
                && (stream["retained"].is_null() || stream["retained"]["complete"] == true),
        )
    };
    json!({
        "event":"outcome", "status":response.status,
        "error":response.error.as_ref().map(|e| &e.code),
        "process_settled":output.get("process_settled"),
        "command_success":output.get("command_success"),
        "exit_code":output.get("exit_code"), "signal":output.get("signal"),
        "stdout_complete":complete("stdout"), "stderr_complete":complete("stderr")
    })
}
