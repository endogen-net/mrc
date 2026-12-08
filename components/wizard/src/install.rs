use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Read,
    os::unix::fs::PermissionsExt,
};
use zip::ZipArchive;

pub struct Bundle {
    zip: ZipArchive<File>,
    manifest: Vec<u8>,
}
impl Bundle {
    pub fn open(path: &Path) -> Result<Self> {
        let mut zip = ZipArchive::new(File::open(path)?)?;
        let mut manifest = Vec::new();
        zip.by_name("manifest.json")?.read_to_end(&mut manifest)?;
        Ok(Self { zip, manifest })
    }
    pub fn extract(&mut self, stage: &Path) -> Result<Vec<String>> {
        let entries: BTreeMap<String, String> = serde_json::from_slice(&self.manifest)?;
        let mut names = Vec::new();
        for (name, hash) in entries {
            let allowed = name.strip_prefix("bin/")
                .is_some_and(|n| (n.starts_with("mrc-") || n == "mrcd") && !n.contains('/'));
            ensure!(allowed, "invalid bundle entry {name}");
            let path = stage.join(&name);
            fs::create_dir_all(path.parent().unwrap())?;
            let mut source = self.zip.by_name(&name)?;
            let mut out = File::create_new(&path)?;
            let mut digest = Sha256::new();
            let mut buf = [0; 65536];
            loop {
                let n = source.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                digest.update(&buf[..n]);
            }
            ensure!(
                format!("{:x}", digest.finalize()) == hash,
                "Damaged bundle member: {name}"
            );
            out.set_permissions(fs::Permissions::from_mode(0o700))?;
            names.push(name);
        }
        fs::write(stage.join("manifest.json"), &self.manifest)?;
        names.push("manifest.json".into());
        names.sort_by_key(|n| !n.starts_with("bin/"));
        Ok(names)
    }
}
pub fn flock(f: &File, mode: i32) -> Result<()> {
    if unsafe { libc::flock(f.as_raw_fd(), mode) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
pub fn lock(path: &Path) -> Result<File> {
    fs::create_dir_all(path.parent().unwrap())?;
    let f = File::options().append(true).create(true).open(path)?;
    flock(&f, libc::LOCK_EX)?;
    Ok(f)
}
