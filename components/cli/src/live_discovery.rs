//! Runtime-provided live discovery. No profiles, operation names or executable
//! guesses. Full replacement snapshots support late attachment and reconnect.
use crate::{client,failure::Failure,live::{Commands,Delivery}};
use mrc_wire_host::host as h;
use protocol::{interfaces::mailbox as m, validation::Validate};
use std::path::{Path,PathBuf};

#[derive(Clone,Debug,PartialEq,Eq)]
pub enum Source {Host{socket:PathBuf,set_id:m::Reference},Mailbox{socket:PathBuf,set_id:m::Reference}}
impl Source {
 pub fn set_id(&self)->m::Reference{match self{Self::Host{set_id,..}|Self::Mailbox{set_id,..}=>*set_id}}
 pub async fn snapshot(&self,after:Option<m::DiscoveryCursor>,wait_ms:u16)->Result<m::DiscoverySnapshot,Failure>{
  m::validate_discovery_query(self.set_id(),after.as_ref(),wait_ms).map_err(|_|Failure::new("input_invalid",false))?;
  let minimum=after.as_ref().map(|cursor|cursor.revision);
  let snapshot=match self {
   Self::Host{socket,set_id}=>match client::control(socket,client::trace(),h::Command::LiveDiscover{set_id:*set_id,after,wait_ms}).await?{
    h::Reply::LiveDiscovery{snapshot}=>snapshot,_=>return Err(Failure::new("input_invalid",false)),
   },
   Self::Mailbox{socket,set_id}=>{
    let reply=crate::live::mailbox_exchange(socket,m::Command::Discover{set_id:*set_id,after,wait_ms},false).await?;
    match reply{m::Reply::Discovery{snapshot}=>snapshot,_=>return Err(Failure::new("input_invalid",false)),}
   },
  };
  if minimum.is_some_and(|revision|snapshot.cursor.revision<revision){return Err(Failure::new("input_invalid",false));}
  snapshot.validate().map_err(|e|Failure::new("input_invalid",false).native_error(&e))?;
  if snapshot.cursor.set_id!=self.set_id(){return Err(Failure::new("input_invalid",false));}
  Ok(snapshot)
 }
 pub fn bindings(&self,snapshot:&m::DiscoverySnapshot)->Result<Vec<Commands>,Failure>{
  snapshot.validate().map_err(|_|Failure::new("input_invalid",false))?;
  if snapshot.cursor.set_id!=self.set_id(){return Err(Failure::new("input_invalid",false));}
  snapshot.active().map(|member|{
   let delivery=match self {
    Self::Host{socket,set_id}=>Delivery::HostSet{socket:socket.clone(),set_id:*set_id},
    Self::Mailbox{socket,..}=>Delivery::Mailbox(socket.clone()),
   };
   Commands::bound(member.component.clone(),member.instance_id,member.mailbox_id,member.description.clone().expect("active description"),delivery)
  }).collect()
 }
}

pub struct Update {pub session_id:String,pub bindings:Vec<Commands>,pub unavailable:Vec<(m::Reference,Failure)>}

pub struct Watch {pub events:tokio::sync::mpsc::Receiver<Result<Update,Failure>>,task:tokio::task::JoinHandle<()>}
impl Drop for Watch{fn drop(&mut self){self.task.abort();}}

/// Read-only observation can be repeated after loss. No submission/control is
/// replayed. Source-list replacement retires old sets, even if a notification
/// was missed or a different runtime starts in the same session.
pub fn watch_host(socket:&Path,session_id:String)->Watch{
 let socket=socket.to_owned();let(sender,events)=tokio::sync::mpsc::channel(1);
 let task=tokio::spawn(async move{
  let mut previous:Option<Vec<(m::Reference,Option<m::DiscoveryCursor>)>>=None;let mut failed=false;
  loop {
   let observed=async {
    let h::Reply::LiveSources{session_id:returned,sources}=client::control(&socket,client::trace(),h::Command::LiveSources{session_id:session_id.clone()}).await?else{return Err(Failure::new("input_invalid",false));};
    if returned!=session_id{return Err(Failure::new("input_invalid",false));}
    let observations=futures_util::future::join_all(sources.into_iter().map(|reference|{
     let source=Source::Host{socket:socket.clone(),set_id:reference.set_id};
     let after=previous.as_ref().and_then(|p|p.iter().find(|(id,_)|*id==reference.set_id)).and_then(|(_,c)|c.clone());
     async move{let observed=source.snapshot(after,200).await;(source,observed)}
    })).await;
    let mut bindings=Vec::new();let mut cursors=Vec::new();let mut unavailable=Vec::new();
    for (source,observed) in observations {
     match observed.and_then(|snapshot|Ok((snapshot.cursor.clone(),source.bindings(&snapshot)?))){
      Ok((cursor,members))=>{cursors.push((source.set_id(),Some(cursor)));bindings.extend(members);},
      Err(error)=>{cursors.push((source.set_id(),None));unavailable.push((source.set_id(),error));},
     }
    }
    Ok::<_,Failure>((cursors,bindings,unavailable))
   }.await;
   match observed {
    Ok((cursors,bindings,unavailable))=>{
     if failed||previous.as_ref()!=Some(&cursors){
      previous=Some(cursors);failed=false;
      if sender.send(Ok(Update{session_id:session_id.clone(),bindings,unavailable})).await.is_err(){break;}
     }
    },
    Err(error)=>{
     previous=None;
     if !failed{failed=true;if sender.send(Err(error)).await.is_err(){break;}}
    },
   }
   tokio::time::sleep(std::time::Duration::from_millis(250)).await;
  }
 });
 Watch{events,task}
}
