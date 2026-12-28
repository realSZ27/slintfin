//! Files the app keeps between runs, as plain JSON (and a log) in the platform's per-user
//! data folder:
//! * Windows: `%LOCALAPPDATA%\Slintfin\data\`
//! * Linux: `~/.local/share/slintfin/`
//! * macOS: `~/Library/Application Support/Slintfin/`

use std::{fs, io, io::Write, path::PathBuf};

use directories::ProjectDirs;
use serde::{Serialize, de::DeserializeOwned};

use crate::jellyfin::Session;

const SESSION: &str = "session.json";
/// What the settings page shows.
pub const SETTINGS: &str = "settings.json";
/// The audio and subtitles picked for each show.
pub const TRACKS: &str = "tracks.json";
/// The login of Seerr.
pub const SEERR: &str = "seerr.json";
/// What the home page last showed.
pub const HOME: &str = "home.json";

pub fn path(name: &str) -> io::Result<PathBuf> {
    ProjectDirs::from("", "", "Slintfin")
        .map(|dirs| dirs.data_local_dir().join(name))
        .ok_or_else(|| io::Error::other("no home directory"))
}

/// For downloaded images, which can be deleted at any time.
pub fn image_folder() -> io::Result<PathBuf> {
    ProjectDirs::from("", "", "Slintfin")
        .map(|dirs| dirs.cache_dir().join("images"))
        .ok_or_else(|| io::Error::other("no home directory"))
}

/// `None` when there is no such file, or it can't be used.
pub fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
    let json = path(name)
        .and_then(fs::read)
        .inspect_err(|e| match e.kind() {
            io::ErrorKind::NotFound => log::debug!("there is no {name}"),
            _ => log::warn!("could not read {name}: {e}"),
        })
        .ok()?;
    serde_json::from_slice(&json)
        .inspect_err(|e| log::warn!("ignoring {name}: {e}"))
        .ok()
}

/// Failing only means that the next start won't know about it.
pub fn save<T: Serialize>(name: &str, value: &T) {
    if let Err(e) = write(name, value) {
        log::warn!("could not save {name}: {e}");
    }
}

fn write<T: Serialize>(name: &str, value: &T) -> io::Result<()> {
    let path = path(name)?;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // The sessions hold access tokens. Folders on Windows and macOS are
    // already private to the user; on Linux the file has to be.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)?
        .write_all(&serde_json::to_vec_pretty(value)?)
}

/// `None` when nobody is logged in.
pub fn load_session() -> Option<Session> {
    load(SESSION)
}

pub fn save_session(session: &Session) {
    save(SESSION, session);
}

pub fn delete_session() {
    delete(SESSION);
}

pub fn delete(name: &str) {
    let result = path(name).and_then(fs::remove_file);
    if let Err(e) = result
        && e.kind() != io::ErrorKind::NotFound
    {
        log::warn!("could not delete {name}: {e}");
    }
}
