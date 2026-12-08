mod contract;
mod discovery;
mod error;
mod observation;
mod session;
mod storage;
fn main() {
    let code=session::serve();std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});
}

mod publication;
