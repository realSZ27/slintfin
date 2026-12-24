//! Error messages for finding problems later. They go to the terminal, if there
//! is one, and to `log.txt` next to the settings. Never log a stream URL: those
//! contain the access token.

use std::{
    fmt::Arguments,
    fs::{self, File},
    io::{self, Write},
    sync::{Mutex, OnceLock},
};

use crate::storage;

static FILE: OnceLock<Mutex<File>> = OnceLock::new();

/// Like `println!`.
macro_rules! log {
    ($($message:tt)*) => {
        $crate::log::write(format_args!($($message)*))
    };
}

/// Starts a new file. The one from the run before is kept as `log.old.txt`.
pub fn init() {
    match open() {
        Ok(file) => _ = FILE.set(Mutex::new(file)),
        Err(e) => log!("could not open the log file: {e}"),
    }
    log!(
        "Slintfin {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        to_file(format_args!("{panic}"));
        print(panic);
    }));
}

fn open() -> io::Result<File> {
    let path = storage::path("log.txt")?;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    // Fails on the first start, when there is none.
    let _ = fs::rename(&path, path.with_file_name("log.old.txt"));
    File::create(path)
}

/// Use `log!` instead.
pub fn write(message: Arguments) {
    eprintln!("{message}");
    to_file(message);
}

fn to_file(message: Arguments) {
    if let Some(file) = FILE.get() {
        let time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        // A panic elsewhere doesn't make the file unusable.
        let mut file = file.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(file, "{time} {message}");
    }
}
