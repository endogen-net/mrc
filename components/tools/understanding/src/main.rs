fn main() {
    if let Err(code) = mrc_invocation::observation::initialize("mrc-tool-understanding", env!("CARGO_PKG_VERSION")) { std::process::exit(code); }
    let code = mrc_tool_understanding::serve();
    std::process::exit(if mrc_reporting::delivery_failed() { 3 } else { code });
}
