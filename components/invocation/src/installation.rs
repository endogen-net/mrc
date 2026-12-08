//! Read installation references on explicit client entry. Owners never read this file.
use std::io::{self,Read};
use protocol::interfaces::installation::Installation;

pub fn load_at(path:&std::path::Path)->io::Result<Option<Installation>>{
    let file=match std::fs::File::open(&path){
        Ok(file)=>file,Err(e) if e.kind()==io::ErrorKind::NotFound && !path.is_symlink()=>return Ok(None),Err(e)=>return Err(e),
    };
    const LIMIT:usize=1024*1024;
    let mut bytes=Vec::new();
    file.take(LIMIT as u64+1).read_to_end(&mut bytes)?;
    protocol::codec::decode(&bytes,LIMIT).map(Some)
        .map_err(|e|io::Error::new(io::ErrorKind::InvalidData,format!("{}: {e}",path.display())))
}
