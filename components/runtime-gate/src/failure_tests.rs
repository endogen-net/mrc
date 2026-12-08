use super::*;
use std::sync::Mutex;

#[derive(Clone,Default)]
struct Bytes(Arc<Mutex<Vec<u8>>>);
impl io::Write for Bytes {
    fn write(&mut self,bytes:&[u8])->io::Result<usize>{self.0.lock().unwrap().extend_from_slice(bytes);Ok(bytes.len())}
    fn flush(&mut self)->io::Result<()>{Ok(())}
}
impl Bytes {
    fn reports(&self)->Vec<serde_json::Value>{
        self.0.lock().unwrap().split(|b|*b==b'\n').filter(|line|!line.is_empty())
            .map(|line|serde_json::from_slice(line).unwrap()).collect()
    }
}

#[test]
fn invocation_preserves_primary_and_every_cleanup_report_with_uncertainty() {
    let bytes=Bytes::default();
    let trace="12345678-1234-4234-8234-123456789abc".parse().unwrap();
    let context=mrc_reporting::Reporter::with_writer("mrc-runtime-gate","test",bytes.clone()).context(Some(trace),Some("call".into()),Some("invoke".into()));
    let mut reply=failure_report(&context,"call".into(),None,"request_write_failed",false,&io::Error::from_raw_os_error(libc::EPIPE),None);
    for (code,native,uncertain) in [("signal_failed",libc::EPERM,true),("wait_failed",libc::ECHILD,false),("stderr_read_failed",libc::EIO,false)] {
        reply=failure_report(&context,"call".into(),reply.failure.as_ref(),code,uncertain,&io::Error::from_raw_os_error(native),None);
    }
    let failure=reply.failure.unwrap();
    assert_eq!(failure.code,"request_write_failed");assert!(failure.effects_uncertain);
    let reports=bytes.reports();assert_eq!(reports.len(),4);
    for (index,(code,native)) in [("request_write_failed",libc::EPIPE),("signal_failed",libc::EPERM),("wait_failed",libc::ECHILD),("stderr_read_failed",libc::EIO)].iter().enumerate() {
        assert_eq!(reports[index]["code"],*code);
        let mut facts=mrc_reporting::io_facts(&io::Error::from_raw_os_error(*native));
        if index==1 {facts.insert("effects_uncertain".into(),serde_json::json!(true));}
        assert_eq!(reports[index]["facts"],serde_json::to_value(facts).unwrap());
        assert_eq!(reports[index]["request_id"],"call");
        if index>0{assert_eq!(reports[index]["causes"][0],reports[index-1]["report_id"]);}
    }
    assert_eq!(failure.report_id.unwrap(),reports[3]["report_id"].as_str().unwrap());
}

#[test]
fn shutdown_retains_original_error_and_reports_all_cleanup_failures() {
    let bytes=Bytes::default();
    let context=mrc_reporting::Reporter::with_writer("mrc-runtime-gate","test",bytes.clone()).context(None,None,Some("shutdown".into()));
    let mut failure=Some(io::Error::from_raw_os_error(libc::ECONNRESET));
    cleanup_failure(&context,&mut failure,"export_cleanup_failed",io::Error::from_raw_os_error(libc::EACCES));
    cleanup_failure(&context,&mut failure,"socket_cleanup_failed",io::Error::from_raw_os_error(libc::ENOENT));
    assert_eq!(failure.unwrap().raw_os_error(),Some(libc::ECONNRESET));
    let reports=bytes.reports();assert_eq!(reports.len(),2);
    assert_eq!(reports[0]["code"],"export_cleanup_failed");
    assert_eq!(reports[1]["code"],"socket_cleanup_failed");
    assert_eq!(reports[0]["facts"],serde_json::to_value(mrc_reporting::io_facts(&io::Error::from_raw_os_error(libc::EACCES))).unwrap());
    assert_eq!(reports[1]["facts"],serde_json::to_value(mrc_reporting::io_facts(&io::Error::from_raw_os_error(libc::ENOENT))).unwrap());
}

#[test]
fn cleanup_failure_without_primary_is_not_success() {
    let context=mrc_reporting::Reporter::with_writer("mrc-runtime-gate","test",io::sink()).context(None,None,None);
    let mut failure=None;
    cleanup_failure(&context,&mut failure,"socket_cleanup_failed",io::Error::from_raw_os_error(libc::EACCES));
    cleanup_failure(&context,&mut failure,"export_cleanup_failed",io::Error::from_raw_os_error(libc::EIO));
    assert_eq!(failure.unwrap().raw_os_error(),Some(libc::EACCES));
}
