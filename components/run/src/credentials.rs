//! Resolve the fixed account through the shared Auth public client.
use crate::core_contract::Failure;
use protocol::TraceId;
use mrc_wire_session::run::CredentialSource;
use mrc_wire_provider::turn::Credentials;
use tokio_util::sync::CancellationToken;
pub(crate) async fn obtain(source:&CredentialSource,trace:TraceId,output_targets:&[protocol::output::Target],cancel:&CancellationToken)->Result<Credentials,Failure>{
 let context=mrc_reporting::Reporter::new("mrc-run",env!("CARGO_PKG_VERSION")).context(Some(trace),None,None);
 mrc_auth_client::obtain(source,trace,output_targets,cancel,&context).await
}
