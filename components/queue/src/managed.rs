use crate::{contract::Work,error::Error};
use mrc_discovery_protocol::interfaces::queue_handoff::{Command,Reply};
use mrc_queue::submissions::Store;
use std::{io,path::Path,sync::atomic::Ordering};
use serde_json::Value;

pub fn execute(path:&str,work:Work)->Result<Value,Error>{
    // Do not reopen or replay a mutation following an uncertain acknowledgment.
    let end=std::time::Instant::now()+std::time::Duration::from_secs(3);
    let mut store=loop {
        if crate::CANCEL.load(Ordering::Relaxed){return Err(Error::new("cancelled","Queue operation cancelled before admission"));}
        match Store::open(Path::new(path)) {
            Ok(store)=>break store,
            Err(e) if e.kind()==io::ErrorKind::WouldBlock && std::time::Instant::now()<end =>
                std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(e)=>return Err(Error::io("database_error",e,"open_submission_store")),
        }
    };
    let run=||->io::Result<Value>{
        let cmd=match work {
            Work::Data(cmd)=>return Ok(serde_json::to_value(store.submission_command(cmd)?)?),
            Work::Handoff(cmd)=>cmd,
        };
        use Command::*;
        let reply=match cmd {
            QueueSnapshot{queue_id,after_number,limit}=>Reply::Snapshot{snapshot:store.snapshot_page(&queue_id,after_number,limit)?},
            QueueTake{queue_id}=>Reply::Taken{submission:store.take(&queue_id)?.map(|(_,s)|s)},
            QueueOriginal{item_id}=>{let(text,stop)=store.original(item_id)?;Reply::Original{text,stop}},
            QueueHasHandoff{queue_id,item_id}=>Reply::Handoff{retained:store.unresolved(&queue_id,item_id)?.is_some()},
            QueueAppendPackage{submission}=>{store.append(submission.trace().map_err(io::Error::other)?,&submission)?;Reply::Accepted{}},
            QueueMarkSettled{item_id}=>{store.settled(item_id)?;Reply::Accepted{}},
            QueueMarkInterrupted{item_id}=>{store.interrupted(item_id)?;Reply::Accepted{}},
            QueueMarkStopping{item_id}=>{store.stop_requested(item_id)?;Reply::Accepted{}},
            QueueRestoreHandoff{previous,submission}=>{store.abandon(previous,&submission)?;Reply::Accepted{}},
            QueueResumeHandoff{previous,submission}=>{store.resume(previous,submission.trace().map_err(io::Error::other)?,&submission)?;Reply::Accepted{}},
        };
        Ok(serde_json::to_value(reply)?)
    };
    run().map_err(|e|{
        let code=match e.kind(){io::ErrorKind::NotFound=>"not_found",io::ErrorKind::InvalidInput=>"invalid_request",
            io::ErrorKind::AlreadyExists=>"conflict",_=>"database_error"};
        let mut failure=Error::io(code,e,"submission_command");
        failure.uncertain=code=="database_error";
        failure
    })
}
