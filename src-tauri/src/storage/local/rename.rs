//! Moving a finished part file to its name without writing over a file
//! that's there (the Mac repo's docs/more-destinations.md, "Local folder":
//! "only if new" uses an exclusive rename). Std only, plus the platform's
//! own call, so it can be type-checked for Windows and Linux on its own.

use std::io;
use std::path::Path;

/// Renames `from` to `to` unless `to` exists, in one step where the
/// system has one: `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` on
/// Windows, `renameat2` with `RENAME_NOREPLACE` on Linux (a hard link and
/// an unlink where the file system doesn't take it), a hard link and an
/// unlink elsewhere. A taken name is `ErrorKind::AlreadyExists`.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    platform(from, to)
}

#[cfg(windows)]
fn platform(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};

    let wide = |path: &Path| path.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both are NUL-terminated wide strings that outlive the call.
    let moved = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if moved != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) => Err(io::Error::new(io::ErrorKind::AlreadyExists, error)),
        _ => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn platform(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c = |path: &Path| CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
    let (from_c, to_c) = (c(from)?, c(to)?);
    // SAFETY: both are NUL-terminated paths that outlive the call.
    let result = unsafe { libc::renameat2(libc::AT_FDCWD, from_c.as_ptr(), libc::AT_FDCWD, to_c.as_ptr(), libc::RENAME_NOREPLACE) };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EEXIST) => Err(io::Error::new(io::ErrorKind::AlreadyExists, error)),
        // A file system (or kernel) without RENAME_NOREPLACE: NFS, some
        // FUSE and SMB mounts.
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) => link_and_unlink(from, to),
        _ => Err(error),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn platform(from: &Path, to: &Path) -> io::Result<()> {
    link_and_unlink(from, to)
}

/// A hard link fails when the name is taken; then the part file goes. A
/// file system without hard links (FAT, many SMB mounts) gets a check and
/// a plain rename, which leaves a short window.
#[cfg(not(windows))]
fn link_and_unlink(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) if std::fs::symlink_metadata(to).is_ok() => Err(io::Error::from(io::ErrorKind::AlreadyExists)),
        Err(_) => std::fs::rename(from, to),
    }
}
