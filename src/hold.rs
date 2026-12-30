//! Holds a file while Kiria has unsaved edits to it, so that other programs
//! cannot save over it.
//!
//! Windows: the file is opened without write/delete sharing, which the system
//! enforces. Linux and macOS have no mandatory locks, so the write permission
//! is removed for as long as the file is held. That stops editors that respect
//! read-only files; it cannot stop root, or a program that replaces the file.
//! The original permission is noted on disk so that a crash does not leave the
//! file read-only for good (see [`restore_left_behind`]).

use std::io;
use std::path::{Path, PathBuf};

pub struct Hold {
    path: PathBuf,
    #[cfg(unix)]
    target: PathBuf,
    #[cfg(unix)]
    mode: u32,
    #[cfg(unix)]
    note: PathBuf,
    #[cfg(windows)]
    _file: std::fs::File,
}

impl Hold {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `Ok(None)`: the file is read-only already, so there is nothing to do.
    #[cfg(unix)]
    pub fn acquire(path: &Path, notes: &Path) -> io::Result<Option<Hold>> {
        use std::fs;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;

        let target = fs::canonicalize(path)?;
        let meta = fs::metadata(&target)?;
        let mode = meta.permissions().mode() & 0o7777;
        if !meta.is_file() || mode & 0o222 == 0 {
            return Ok(None);
        }
        fs::create_dir_all(notes)?;
        let note = notes.join(format!("{:x}.hold", crate::fsutil::hash(target.as_os_str().as_bytes())));
        // Written first: if we die right after the chmod it can still be undone.
        let mut record = format!("{mode}\n").into_bytes();
        record.extend_from_slice(target.as_os_str().as_bytes());
        fs::write(&note, record)?;
        if let Err(e) = fs::set_permissions(&target, fs::Permissions::from_mode(mode & !0o222)) {
            let _ = fs::remove_file(&note);
            return Err(e);
        }
        Ok(Some(Hold { path: path.to_path_buf(), target, mode, note }))
    }

    #[cfg(windows)]
    pub fn acquire(path: &Path, _notes: &Path) -> io::Result<Option<Hold>> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        if std::fs::metadata(path)?.permissions().readonly() {
            return Ok(None);
        }
        let file = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path)?;
        Ok(Some(Hold { path: path.to_path_buf(), _file: file }))
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            restore(&self.target, self.mode);
            let _ = std::fs::remove_file(&self.note);
        }
    }
}

/// Gives the write permission back, unless someone else changed the mode since.
#[cfg(unix)]
fn restore(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let held = std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o7777 == mode & !0o222);
    if held {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
}

/// Undoes the holds noted in `notes` by an instance that is no longer running.
pub fn restore_left_behind(notes: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(entries) = std::fs::read_dir(notes) else { return };
        for note in entries.flatten().map(|e| e.path()) {
            if note.extension().is_none_or(|x| x != "hold") {
                continue;
            }
            if let Ok(record) = std::fs::read(&note) {
                if let Some(cut) = record.iter().position(|&b| b == b'\n') {
                    if let Ok(mode) = String::from_utf8_lossy(&record[..cut]).parse() {
                        restore(Path::new(std::ffi::OsStr::from_bytes(&record[cut + 1..])), mode);
                    }
                }
            }
            let _ = std::fs::remove_file(note);
        }
    }
    #[cfg(not(unix))]
    let _ = notes; // Windows closes the handle when a process dies.
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn hold_removes_write_permission_and_gives_it_back() {
        let d = std::env::temp_dir().join(format!("kiria-hold-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let (f, notes) = (d.join("a b.txt"), d.join("notes"));
        fs::write(&f, "x").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o664)).unwrap();

        let hold = Hold::acquire(&f, &notes).unwrap().unwrap();
        assert_eq!(mode(&f), 0o444);
        assert!(Hold::acquire(&f, &notes).unwrap().is_none());
        drop(hold);
        assert_eq!(mode(&f), 0o664);

        // A crash: the guard never runs, the next start cleans up.
        std::mem::forget(Hold::acquire(&f, &notes).unwrap());
        restore_left_behind(&notes);
        assert_eq!(mode(&f), 0o664);
        assert_eq!(fs::read_dir(&notes).unwrap().count(), 0);
        let _ = fs::remove_dir_all(d);
    }
}
