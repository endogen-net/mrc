mod clock;
mod assembly;
mod conversation;
mod contract;
mod core;
mod delivery;
mod dependency;
mod domain;
mod records;
mod session;
mod sources;

const HELP: &str = "mrc-context 0.1.0 (read-only bounded context)\n\nUsage:\n  mrc-context describe --json\n  mrc-context invoke\n  mrc-context --help\n  mrc-context --version\n\nMachine exits: 0 success; 1 production failure; 2 input rejection; 3 delivery failure.\n";

fn main() -> std::process::ExitCode {
 if let Err(code)=mrc_invocation::observation::initialize("mrc-context",env!("CARGO_PKG_VERSION")){std::process::exit(code);}

    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN); }
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let matches = |expected: &[&str]| arguments.iter().map(|s| s.as_os_str())
        .eq(expected.iter().map(std::ffi::OsStr::new));
    let result = if matches(&["describe", "--json"]) {
        serde_json::to_vec(&contract::discovery()).map_err(std::io::Error::from).and_then(|mut bytes| {
            if bytes.len() > contract::MAX_OUTPUT { return Err(std::io::Error::other("discovery exceeds bound")); }
            bytes.push(b'\n');
            delivery::stdout(&bytes)
        })
    } else if matches(&["--help"]) {
        delivery::stdout(HELP.as_bytes())
    } else if matches(&["--version"]) {
        delivery::stdout(concat!("mrc-context ", env!("CARGO_PKG_VERSION"), "\n").as_bytes())
    } else if matches(&["invoke"]) {
        let code=session::run();return std::process::ExitCode::from(if mrc_reporting::delivery_failed(){3}else{code})
    } else {
        return std::process::ExitCode::from(records::finish(contract::Outcome::failed("invalid_cli", "Invalid executable arguments"), None, None, None));

    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            std::process::ExitCode::from(records::finish(contract::Outcome::failed("output_delivery_failed", "Required output could not be delivered").native(error), None, None, None))
        }
    }
}

#[cfg(test)]
mod tests;

mod publication;
