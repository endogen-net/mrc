// Identify the exact provider-source scope even in an uncommitted tree or a
// source distribution without Git. This is not a whole-binary/dependency hash.
use sha2::{Digest, Sha256};
fn main() {
    let paths=["build.rs","Cargo.toml","src/provider.rs","src/provider_evidence.rs","src/stream.rs","src/text.rs"];
    let mut hash=Sha256::new();
    for path in paths {
        println!("cargo:rerun-if-changed={path}");
        let bytes=std::fs::read(path).expect("provider fingerprint source");
        hash.update((path.len() as u64).to_le_bytes());hash.update(path.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());hash.update(bytes);
    }
    println!("cargo:rustc-env=MRC_TURN_PROVIDER_SOURCES_SHA256={:x}",hash.finalize());
    println!("cargo:rustc-env=MRC_TURN_PROVIDER_SOURCE_PATHS={}",paths.join(","));
}
