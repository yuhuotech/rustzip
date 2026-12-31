//! Platform differences live here so the core crates stay platform-independent.

pub mod single_instance;
pub mod update;
mod user_dirs;
pub use user_dirs::{user_directories, UserDirectory};

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

/// Creates a copy-on-write clone when the destination filesystem supports it.
///
/// The destination must not already exist. Unsupported filesystems return an
/// error so callers can choose a cancellable copy path that fits their task.
pub fn reflink_file(source: &Path, destination: &Path) -> io::Result<()> {
    reflink_copy::reflink(source, destination)
}

/// Applies the permission bits of an archive entry.
///
/// Only the lower nine bits are applied: setuid, setgid and sticky bits from an
/// untrusted archive are never restored. A no-op on platforms without Unix modes.
pub fn apply_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o777))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Unix permission bits of a file, when the platform has them.
pub fn mode_of(meta: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Sets the modification time from seconds since the Unix epoch.
pub fn set_mtime(path: &Path, unix_secs: i64) -> io::Result<()> {
    let time = if unix_secs >= 0 {
        UNIX_EPOCH + Duration::from_secs(unix_secs as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(unix_secs.unsigned_abs())
    };
    let file: File = OpenOptions::new().write(true).open(path)?;
    file.set_modified(time)
}

/// Modification time of a file as seconds since the Unix epoch.
pub fn mtime_of(meta: &std::fs::Metadata) -> Option<i64> {
    let t = meta.modified().ok()?;
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok(),
        Err(e) => i64::try_from(e.duration().as_secs()).ok().map(|s| -s),
    }
}

/// True when `a` and `b` are the same existing file.
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Stable file identity for cycle detection when following symbolic links.
pub fn file_identity(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Creates a symbolic link at `link` pointing to `target`.
pub fn create_symlink(target: &str, link: &Path, target_is_dir: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = target_is_dir;
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        if target_is_dir {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link, target_is_dir);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symbolic links are not supported on this platform",
        ))
    }
}

/// Maximum size of an OS download-origin security attribute (`com.apple.quarantine` or MOTW).
const MAX_ORIGIN_TAG_BYTES: usize = 16 * 1024;

/// Opaque OS security origin marker carried from an archive to extracted files
/// (macOS `com.apple.quarantine` xattr, Windows `:Zone.Identifier` ADS).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginTag(Vec<u8>);

