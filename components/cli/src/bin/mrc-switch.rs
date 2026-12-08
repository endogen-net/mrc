//! A terminal return launcher, not a client. No Tokio runtime, viewer or registrations.
fn main() {
    let mut args = std::env::args_os().skip(1);
    let Some(path) = args.next() else { eprintln!("mrc-switch: missing private launch plan"); std::process::exit(2); };
    if args.next().is_some() { eprintln!("mrc-switch: expected one private launch plan"); std::process::exit(2); }
    let plan = match mrc_cli::foreground::Transfer::read_plan(std::path::Path::new(&path)) {
        Ok(plan) => plan,
        Err(error) => { eprintln!("mrc-switch: {error}"); std::process::exit(1); }
    };
    let source = plan.reopen.binary.clone();
    let error = plan.visit();
    eprintln!("mrc-switch: could not reopen source attachment (executable {source:?}): {error}");
    std::process::exit(1);
}
