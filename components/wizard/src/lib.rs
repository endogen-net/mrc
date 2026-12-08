use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};
use uuid::Uuid;
use wait_timeout::ChildExt;

pub fn load(path: &Path) -> Result<Value> {
    serde_json::from_reader(File::open(path).with_context(|| path.display().to_string())?)
        .with_context(|| path.display().to_string())
}

pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("expected parent")?)?;
    tmp.write_all(data)?;
    tmp.persist(path)?;
    Ok(())
}

pub fn frame(op: &str, input: Value, config: Value) -> Value {
    let id = Uuid::new_v4().to_string();
    json!({"protocol":"mrc-component","version":1,"trace_id":id,"request_id":id,"operation":op,"input":input,"config":config})
}

pub fn exchange(bin: &Path, req: &Value, timeout: Option<Duration>) -> Result<Output> {
    let mut child = Command::new(bin)
        .arg("invoke")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| bin.display().to_string())?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    std::thread::scope(|s| {
        fn drain(mut r: impl Read) -> std::io::Result<Vec<u8>> {
            let mut v = Vec::new();
            r.read_to_end(&mut v)?;
            Ok(v)
        }
        // Write on a separate thread so large frames cannot stall output or timeouts.
        // Credential-bearing verification frames stay in memory and pipes.
        let writer = s.spawn(move || -> Result<()> {
            serde_json::to_writer(&mut stdin, req)?;
            stdin.write_all(b"\n")?;
            Ok(())
        });
        let a = s.spawn(move || drain(&mut stdout));
        let b = s.spawn(move || drain(&mut stderr));
        let status = if let Some(limit) = timeout {
            if let Some(status) = child.wait_timeout(limit)? {
                status
            } else {
                let _ = child.kill();
                child.wait()?;
                bail!("{} timed out", bin.display())
            }
        } else {
            child.wait()?
        };
        let written = writer.join().unwrap();
        if status.success() {
            written?;
        }
        Ok(Output {
            status,
            stdout: a.join().unwrap()?,
            stderr: b.join().unwrap()?,
        })
    })
}

pub fn product(req: &Value, out: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(out)?;
    ensure!(
        v["protocol"] == "mrc-component"
            && v["version"] == 1
            && v["trace_id"] == req["trace_id"]
            && v["request_id"] == req["request_id"]
            && v["result"].is_object(),
        "Invalid or uncorrelated component response"
    );
    Ok(v["result"].clone())
}

pub fn reports(out: &[u8]) -> impl Iterator<Item = Value> + '_ {
    out.split(|b| *b == b'\n')
        .filter_map(|row| serde_json::from_slice::<Value>(row).ok())
        .filter(|v| v["record"] == "report")
}

pub fn invoke(bin: &Path, op: &str, input: Value, config: &Value) -> Result<Value> {
    let req = frame(op, input, config.clone());
    let out = exchange(bin, &req, None)?;
    if !out.status.success() {
        let last = reports(&out.stderr)
            .filter(|r| r["trace_id"] == req["trace_id"])
            .last()
            .unwrap_or(Value::Null);
        if op == "goal_get"
            && last["component"] == "mrc-goal"
            && last["code"] == "not_found"
            && last["settlement"] != "uncertain"
        {
            return Ok(Value::Null);
        }
        bail!(
            "{} {} exited {}: {}",
            bin.display(),
            op,
            out.status,
            String::from_utf8_lossy(&out.stderr[out.stderr.len().saturating_sub(2400)..])
        );
    }
    product(&req, &out.stdout)
}

pub fn entries(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let mut paths = fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

pub mod launcher;
