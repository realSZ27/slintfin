//! Files the app keeps between runs.
//!
//! The session is plain JSON in the platform's per-user data folder:
//! * Windows: `%LOCALAPPDATA%\Slintfin\data\session.json`
//! * Linux: `~/.local/share/slintfin/session.json`
//! * macOS: `~/Library/Application Support/Slintfin/session.json`

use std::{fs, io, io::Write, path::PathBuf};

use directories::ProjectDirs;

use crate::jellyfin::Session;

fn session_path() -> io::Result<PathBuf> {
    ProjectDirs::from("", "", "Slintfin")
        .map(|dirs| dirs.data_local_dir().join("session.json"))
        .ok_or_else(|| io::Error::other("no home directory"))
}

/// `None` when nobody is logged in, or the file can't be used.
pub fn load_session() -> Option<Session> {
    let json = fs::read(session_path().ok()?).ok()?;
    serde_json::from_slice(&json)
        .inspect_err(|e| eprintln!("ignoring saved session: {e}"))
        .ok()
}

pub fn save_session(session: &Session) -> io::Result<()> {
    let path = session_path()?;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // The file holds the access token. Folders on Windows and macOS are already
    // private to the user; on Linux the file has to be.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)?
        .write_all(&serde_json::to_vec_pretty(session)?)
}

pub fn delete_session() {
    let result = session_path().and_then(fs::remove_file);
    if let Err(e) = result
        && e.kind() != io::ErrorKind::NotFound
    {
        eprintln!("could not delete the saved session: {e}");
    }
}
