mod contract;
use mrc_tool_runtime::dependency;
mod observation;
mod output;
mod discovery;
mod publication;
mod records;
mod runtime {
    pub fn invoke(call: super::dependency::Call) -> serde_json::Value {
        match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt.block_on(mrc_tool_runtime::invoke_async(call, super::session::cancelled)),
            Err(_) => super::output::failure("failed", "dependency_io_failed", false),
        }
    }
}
mod session;
const CLIENT: bool = false;
fn main() {
    if let Err(code) =
        mrc_invocation::observation::initialize("mrc-tool-runtime", env!("CARGO_PKG_VERSION"))
    {
        std::process::exit(code);
    }
    let code = session::serve();
    std::process::exit(if mrc_reporting::delivery_failed() {
        3
    } else {
        code
    });
}
