//! Presentation of canonical owner reasoning values.
use protocol::interfaces::turn::Effort;

pub fn name(effort:&Effort)->String{
 serde_json::to_value(effort).expect("Effort serializes").as_str().expect("Effort is a string").to_owned()
}

