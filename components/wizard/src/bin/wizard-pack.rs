use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
};
use zip::{write::FileOptions, ZipWriter};

fn pack() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let binaries = PathBuf::from(args.next().context("expected component directory")?);
    let output = PathBuf::from(args.next().context("expected destination")?);
    let builders = env::current_exe()?.parent().unwrap().to_owned();
    let mut members = BTreeMap::new();
    for arg in args {
        let name = arg
            .into_string()
            .map_err(|_| anyhow::anyhow!("invalid executable name"))?;
        ensure!(
            (name.starts_with("mrc-") || name == "mrcd") && !name.contains('/'),
            "invalid component: {name}"
        );
        let path = binaries.join(&name);
        ensure!(
            path.metadata()?.permissions().mode() & 0o111 != 0,
            "{} is not executable",
            path.display()
        );
        members.insert(format!("bin/{name}"), path);
    }
    ensure!(!members.is_empty(), "empty bundle");
    let dir = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(".".as_ref());
    println!("  Preparing bundle launcher -> {}", output.display());
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    io::copy(
        &mut File::open(builders.join("mrc-witch-launcher"))?,
        &mut tmp,
    )?;
    let mut archive = ZipWriter::new(tmp.as_file_mut());
    let mut hashes = BTreeMap::new();
    let opts = FileOptions::default().large_file(true);
    let total = members.len();
    for (index, (name, path)) in members.into_iter().enumerate() {
        println!("  [{}/{}] Compressing {name}", index + 1, total);
        archive.start_file(&name, opts)?;
        let mut file = File::open(path)?;
        let mut h = Sha256::new();
        let mut buf = [0; 65536];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            archive.write_all(&buf[..n])?;
            h.update(&buf[..n]);
        }
        hashes.insert(name, format!("{:x}", h.finalize()));
    }
    let rows = hashes
        .iter()
        .map(|(k, v)| format!("{k:?}: {v:?}"))
        .collect::<Vec<_>>();
    println!("  Writing manifest and finalizing bundle");
    archive.start_file("manifest.json", opts)?;
    write!(archive, "{{{}}}", rows.join(", "))?;
    archive.finish()?;
    drop(archive);
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    tmp.persist(&output)?;
    println!("  Bundle ready: {}", output.display());
    Ok(())
}
fn main() {
    if let Err(e) = pack() {
        eprintln!("wizard-pack: {e:#}");
        std::process::exit(1)
    }
}
