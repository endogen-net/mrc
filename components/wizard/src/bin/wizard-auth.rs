//! Executable compatibility for saved profiles that address the old Wizard Auth link.
//! New profiles use the bundled mrc-auth directly, with its directory in the request.
use anyhow::{ensure, Result};
use std::{env, os::unix::process::CommandExt, process::Command};

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    ensure!(args == ["invoke"] || args == ["describe", "--json"], "expected invoke or describe --json");
    let owner = env::current_exe()?.with_file_name("bin").join("mrc-auth");
    Err(Command::new(owner).args(args).exec().into())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Wizard Auth: {error}");
        std::process::exit(1);
    }
}