impl OriginTag {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Reads the download-origin security attribute from `path`, when the OS sets one.
pub fn read_origin_tag(path: &Path) -> Option<OriginTag> {
    #[cfg(target_os = "macos")]
    {
        macos_read_quarantine(path).map(OriginTag)
    }
    #[cfg(windows)]
    {
        windows_read_motw(path).map(OriginTag)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        None
    }
}

/// Propagates a previously read download-origin security attribute to `path`.
/// Never follows a symbolic link at `path`.
pub fn apply_origin_tag(path: &Path, tag: &OriginTag) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos_write_quarantine(path, &tag.0)
    }
    #[cfg(windows)]
    {
        windows_write_motw(path, &tag.0)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (path, tag);
        Ok(())
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn macos_read_quarantine(path: &Path) -> Option<Vec<u8>> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    const ATTR: &[u8] = b"com.apple.quarantine\0";
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c_path` and `ATTR` are valid NUL-terminated strings; passing null value
    // queries the attribute length without dereferencing an output buffer.
    let size = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            ATTR.as_ptr().cast(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if size <= 0 {
        return None;
    }
    let len = usize::try_from(size).ok()?;
    if len > MAX_ORIGIN_TAG_BYTES {
        return None;
    }
    let mut buf = vec![0u8; len];
    // SAFETY: `buf` is writable for `len` bytes and `c_path`/`ATTR` are valid C strings.
    let got = unsafe {
        libc::getxattr(
            c_path.as_ptr(),
            ATTR.as_ptr().cast(),
            buf.as_mut_ptr().cast(),
            len,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if got <= 0 {
        return None;
    }
    let got = usize::try_from(got).ok()?;
    buf.truncate(got);
    Some(buf)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn macos_write_quarantine(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    const ATTR: &[u8] = b"com.apple.quarantine\0";
    if data.is_empty() || data.len() > MAX_ORIGIN_TAG_BYTES {
        return Ok(());
    }
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // SAFETY: `c_path` and `ATTR` are NUL-terminated, `data` is readable for `data.len()` bytes,
    // and XATTR_NOFOLLOW refuses to follow a symbolic link.
    let rc = unsafe {
        libc::setxattr(
            c_path.as_ptr(),
            ATTR.as_ptr().cast(),
            data.as_ptr().cast(),
            data.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn windows_motw_path(path: &Path) -> std::ffi::OsString {
    let mut os = path.as_os_str().to_os_string();
    os.push(":Zone.Identifier");
    os
}

#[cfg(windows)]
fn windows_read_motw(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = File::open(windows_motw_path(path)).ok()?;
    let mut buf = Vec::new();
    file.take((MAX_ORIGIN_TAG_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    (!buf.is_empty() && buf.len() <= MAX_ORIGIN_TAG_BYTES).then_some(buf)
}

#[cfg(windows)]
fn windows_write_motw(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write;
    if data.is_empty() || data.len() > MAX_ORIGIN_TAG_BYTES {
        return Ok(());
    }
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(windows_motw_path(path))?;
    file.write_all(data)
}

/// Probes the destination volume instead of guessing from the operating system.
/// A temporary directory is removed before returning; the requested destination is not created.
pub fn is_case_sensitive(destination: &Path) -> io::Result<bool> {
    let mut directory = destination;
    loop {
        match std::fs::metadata(directory) {
            Ok(meta) if meta.is_dir() => break,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "destination is not a directory",
                ))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                directory = directory
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
            }
            Err(e) => return Err(e),
        }
    }
    let probe = tempfile::Builder::new()
        .prefix(".rustzip-case-")
        .tempdir_in(directory)?;
    let file = File::create(probe.path().join("case-probe"))?;
    let result = match std::fs::symlink_metadata(probe.path().join("CASE-PROBE")) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    };
    drop(file);
    probe.close()?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_probe_uses_the_existing_volume_and_leaves_no_files() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let target = dir.path().join("not-created/nested");
        let probe = dir.path().join("probe");
        std::fs::write(&probe, b"x").unwrap_or_else(|_| unreachable!());
        let expected = !dir.path().join("PROBE").exists();
        assert_eq!(is_case_sensitive(&target).ok(), Some(expected));
        assert!(!target.exists());
        assert_eq!(
            std::fs::read_dir(dir.path()).map(|d| d.count()).ok(),
            Some(1)
        );
        assert!(is_case_sensitive(&probe).is_err());
    }

    #[test]
    fn mtime_round_trips() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let p = dir.path().join("f");
        let _ = std::fs::write(&p, b"x");
        assert!(set_mtime(&p, 1_700_000_000).is_ok());
        let meta = std::fs::metadata(&p).unwrap_or_else(|_| unreachable!());
        assert_eq!(mtime_of(&meta), Some(1_700_000_000));
    }

    #[cfg(unix)]
    #[test]
    fn special_mode_bits_are_never_restored() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let p = dir.path().join("f");
        let _ = std::fs::write(&p, b"x");
        assert!(apply_mode(&p, 0o4755).is_ok());
        let mode = std::fs::metadata(&p)
            .map(|m| m.permissions().mode())
            .unwrap_or(0);
        assert_eq!(mode & 0o7777, 0o755);
    }

    #[test]
    fn same_file_detects_identity() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let p = dir.path().join("f");
        let _ = std::fs::write(&p, b"x");
        assert!(same_file(&p, &dir.path().join(".").join("f")));
        assert!(!same_file(&p, &dir.path().join("missing")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_quarantine_tag_round_trips_and_never_follows_symlinks() {
        let dir = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let src = dir.path().join("downloaded.zip");
        let extracted = dir.path().join("tool.bin");
        let outside = dir.path().join("outside.bin");
        let link = dir.path().join("link.bin");
        std::fs::write(&src, b"zip").unwrap_or_else(|_| unreachable!());
        std::fs::write(&extracted, b"bin").unwrap_or_else(|_| unreachable!());
        std::fs::write(&outside, b"out").unwrap_or_else(|_| unreachable!());
        std::os::unix::fs::symlink(&outside, &link).unwrap_or_else(|_| unreachable!());

        let sample = OriginTag(b"0081;65000000;Safari;1234-5678".to_vec());
        apply_origin_tag(&src, &sample).unwrap_or_else(|_| unreachable!());
        let read_back = read_origin_tag(&src);
        assert_eq!(read_back.as_ref(), Some(&sample));
        if let Some(tag) = read_back {
            apply_origin_tag(&extracted, &tag).unwrap_or_else(|_| unreachable!());
            assert_eq!(read_origin_tag(&extracted), Some(tag.clone()));
            // Applying onto a symlink must not mark the target behind the link.
            let _ = apply_origin_tag(&link, &tag);
            assert_eq!(read_origin_tag(&outside), None);
        }
    }
}
