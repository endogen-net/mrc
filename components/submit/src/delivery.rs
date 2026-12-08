//! Entry-owned bounded descriptor output; restores flags before Submit exec.
use libc as c;
use std::{io,time::{Instant,Duration}};
pub fn deliver(fd: i32, bytes: &[u8]) -> io::Result<()> {
    let flags=unsafe { c::fcntl(fd,c::F_GETFL) };
    if flags<0 || unsafe { c::fcntl(fd,c::F_SETFL,flags|c::O_NONBLOCK) }<0 { return Err(io::Error::last_os_error()); }
    let result=(|| {
        let deadline=Instant::now()+Duration::from_secs(5);
        let mut offset=0;
        while offset<bytes.len() {
            if Instant::now()>=deadline { return Err(io::Error::other("delivery timeout")); }
            let n=unsafe { c::write(fd,bytes[offset..].as_ptr().cast(),bytes.len()-offset) };
            if n>0 { offset+=n as usize; continue; }
            if n==0 { return Err(io::Error::other("zero write")); }
            let e=io::Error::last_os_error();
            if !matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted) { return Err(e); }
            let mut poll=c::pollfd { fd,events:c::POLLOUT,revents:0 };
            unsafe { c::poll(&mut poll,1,20); }
        }
        Ok(())
    })();
    if unsafe { c::fcntl(fd,c::F_SETFL,flags) }<0 { return Err(io::Error::last_os_error()); }
    result
}

pub fn json(fd:i32,value:&serde_json::Value)->io::Result<()>{let mut bytes=serde_json::to_vec(value)?;bytes.push(b'\n');deliver(fd,&bytes)}

pub fn metadata()->serde_json::Value {
 serde_json::json!({"requests_per_process":1,"exits":{"success":0,"production_failure":1,"input_rejection":2,"delivery_failure":3},"messages":protocol::execution::ReportStream::new(),"budgets":{"required_delivery_ms":5000,"cleanup_ms":6000,"optional_connect_ms":0,"optional_write_ms":200,"optional_buffer_bytes":35651584+65536,"lifecycle":{"cancellation":"Settle preparation children; process replacement preserves PID and group. Downstream execution owns its lifecycle.","partial_products":"No preparation or partial publication product. Lost publication acknowledgement is uncertain and never retried.","delivery":"Pipe writes bounded; filesystem/device calls remain OS-bound.","channels":"Frozen targets pass to dependencies; each producer publishes directly; no relay."}}})
}
