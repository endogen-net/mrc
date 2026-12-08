fn main() {let code=mrc_tool_code::serve();std::process::exit(if mrc_reporting::delivery_failed(){3}else{code});}
