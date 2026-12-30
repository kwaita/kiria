//! Safe file writing: a crash or a full disk must not leave a half-written file.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `data` to a temporary file next to `path`, then renames it over
/// `path`. Symlinks are followed and permissions are kept. Where a rename would
/// change what the file *is* (hard links, another owner, special files, a
/// folder we cannot create files in) it falls back to writing in place.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let is_link = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    let target = match fs::canonicalize(path) {
        Ok(p) => p,
        Err(_) if is_link => return fs::write(path, data), // dangling link
        Err(_) => path.to_path_buf(),
    };
    let meta = fs::metadata(&target).ok();
    if let Some(m) = &meta {
        // `fs::write` reports the permission error for read-only files.
        if !m.is_file() || m.permissions().readonly() {
            return fs::write(&target, data);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if m.nlink() > 1 {
                return fs::write(&target, data);
            }
        }
    }

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = target.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let tmp = dir.join(format!(
        ".kiria-{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return fs::write(&target, data),
        Err(e) => return Err(e),
    };

    #[cfg(unix)]
    if let Some(m) = &meta {
        use std::os::unix::fs::MetadataExt;
        let same_owner = file
            .metadata()
            .is_ok_and(|t| t.uid() == m.uid() && t.gid() == m.gid());
        if !same_owner && std::os::unix::fs::fchown(&file, Some(m.uid()), Some(m.gid())).is_err() {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return fs::write(&target, data);
        }
    }

    let written = (|| {
        file.write_all(data)?;
        if let Some(m) = &meta {
            file.set_permissions(m.permissions())?;
        }
        file.sync_all()
    })();
    drop(file);
    let result = written.and_then(|()| rename_over(&tmp, &target));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// `rename`, retried briefly on Windows where scanners and indexers can hold
/// the destination open for a moment.
fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied && tries < 5 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

/// FNV-1a: stable across runs (std's hasher is not).
pub fn hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("kiria-fs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn replaces_content_and_leaves_no_temp_files() {
        let d = tmp("replace");
        let f = d.join("a.txt");
        write_atomic(&f, b"one").unwrap();
        write_atomic(&f, b"two").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        let _ = fs::remove_dir_all(d);
    }

    #[cfg(unix)]
    #[test]
    fn keeps_permissions_symlinks_and_hard_links() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp("meta");
        let f = d.join("run.sh");
        fs::write(&f, "a").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o750)).unwrap();
        let link = d.join("link");
        std::os::unix::fs::symlink(&f, &link).unwrap();
        write_atomic(&link, b"b").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&f).unwrap(), b"b");
        assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o750);

        let hard = d.join("hard");
        fs::hard_link(&f, &hard).unwrap();
        write_atomic(&f, b"c").unwrap();
        assert_eq!(fs::read(&hard).unwrap(), b"c");
        let _ = fs::remove_dir_all(d);
    }
}
