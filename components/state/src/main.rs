mod legacy_goals;
mod runtime_migration;
mod contract;
mod discovery;
mod error;
mod history;
mod history_read;
mod calls;
mod migrations;
mod observation;
mod legacy_queues;
mod session;
mod storage;
fn main() {
    let code=session::serve();std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});
}

mod publication;
