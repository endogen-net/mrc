//! Presentation of canonical owner reasoning values.
use mrc_wire_provider::turn::Effort;

pub fn name(effort:&Effort)->String{
 serde_json::to_value(effort).expect("Effort serializes").as_str().expect("Effort is a string").to_owned()
}

