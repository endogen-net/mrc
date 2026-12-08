fn main() {
    if let Err(code) = mrc_invocation::observation::initialize("mrc-tool-artifact", env!("CARGO_PKG_VERSION")) { std::process::exit(code); }
    let code = mrc_tool_artifact::serve();
    std::process::exit(if mrc_reporting::delivery_failed() { 3 } else { code });
}
