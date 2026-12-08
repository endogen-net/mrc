//! Scalar text projection declared next to the owner's request schema.
//! JSON objects remain the complete representation; this is not a shell parser.
use super::Command;
use crate::validation::Invalid;
use serde::{Deserialize,Serialize};
use serde_json::{Map,Value};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Debug,Default,Deserialize,Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    #[serde(default)] pub positionals:Vec<String>,
    #[serde(default)] pub options:BTreeMap<String,String>,
}
impl Command<'_> {
    pub fn text_mapping(&self)->Result<Option<Mapping>,Invalid>{
        let Some(value)=self.input.get("x-mrc-text") else{return Ok(None)};
        let mapping:Mapping=serde_json::from_value(value.clone()).map_err(|_|Invalid("invalid text mapping"))?;
        let mut fields=BTreeSet::new();
        for field in mapping.positionals.iter().chain(mapping.options.values()) {
            if field==self.discriminator || !fields.insert(field) {return Err(Invalid("duplicate or reserved text field"));}
            scalar(self.root,&self.input["properties"][field])?;
        }
        for option in mapping.options.keys(){
            if !option.strip_prefix("--").is_some_and(super::identifier) || option=="--help" {return Err(Invalid("invalid text option"));}
        }
        Ok(Some(mapping))
    }
    /// Returns command input fields, excluding the envelope/discriminator.
    /// A quoted token uses JSON string escaping; bare strings are preserved.
    pub fn text_input(&self,text:&str)->Result<Value,Invalid>{
        let text=text.trim();
        if text.is_empty(){return Ok(Value::Object(Map::new()));}
        if text.starts_with('{') {
            return crate::codec::decode_value(text.as_bytes(),16*1024*1024)
                .map_err(|_|Invalid("expected one strict JSON object"));
        }
        let mapping=self.text_mapping()?.ok_or(Invalid("operation requires JSON object input"))?;
        let tokens=tokens(text)?;let mut tokens=tokens.into_iter();let mut position=0;let mut fields=Map::new();
        while let Some((token,quoted))=tokens.next(){
            let (field,value,quoted)=if !quoted && token.starts_with("--") {
                let field=mapping.options.get(&token).ok_or(Invalid("unknown text option"))?;
                let (value,quoted)=tokens.next().ok_or(Invalid("missing option value"))?;
                (field,value,quoted)
            }else{
                let field=mapping.positionals.get(position).ok_or(Invalid("too many positional arguments"))?;
                position+=1;(field,token,quoted)
            };
            let kind=scalar(self.root,&self.input["properties"][field])?;
            let value=if kind=="string" {Value::String(value)}else{
                if quoted{return Err(Invalid("quoted value requires a string field"));}
                let parsed:Value=crate::codec::decode_value(value.as_bytes(),65536).map_err(|_|Invalid("invalid scalar value"))?;
                if !matches!((kind,&parsed),("boolean",Value::Bool(_))|("number",Value::Number(_)))
                    && !(kind=="integer" && (parsed.is_i64()||parsed.is_u64())) {return Err(Invalid("scalar type mismatch"));}
                parsed
            };
            if fields.insert(field.clone(),value).is_some(){return Err(Invalid("duplicate text field"));}
        }
        Ok(Value::Object(fields))
    }
}
fn scalar<'a>(root:&'a Value,mut schema:&'a Value)->Result<&'a str,Invalid>{
    for _ in 0..16 {
        if let Some(reference)=schema["$ref"].as_str(){
            let pointer=reference.strip_prefix('#').ok_or(Invalid("text mapping requires local schema reference"))?;
            schema=root.pointer(pointer).ok_or(Invalid("invalid text field reference"))?;
        }else{return schema["type"].as_str().filter(|t|matches!(*t,"string"|"integer"|"number"|"boolean"))
            .ok_or(Invalid("text mapping requires a scalar field"));}
    }
    Err(Invalid("recursive text field reference"))
}
fn tokens(mut text:&str)->Result<Vec<(String,bool)>,Invalid>{
    let mut result=Vec::new();
    while !text.is_empty(){
        if text.starts_with('"') {
            let mut escaped=false;let mut end=None;
            for (i,c) in text.char_indices().skip(1){
                if escaped{escaped=false;}else if c=='\\'{escaped=true;}else if c=='"'{end=Some(i+1);break;}
            }
            let end=end.ok_or(Invalid("unterminated quoted string"))?;
            let value:String=serde_json::from_str(&text[..end]).map_err(|_|Invalid("invalid quoted string"))?;
            if text[end..].chars().next().is_some_and(|c|!c.is_whitespace()){return Err(Invalid("expected whitespace after quoted string"));}
            result.push((value,true));text=text[end..].trim_start();
        }else{
            let end=text.find(char::is_whitespace).unwrap_or(text.len());
            if text[..end].contains('"'){return Err(Invalid("quote must start a token"));}
            result.push((text[..end].into(),false));text=text[end..].trim_start();
        }
    }
    Ok(result)
}
