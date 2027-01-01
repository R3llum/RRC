//! Gives this version of the recompiler a number, so that code from another one is never used.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

/// Everything in a folder, in order of name.
fn hash_folder(folder: &Path, hasher: &mut DefaultHasher) -> std::io::Result<()> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        paths.push(entry?.path());
    }
    paths.sort();
    for path in paths {
        if path.is_dir() {
            hash_folder(&path, hasher)?;
        } else {
            std::fs::read(path)?.hash(hasher);
        }
    }
    Ok(())
}

fn main() -> std::io::Result<()> {
    println!("cargo::rerun-if-changed=src");
    println!("cargo::rerun-if-changed=../../Cargo.lock");
    println!("cargo::rerun-if-env-changed=RRC_BUILD_AS");
    if let Ok(number) = std::env::var("RRC_BUILD_AS") {
        // For profile.py, which knows when the code of its scenes stays the same.
        println!("cargo::rustc-env=RRC_BUILD={number}");
        return Ok(());
    }
    let mut hasher = DefaultHasher::new();
    hash_folder(Path::new("src"), &mut hasher)?;
    std::fs::read("../../Cargo.lock")?.hash(&mut hasher);
    println!("cargo::rustc-env=RRC_BUILD={:016x}", hasher.finish());
    Ok(())
}
