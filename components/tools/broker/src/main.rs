fn main() {
    if let Err(code) = mrc_invocation::observation::initialize("mrc-tool-broker", env!("CARGO_PKG_VERSION")) { std::process::exit(code); }
    let code = mrc_tool_broker::serve();
    std::process::exit(if mrc_reporting::delivery_failed() { 3 } else { code });
}
