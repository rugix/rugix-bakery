//! Copying file ranges without filling in holes.
//!
//! Partition artifacts are mostly empty, so disk images copy only their data regions.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;

use nix::errno::Errno;
use nix::unistd::{lseek64, Whence};

/// Copy `length` bytes of `src` at `src_offset` to `dst` at `dst_offset`, skipping holes.
///
/// Only the data regions of `src` are written. The destination range must already read
/// as zeros, for example because `dst` has just been sized with [`File::set_len`], so
/// that the skipped holes leave it with the same content as `src`.
pub fn copy_sparse_range(
    src: &File,
    src_offset: u64,
    dst: &File,
    dst_offset: u64,
    length: u64,
) -> io::Result<()> {
    let end = src_offset
        .checked_add(length)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "range overflows"))?;
    if src.metadata()?.len() < end {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "source ends before the requested range",
        ));
    }
    let mut position = src_offset;
    while position < end {
        let data_start = match lseek64(src.as_raw_fd(), to_offset(position)?, Whence::SeekData) {
            Ok(offset) => offset as u64,
            // There is no data after `position`, only a hole up to the end of the file.
            Err(Errno::ENXIO) => break,
            Err(error) => return Err(error.into()),
        };
        if data_start >= end {
            break;
        }
        let data_end = lseek64(src.as_raw_fd(), to_offset(data_start)?, Whence::SeekHole)?;
        let data_end = (data_end as u64).min(end);
        copy_range(
            src,
            data_start,
            dst,
            dst_offset + (data_start - src_offset),
            data_end - data_start,
        )?;
        position = data_end;
    }
    Ok(())
}

/// Copy a range of bytes, using `copy_file_range` where the filesystems support it.
fn copy_range(
    src: &File,
    src_offset: u64,
    dst: &File,
    dst_offset: u64,
    length: u64,
) -> io::Result<()> {
    let mut src_offset = to_offset(src_offset)?;
    let mut dst_offset = to_offset(dst_offset)?;
    let mut remaining = length;
    while remaining > 0 {
        let chunk = usize::try_from(remaining.min(1 << 30)).expect("chunk fits into usize");
        match nix::fcntl::copy_file_range(
            src,
            Some(&mut src_offset),
            dst,
            Some(&mut dst_offset),
            chunk,
        ) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "source ended during copy",
                ));
            }
            Ok(copied) => remaining -= copied as u64,
            // Copies across filesystems or to filesystems without support fall back to
            // reading and writing.
            Err(Errno::EXDEV | Errno::ENOSYS | Errno::EOPNOTSUPP | Errno::EINVAL) => {
                return copy_range_userspace(
                    src,
                    src_offset as u64,
                    dst,
                    dst_offset as u64,
                    remaining,
                );
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Copy a range of bytes through a buffer.
fn copy_range_userspace(
    src: &File,
    mut src_offset: u64,
    dst: &File,
    mut dst_offset: u64,
    mut remaining: u64,
) -> io::Result<()> {
    let mut buffer = vec![0; 1 << 20];
    while remaining > 0 {
        let chunk =
            usize::try_from(remaining.min(buffer.len() as u64)).expect("chunk fits into usize");
        src.read_exact_at(&mut buffer[..chunk], src_offset)?;
        dst.write_all_at(&buffer[..chunk], dst_offset)?;
        src_offset += chunk as u64;
        dst_offset += chunk as u64;
        remaining -= chunk as u64;
    }
    Ok(())
}

/// Convert a file offset for system calls.
fn to_offset(offset: u64) -> io::Result<i64> {
    i64::try_from(offset)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "file offset is too large"))
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::FileExt;

    use super::{copy_range_userspace, copy_sparse_range};

    /// Verifies that data regions arrive at the right offsets and holes stay zero, with
    /// both copy implementations.
    #[test]
    fn sparse_copy_preserves_content() {
        let directory = tempfile::tempdir().unwrap();
        let src = File::create_new(directory.path().join("src")).unwrap();
        src.set_len(4 << 20).unwrap();
        src.write_all_at(&[1; 4096], 0).unwrap();
        src.write_all_at(&[2; 4096], 2 << 20).unwrap();
        let src = File::open(directory.path().join("src")).unwrap();
        for (name, sparse) in [("sparse", true), ("userspace", false)] {
            let path = directory.path().join(name);
            let dst = File::create_new(&path).unwrap();
            dst.set_len(5 << 20).unwrap();
            if sparse {
                copy_sparse_range(&src, 4096, &dst, 1 << 20, (4 << 20) - 4096).unwrap();
            } else {
                copy_range_userspace(&src, 4096, &dst, 1 << 20, (4 << 20) - 4096).unwrap();
            }
            let content = std::fs::read(&path).unwrap();
            let mut expected = vec![0; 5 << 20];
            expected[(3 << 20) - 4096..(3 << 20)].fill(2);
            assert!(content == expected, "{name} copy differs");
        }
        let dst = File::create_new(directory.path().join("short")).unwrap();
        assert!(copy_sparse_range(&src, 0, &dst, 0, (4 << 20) + 1).is_err());
    }
}
