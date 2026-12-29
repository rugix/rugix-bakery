//! Filesystem helpers.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{chown, MetadataExt};
use std::path::Path;

use reportify::ResultExt;
use xscript::{run, Run};

use crate::BakeryResult;

/// Keep private files readable by the owner of the bind-mounted checkout,
/// including when the container runs as root under Docker.
pub fn assign_project_owner(project: &Path, path: &Path) -> BakeryResult<()> {
    let owner = fs::metadata(project).whatever("unable to inspect project owner")?;
    let output = fs::metadata(path).whatever("unable to inspect output owner")?;
    if (owner.uid(), owner.gid()) != (output.uid(), output.gid()) {
        chown(path, Some(owner.uid()), Some(owner.gid()))
            .whatever("unable to set project ownership")?;
    }
    Ok(())
}

/// Copy the directory tree `src` to `dst`, preserving modes, ownership, and timestamps.
pub fn copy_recursive(src: impl AsRef<Path>, dst: impl AsRef<Path>) -> BakeryResult<()> {
    let src = src.as_ref();
    let dst = dst.as_ref();
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).whatever("unable to create destination directory")?;
    }
    run!(["cp", "-rTp", src, dst])
        .whatever_with(|_| format!("unable to copy {src:?} to {dst:?}"))?;
    Ok(())
}

/// SHA-256 of a stream without buffering it in memory.
pub fn digest(reader: &mut impl Read) -> BakeryResult<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = reader.read(&mut buffer).whatever("unable to hash input")?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(hash.finalize().into())
}

/// SHA-256 of a file.
pub fn file_digest(path: &Path) -> BakeryResult<[u8; 32]> {
    digest(&mut fs::File::open(path).whatever_with(|_| format!("unable to open {path:?}"))?)
}
