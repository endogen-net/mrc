//! Host-owned durable ordering, independent of Session/State and task storage.
//! One bounded atomic snapshot, protected by the service's existing owner lock.
use super::{Schedule, MAX_UNITS};
use protocol::{TraceId, interfaces::host::{Invocation, ActivityState}};
use serde::{Serialize, Deserialize};
use std::{collections::{BTreeMap,HashMap}, fs::{self, File, OpenOptions}, io::{self, Read, Write}, os::unix::fs::OpenOptionsExt, path::{Path, PathBuf}};
const MAX_BYTES: usize = 64 * 1024 * 1024;
#[cfg(test)] mod tests;
fn invalid(e: impl std::fmt::Display) -> io::Error { io::Error::other(e.to_string()) }
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag="type", rename_all="snake_case", deny_unknown_fields)]
pub enum Work {
    Invocation { invocation: Invocation, mailbox: bool, children: bool },
    QueueDrain { queue_id: String },
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    pub session_id: String,
    pub work: Work,
    pub state: ActivityState,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interruption {
    pub id: TraceId,
    pub previous: Vec<TraceId>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u8,
    // Keep the v2 disk shape; only open records survive load or a successful close.
    sessions: BTreeMap<String, bool>,
    schedule: Schedule,
    units: HashMap<TraceId, Unit>,
    interruptions: BTreeMap<String, Interruption>,
    #[serde(default)] admissions: BTreeMap<TraceId,(String,String)>,
}
impl Default for Snapshot {
    fn default() -> Self { Self { version:2, sessions:BTreeMap::new(), schedule:Schedule::default(), units:HashMap::new(), interruptions:BTreeMap::new(), admissions:BTreeMap::new() } }
}
pub struct Store { path: PathBuf, data: Snapshot, failed: bool }
impl Store {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut data = match OpenOptions::new().read(true).custom_flags(nix::libc::O_NOFOLLOW).open(path) {
            Ok(file) => {
                if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_BYTES as u64 { return Err(invalid("invalid Host scheduling file")); }
                let mut bytes=Vec::new();file.take((MAX_BYTES+1) as u64).read_to_end(&mut bytes)?;
                if bytes.len()>MAX_BYTES { return Err(invalid("Host scheduling file exceeds bound")); }
                let data:Snapshot=serde_json::from_slice(&bytes).map_err(invalid)?;
                validate(&data)?;data
            },
            Err(e) if e.kind()==io::ErrorKind::NotFound => Snapshot::default(),
            Err(e) => return Err(e),
        };
        // Closed entries in an existing v2 snapshot are completed resources,
        // not identity tombstones. Validate their lack of work before reclaiming.
        data.sessions.retain(|_,open|*open);
        for (id,unit) in &data.units{if matches!(unit.work,Work::Invocation{..}){data.admissions.entry(*id).or_insert_with(||(unit.session_id.clone(),Self::fingerprint(&unit.session_id,&unit.work)));}}
        // Only this Host owns its live dispatch state. Keep session identities and
        // admission receipts; an old invocation must never execute a second time.
        data.schedule = Schedule::default();
        data.units.clear();
        data.interruptions.clear();
        let mut store=Self{path:path.into(),data,failed:false};
        let mut compact=store.data.clone();store.archive_retired(&mut compact)?;store.data=compact;
        store.persist(&store.data)?;
        Ok(store)
    }
    fn persist(&self, data: &Snapshot) -> io::Result<()> {
        let bytes=serde_json::to_vec(data).map_err(invalid)?;
        if bytes.len()>MAX_BYTES { return Err(invalid("Host scheduling storage bound exceeded")); }
        let temporary=self.path.with_extension(format!("{}.tmp",uuid::Uuid::new_v4()));
        let write=(||{
            let mut file=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
            file.write_all(&bytes)?;file.sync_all()?;
            fs::rename(&temporary,&self.path)?;
            File::open(self.path.parent().ok_or_else(||invalid("missing scheduling parent"))?)?.sync_all()
        })();
        if let Err(error)=write {
            if temporary.exists() { fs::remove_file(&temporary).map_err(|cleanup|invalid(format!("{error}; scheduling temporary cleanup failed: {cleanup}")))?; }
            return Err(error);
        }
        Ok(())
    }
    fn change<T>(&mut self, update:impl FnOnce(&mut Snapshot)->io::Result<T>) -> io::Result<T> {
        if self.failed { return Err(invalid("Host scheduling persistence unavailable; restart required")); }
        let mut next=self.data.clone();let value=update(&mut next)?;self.archive_retired(&mut next)?;validate(&next)?;
        if let Err(e)=self.persist(&next) { self.failed=true;return Err(e); }
        self.data=next;Ok(value)
    }
    pub fn open_session(&mut self) -> io::Result<String> {
        self.change(|data| {
            if data.sessions.len() >= MAX_UNITS { return Err(invalid("Host session capacity exceeded")); }
            let id=uuid::Uuid::new_v4().to_string();
            if data.sessions.insert(id.clone(),true).is_some() { return Err(invalid("Host session identity collision")); }
            Ok(id)
        })
    }
    #[cfg(test)]
    pub(crate) fn test_session(&self)->String{self.data.sessions.iter().find(|(_,open)|**open).unwrap().0.clone()}
    pub fn session_open(&self, session:&str) -> bool { self.data.sessions.get(session)==Some(&true) }
    pub fn close_session(&mut self, session:&str) -> io::Result<()> {
        self.change(|data| {
            if data.sessions.get(session)!=Some(&true) { return Err(io::Error::new(io::ErrorKind::NotFound,"open Host session not found")); }
            if data.units.values().any(|u|u.session_id==session) || data.schedule.lanes.contains_key(session) || data.interruptions.contains_key(session) { return Err(invalid("Host session is not idle")); }
            data.sessions.remove(session);Ok(())
        })
    }
    pub fn units(&self) -> &HashMap<TraceId,Unit> { &self.data.units }
    pub fn waiting(&self,session:&str)->Vec<TraceId> {self.data.schedule.waiting(session)}
    pub fn active(&self, session:&str) -> Option<TraceId> { self.data.schedule.active(session) }
    pub fn ready(&self) -> Vec<TraceId> {
        if self.failed { return vec![]; }
        self.data.schedule.ready().into_iter().map(|(_,id)|id).collect()
    }
    pub fn blocked(&self, session:&str) -> bool { self.failed || self.data.schedule.blocked(session).is_some() }
    pub fn interruption(&self, session:&str) -> Option<&Interruption> { self.data.interruptions.get(session) }
    fn receipt_path(&self,id:TraceId)->PathBuf{self.path.with_extension("admissions").join(format!("{id}.json"))}
    pub fn admission(&self,id:TraceId)->io::Result<Option<(String,String)>>{
        if let Some(receipt)=self.data.admissions.get(&id){return Ok(Some(receipt.clone()));}
        match OpenOptions::new().read(true).custom_flags(nix::libc::O_NOFOLLOW).open(self.receipt_path(id)){
            Ok(file)=>Ok(Some(serde_json::from_reader(file).map_err(invalid)?)),
            Err(error) if error.kind()==io::ErrorKind::NotFound=>Ok(None),Err(error)=>Err(error),
        }
    }
    // Keep the hot scheduler proportional to live work. Small completed receipts
    // remain separately addressable so retries never resurrect completed prompts.
    fn archive_retired(&self,data:&mut Snapshot)->io::Result<()>{
        let retired:Vec<_>=data.admissions.keys().filter(|id|!data.units.contains_key(id)).copied().collect();
        if retired.is_empty(){return Ok(());}
        use std::os::unix::fs::DirBuilderExt;
        let directory=self.path.with_extension("admissions");fs::DirBuilder::new().recursive(true).mode(0o700).create(&directory)?;
        File::open(directory.parent().ok_or_else(||invalid("missing admission parent"))?)?.sync_all()?;
        for id in retired{
            let receipt=data.admissions.get(&id).unwrap();let path=self.receipt_path(id);let temporary=path.with_extension("new");
            let mut file=OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).custom_flags(nix::libc::O_NOFOLLOW).open(&temporary)?;
            serde_json::to_writer(&mut file,receipt).map_err(invalid)?;file.sync_all()?;fs::rename(temporary,path)?;File::open(&directory)?.sync_all()?;
            data.admissions.remove(&id);
        }
        Ok(())
    }
    pub fn fingerprint(session:&str,work:&Work)->String{
        use sha2::{Digest,Sha256};
        format!("{:x}",Sha256::digest(serde_json::to_vec(&(session,work)).expect("serializable work")))
    }
    pub fn enqueue(&mut self, id:TraceId, session:String, work:Work) -> io::Result<()> {
        if let Some((_,previous))=self.admission(id)?{return if previous==Self::fingerprint(&session,&work){Ok(())}else{Err(invalid("admission identity conflict"))};}
        self.change(|data|{
            if data.sessions.get(&session)!=Some(&true) { return Err(io::Error::new(io::ErrorKind::NotFound,"open Host session not found")); }
            if matches!(&work,Work::Invocation{..}) {
                let fingerprint=Self::fingerprint(&session,&work);
                if let Some((_,previous))=data.admissions.get(&id){return if previous==&fingerprint{Ok(())}else{Err(invalid("admission identity conflict"))};}
                data.admissions.insert(id,(session.clone(),fingerprint));
            }
            data.schedule.enqueue(session.clone(),id).map_err(|e|invalid(format!("{e:?}")))?;
            data.units.insert(id,Unit{session_id:session,work,state:ActivityState::Waiting});Ok(())
        })
    }
    pub fn dispatch(&mut self, id:TraceId) -> io::Result<Unit> {
        self.change(|data|{
            let unit=data.units.get_mut(&id).ok_or_else(||invalid("unit missing"))?;
            data.schedule.dispatch(&unit.session_id,id).map_err(|e|invalid(format!("{e:?}")))?;
            unit.state=ActivityState::Running;Ok(unit.clone())
        })
    }
    pub fn execution_started(&mut self, session:&str, unit:TraceId, execution:TraceId) -> io::Result<()> {
        self.change(|data|data.schedule.execution_started(session,unit,execution).map_err(|e|invalid(format!("{e:?}"))))
    }
    pub fn prepared(&mut self,unit:TraceId,invocation:Invocation)->io::Result<()> {
        self.change(|data|{
            let unit=data.units.get_mut(&unit).ok_or_else(||invalid("missing unit"))?;
            let Work::Invocation{invocation:stored,..}=&mut unit.work else{return Err(invalid("unit has no invocation"));};
            *stored=invocation;Ok(())
        })
    }
    /// Release only the named live owner. Waiting units retain their ordering.
    pub fn retire(&mut self, session:&str, unit:TraceId)->io::Result<()> {
        self.change(|data|{
            let lane=data.schedule.lanes.get_mut(session).ok_or_else(||invalid("missing session lane"))?;
            if lane.active.as_ref().map(|a|a.id)!=Some(unit) {return Err(invalid("unit no longer owns session"));}
            lane.active=None;
            data.schedule.remove_empty(session);
            data.units.remove(&unit);
            Ok(())
        })
    }
    pub fn settled(&mut self, session:&str, unit:TraceId, execution:TraceId, release:bool) -> io::Result<()> {
        self.change(|data|{
            let mut released=data.schedule.execution_settled(session,unit,execution).map_err(|e|invalid(format!("{e:?}")))?;
            if release && !released { released=data.schedule.release(session,unit).map_err(|e|invalid(format!("{e:?}")))?; }
            if released { data.units.remove(&unit); }
            Ok(())
        })
    }
    pub fn withdraw(&mut self,session:&str,unit:TraceId)->io::Result<()> {
        self.change(|data|{data.schedule.withdraw(session,unit).map_err(|e|invalid(format!("{e:?}")))?;data.units.remove(&unit);Ok(())})
    }
    pub fn release(&mut self, session:&str, unit:TraceId) -> io::Result<()> {
        self.change(|data|{
            if data.schedule.release(session,unit).map_err(|e|invalid(format!("{e:?}")))? { data.units.remove(&unit); }
            Ok(())
        })
    }
}
fn validate(data:&Snapshot)->io::Result<()> {
    if data.version!=2 || data.sessions.len()>MAX_UNITS || data.units.len()>MAX_UNITS || data.interruptions.len()>MAX_UNITS { return Err(invalid("unsupported or oversized Host schedule")); }
    for session in data.sessions.keys() { protocol::interfaces::state::identifier(session).map_err(invalid)?; }
    for session in data.interruptions.keys() {
        if data.sessions.get(session)!=Some(&true) { return Err(invalid("interruption session is not open")); }
    }
    for (id,unit) in &data.units {
        if data.sessions.get(&unit.session_id)!=Some(&true) { return Err(invalid("unit session is not open")); }
        if let Work::QueueDrain{queue_id}=&unit.work { protocol::interfaces::state::identifier(queue_id).map_err(invalid)?; }
        protocol::interfaces::state::identifier(&unit.session_id).map_err(invalid)?;
        if !matches!(unit.state,ActivityState::Waiting|ActivityState::Running|ActivityState::Interrupted) { return Err(invalid("invalid retained unit state")); }
        let present=if unit.state==ActivityState::Waiting { data.schedule.waiting(&unit.session_id).contains(id) }else{data.schedule.active(&unit.session_id)==Some(*id)};
        if !present { return Err(invalid("Host schedule ownership mismatch")); }
        if let Work::Invocation{invocation,..}=&unit.work {
            invocation.validate().map_err(invalid)?;
            let request:protocol::component::Request<serde_json::Value,serde_json::Value>=serde_json::from_value(invocation.payload.clone()).map_err(invalid)?;
            protocol::validation::Validate::validate(&request).map_err(invalid)?;
            if request.trace_id!=*id {return Err(invalid("stored invocation correlation mismatch"));}
        }
    }
    let mut owned=std::collections::HashSet::new();
    for (session,lane) in &data.schedule.lanes {
        if data.sessions.get(session)!=Some(&true) { return Err(invalid("lane session is not open")); }
        if lane.waiting.len()>super::MAX_UNITS {return Err(invalid("oversized Session lane"));}
        for id in lane.waiting.iter().chain(lane.active.iter().map(|a|&a.id)) {
            if !owned.insert(*id)||data.units.get(id).map(|u|u.session_id.as_str())!=Some(session.as_str()) {return Err(invalid("invalid lane ownership"));}
        }
        if let Some(active)=&lane.active {
            if active.executions.len()>2||active.executions.iter().filter(|id|**id!=active.id).count()>1 {return Err(invalid("invalid child ownership"));}
        }
    }
    if owned.len()!=data.units.len(){return Err(invalid("unowned retained units"));}
    Ok(())
}
