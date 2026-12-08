//! Shared bounded required JSON delivery for Queue-backed Flow controls.
use std::{io,time::{Duration,Instant}};
pub fn json(value:&serde_json::Value)->io::Result<()>{
    let mut bytes=serde_json::to_vec(value)?;
    if bytes.len()>16*1024*1024{return Err(io::Error::other("Flow product bound exceeded"));}bytes.push(b'\n');
    let flags=unsafe{libc::fcntl(1,libc::F_GETFL)};
    if flags<0||unsafe{libc::fcntl(1,libc::F_SETFL,flags|libc::O_NONBLOCK)}<0{return Err(io::Error::last_os_error());}
    let result=(||{
        let deadline=Instant::now()+Duration::from_secs(1);let mut sent=0;
        while sent<bytes.len(){
            let n=unsafe{libc::write(1,bytes[sent..].as_ptr().cast(),bytes.len()-sent)};
            if n>0{sent+=n as usize;continue;}
            if n==0{return Err(io::Error::new(io::ErrorKind::WriteZero,"Flow output stopped"));}
            let e=io::Error::last_os_error();
            if !matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted){return Err(e);}
            if Instant::now()>=deadline{return Err(io::Error::new(io::ErrorKind::TimedOut,"Flow output deadline"));}
            std::thread::sleep(Duration::from_millis(1));
        }Ok(())
    })();
    if unsafe{libc::fcntl(1,libc::F_SETFL,flags)}<0{return Err(io::Error::last_os_error());}result
}
