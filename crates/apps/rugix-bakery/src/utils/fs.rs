//! Filesystem helpers.

use std::fs;
use std::path::Path;

use reportify::ResultExt;
use xscript::{run, Run};

use crate::BakeryResult;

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
