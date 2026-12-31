use rz_core::{Error, Result};
use std::path::{Component, Path, PathBuf};

/// Windows device names that must never be created as files.
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Joins an archive path onto `root`, rejecting anything that could escape it:
/// `..`, absolute paths, drive letters, backslash tricks and Windows reserved names.
pub fn safe_join(root: &Path, entry_path: &str) -> Result<PathBuf> {
    let bad = || Error::UnsafePath(entry_path.to_string());
    let normalized = entry_path.replace('\\', "/");
    if normalized.is_empty() || normalized.contains('\0') {
        return Err(bad());
    }
    let mut out = root.to_path_buf();
    let mut depth = 0usize;
    for part in Path::new(&normalized).components() {
        match part {
            Component::Normal(name) => {
                let name = name.to_str().ok_or_else(bad)?;
                if name.contains(':') {
                    return Err(bad());
                }
                let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
                if RESERVED.contains(&stem.as_str()) {
                    return Err(bad());
                }
                out.push(name);
                depth += 1;
            }
            Component::CurDir => {}
            _ => return Err(bad()),
        }
    }
    if depth == 0 {
        return Err(bad());
    }
    Ok(out)
}

const MAX_SYMLINK_TARGET_BYTES: usize = 4096;

/// Validates a symbolic link target stored at `entry_path` (archive-relative).
///
/// Only non-empty relative targets without NUL bytes, drive letters, or Windows
/// reserved device names whose resolved path stays strictly inside the archive /
/// extraction root are accepted. Returns the normalized POSIX target string and
/// the resolved root-relative path.
pub fn safe_symlink_target(entry_path: &str, target: &str) -> Option<(String, String)> {
    if target.is_empty() || target.len() > MAX_SYMLINK_TARGET_BYTES || target.contains('\0') {
        return None;
    }
    let normalized_target = target.replace('\\', "/");
    if normalized_target.starts_with('/') || normalized_target.contains(':') {
        return None;
    }
    let clean_entry = rz_core::clean_path(entry_path);
    if clean_entry.is_empty() {
        return None;
    }
    let mut stack: Vec<&str> = match clean_entry.rsplit_once('/') {
        Some((parent, _)) => parent.split('/').filter(|p| !p.is_empty()).collect(),
        None => Vec::new(),
    };
    if stack.contains(&"..") {
        return None;
    }
    for part in normalized_target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                stack.pop()?;
            }
            name => {
                let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
                if RESERVED.contains(&stem.as_str()) {
                    return None;
                }
                stack.push(name);
            }
        }
    }
    if stack.is_empty() {
        return None;
    }
    let resolved = stack.join("/");
    Some((normalized_target, resolved))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from("/out")
    }

    #[test]
    fn accepts_normal_paths() {
        assert_eq!(
            safe_join(&root(), "a/b.txt").ok(),
            Some(PathBuf::from("/out/a/b.txt"))
        );
        assert_eq!(
            safe_join(&root(), "./a").ok(),
            Some(PathBuf::from("/out/a"))
        );
        assert!(safe_join(&root(), "文档/说明.md").is_ok());
    }

    #[test]
    fn rejects_escapes() {
        for p in [
            "../x",
            "a/../../x",
            "/etc/passwd",
            "C:/x",
            "..\\x",
            "a\\..\\..\\x",
            "",
            "NUL",
            "con.txt",
            "a/b:c",
        ] {
            assert!(safe_join(&root(), p).is_err(), "should reject {p:?}");
        }
    }

    #[test]
    fn validates_safe_and_unsafe_symlink_targets() {
        assert_eq!(
            safe_symlink_target("dir/link", "../ok.txt"),
            Some(("../ok.txt".into(), "ok.txt".into()))
        );
        assert_eq!(
            safe_symlink_target("app/Current", "Versions/A"),
            Some(("Versions/A".into(), "app/Versions/A".into()))
        );
        for (entry, target) in [
            ("link", "/etc/passwd"),
            ("link", "../outside"),
            ("dir/link", "../../outside"),
            ("link", "C:/Windows/win.ini"),
            ("link", ""),
            ("link", "a\0b"),
            ("dir/link", ".."),
            ("dir/link", "CON.txt"),
        ] {
            assert!(
                safe_symlink_target(entry, target).is_none(),
                "should reject ({entry:?} -> {target:?})"
            );
        }
    }
}
