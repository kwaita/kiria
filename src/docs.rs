use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct Jump {
    pub start: usize,
    pub end: usize,
}

pub struct Doc {
    pub id: u64,
    pub path: Option<PathBuf>,
    pub untitled_name: String,
    pub text: String,
    pub dirty: bool,
    pub crlf: bool,
    pub jump: Option<Jump>,
}

impl Doc {
    pub fn untitled(id: u64, n: u32) -> Self {
        Self {
            id,
            path: None,
            untitled_name: format!("Untitled-{n}"),
            text: String::new(),
            dirty: false,
            crlf: false,
            jump: None,
        }
    }

    pub fn open(id: u64, path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        if meta.len() > MAX_FILE_BYTES {
            return Err(io::Error::other("file is larger than 8 MB"));
        }
        let bytes = fs::read(path)?;
        let raw = String::from_utf8(bytes)
            .map_err(|_| io::Error::other("not a UTF-8 text file"))?;
        let crlf = raw.contains("\r\n");
        let text = if crlf { raw.replace("\r\n", "\n") } else { raw };
        Ok(Self {
            id,
            path: Some(path.to_path_buf()),
            untitled_name: String::new(),
            text,
            dirty: false,
            crlf,
            jump: None,
        })
    }

    pub fn name(&self) -> String {
        match &self.path {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string()),
            None => self.untitled_name.clone(),
        }
    }

    pub fn save_to(&mut self, path: &Path) -> io::Result<()> {
        if self.crlf {
            fs::write(path, self.text.replace('\n', "\r\n"))?;
        } else {
            fs::write(path, &self.text)?;
        }
        self.path = Some(path.to_path_buf());
        self.dirty = false;
        Ok(())
    }
}
