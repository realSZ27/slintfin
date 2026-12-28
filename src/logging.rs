//! Writes what is logged with the `log` crate to `log.txt`, next to the settings, and
//! to the terminal, if there is one. The messages of mpv and of other crates end up
//! there, too. Access tokens are removed from all of them.
//!
//! What the levels are for:
//! * error: something the user wanted doesn't work
//! * warn: something is wrong, but the app can do without it
//! * info: what one needs to know about every problem: versions, graphics, videos
//! * debug: what the app does, such as pages and requests, and mpv's verbose messages
//! * trace: everything, also from other crates. This can get large.

use std::{
    backtrace::Backtrace,
    fmt::Arguments,
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
    process::Command,
    sync::{Mutex, OnceLock},
};

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::storage;

/// Overrides the level from the settings until that is changed.
const LEVEL_VARIABLE: &str = "SLINTFIN_LOG";
const FILE_NAME: &str = "log.txt";
const OLD_FILE_NAME: &str = "log.old.txt";
/// In bytes. Then a new file starts.
const MAX_SIZE: u64 = 20 << 20;

static FILE: OnceLock<Mutex<LogFile>> = OnceLock::new();
/// Access tokens.
static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct LogFile {
    file: File,
    size: u64,
}

struct Logger;

/// Starts a new file. The one from the run before is kept as `log.old.txt`.
pub fn init() {
    let opened = open();
    if let Ok(file) = &opened
        && let Ok(file) = file.try_clone()
    {
        let _ = FILE.set(Mutex::new(LogFile { file, size: 0 }));
    }
    log::set_max_level(level_from_environment().unwrap_or(LevelFilter::Info));
    log::set_logger(&Logger).expect("there is only one logger");
    log::info!("{}", system());
    if let Err(e) = opened {
        log::error!("could not open the log file: {e}");
    }
    std::panic::set_hook(Box::new(|panic| {
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("without a name");
        // Not with `log`, so that the level can't hide it.
        write(format_args!("PANIC in thread {thread}: {panic}"));
        // Released versions for Windows come without the names of functions.
        if cfg!(any(not(windows), debug_assertions)) {
            write(format_args!("{}", Backtrace::force_capture()));
        }
    }));
}

/// Applies the level from the settings, at the start.
pub fn set_initial_level(level: LevelFilter) {
    log::set_max_level(level_from_environment().unwrap_or(level));
}

fn level_from_environment() -> Option<LevelFilter> {
    std::env::var(LEVEL_VARIABLE).ok()?.parse().ok()
}

/// Never writes `secret` to the log.
pub fn hide(secret: &str) {
    let mut secrets = SECRETS.lock().unwrap_or_else(|e| e.into_inner());
    if !secret.is_empty() && !secrets.iter().any(|known| known == secret) {
        secrets.push(secret.to_string());
    }
}

pub fn path() -> io::Result<PathBuf> {
    storage::path(FILE_NAME)
}

/// Opens the file in the program that the system has for text.
pub fn show_file() {
    let path = match path() {
        Ok(path) => path,
        Err(e) => return log::error!("there is no log file: {e}"),
    };
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    // The program may keep running for as long as the file is open.
    std::thread::spawn(move || {
        if let Err(e) = Command::new(program).arg(path).status() {
            log::error!("could not open the log file with {program}: {e}");
        }
    });
}

fn open() -> io::Result<File> {
    let path = path()?;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    // Fails on the first start, when there is none.
    let _ = fs::rename(&path, path.with_file_name(OLD_FILE_NAME));
    File::create(path)
}

/// The app and what it runs on.
fn system() -> String {
    let mut system = format!(
        "Slintfin {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    if cfg!(target_os = "linux") {
        let release = fs::read_to_string("/etc/os-release").unwrap_or_default();
        let name = release
            .lines()
            .find_map(|line| line.strip_prefix("PRETTY_NAME="));
        system += &format!(", {}", name.unwrap_or("unknown").trim_matches('"'));
        for name in ["XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP"] {
            if let Ok(value) = std::env::var(name) {
                system += &format!(", {value}");
            }
        }
        if std::env::var_os("APPIMAGE").is_some() {
            system += ", AppImage";
        }
    }
    system
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        let ours = [env!("CARGO_CRATE_NAME"), "mpv", "http"];
        let target = metadata.target().split("::").next().unwrap_or_default();
        // Other crates have a lot to say that is only interesting to them.
        let max = match log::max_level() {
            max if ours.contains(&target) => max,
            LevelFilter::Trace => LevelFilter::Debug,
            max => max.min(LevelFilter::Warn),
        };
        metadata.level() <= max
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let level = match record.level() {
            Level::Error => "ERROR",
            Level::Warn => "WARN ",
            Level::Info => "INFO ",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        };
        let own = concat!(env!("CARGO_CRATE_NAME"), "::");
        let target = record.target();
        let target = target.strip_prefix(own).unwrap_or(target);
        write(format_args!("{level} {target}: {}", record.args()));
    }

    fn flush(&self) {}
}

fn write(message: Arguments) {
    let time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let line = redact(format!("{time} {message}\n"));
    // Fails if there is no terminal.
    let _ = io::stderr().write_all(line.as_bytes());
    let Some(log) = FILE.get() else { return };
    // A panic elsewhere doesn't make the file unusable.
    let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
    if log.size > MAX_SIZE
        && let Ok(file) = open()
    {
        *log = LogFile { file, size: 0 };
        let _ = writeln!(log.file, "{time} continues {OLD_FILE_NAME}, {}", system());
    }
    log.size += line.len() as u64;
    let _ = log.file.write_all(line.as_bytes());
}

/// Removes access tokens, also those that nobody told us about.
fn redact(mut text: String) -> String {
    const HIDDEN: &str = "[hidden]";
    let secrets = SECRETS.lock().unwrap_or_else(|e| e.into_inner());
    for secret in secrets.iter() {
        if text.contains(secret) {
            text = text.replace(secret, HIDDEN);
        }
    }
    drop(secrets);
    // In the URLs of streams and subtitles.
    for name in ["apikey=", "api_key="] {
        let mut from = 0;
        // Doesn't change the length, so that the positions fit.
        while let Some(found) = text[from..].to_ascii_lowercase().find(name) {
            let start = from + found + name.len();
            let value = &text[start..];
            let length = value.find(|c: char| !c.is_ascii_alphanumeric() && c != '%');
            let end = start + length.unwrap_or(value.len());
            if end > start {
                text.replace_range(start..end, HIDDEN);
            }
            from = start;
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_tokens() {
        let url = "http://a/stream?static=true&ApiKey=0123abc&x=1 and api_key=4d\n";
        assert_eq!(
            redact(url.to_string()),
            "http://a/stream?static=true&ApiKey=[hidden]&x=1 and api_key=[hidden]\n"
        );
        assert_eq!(redact("ApiKey= ü".to_string()), "ApiKey= ü");

        hide("");
        hide("5ecre7");
        assert_eq!(redact("Token 5ecre7, ü".to_string()), "Token [hidden], ü");
    }
}
