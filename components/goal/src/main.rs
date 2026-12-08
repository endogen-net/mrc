mod contract;
mod discovery;
mod error;
mod observation;
mod session;
mod storage;
mod goals;
mod configuration;
mod cli;
mod accounts;
fn main(){
 if let Err(code)=mrc_invocation::observation::initialize("mrc-goal",env!("CARGO_PKG_VERSION")){std::process::exit(code);}

 let args: Vec<String> = std::env::args().skip(1).collect();
 let code = if args.first().is_some_and(|arg| arg == "make" || arg == "edit" || arg == "delete") { cli::serve(&args) } else { session::serve() };
 std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});
}

mod publication;

mod paths;
