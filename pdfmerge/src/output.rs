use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Zieldatei, die erst mit `commit` an ihren Platz kommt. Bis dahin steht alles in einer
/// Nebendatei, eine vorhandene Zieldatei bleibt bei Fehlern unberührt.
pub struct Output {
    file: File,
    draft: PathBuf,
    target: PathBuf,
    done: bool,
}

impl Output {
    pub fn create(target: &Path) -> io::Result<Output> {
        let name = target.file_name().ok_or_else(|| io::Error::other("kein Dateiname"))?;
        let mut draft = std::ffi::OsString::from(".");
        draft.push(name);
        // In Containern wiederholen sich Prozessnummern. Die Zeit verhindert, dass der Rest
        // eines abgebrochenen Laufs den nächsten aufhält.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        draft.push(format!(".{}-{now}.tmp", std::process::id()));
        let draft = target.with_file_name(draft);
        let file = File::create_new(&draft)?;
        Ok(Output { file, draft, target: target.to_path_buf(), done: false })
    }

    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.file.write_all(data)
    }

    pub fn commit(mut self) -> io::Result<()> {
        self.file.sync_all()?;
        fs::rename(&self.draft, &self.target)?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if !self.done {
            let _ = fs::remove_file(&self.draft);
        }
    }
}
