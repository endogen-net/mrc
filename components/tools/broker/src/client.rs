mod broker;
mod contract;
mod dependency;
mod observation;
mod output;
mod process;
mod publication;
mod records;
mod session;
const CLIENT: bool = true;
fn main() {
    std::process::exit(session::serve());
}
