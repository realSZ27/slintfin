//! mpv's own log messages, which say much more than its error codes.

use std::sync::OnceLock;

use libmpv2::{Error, Mpv, events::Event};
use libmpv2_sys as sys;
use log::{Level, LevelFilter};

use super::context;

/// Its own client: messages must not use up the event queue of `events`.
static CLIENT: OnceLock<&'static Mpv> = OnceLock::new();

/// Copies mpv's messages to the log.
pub fn forward_messages(mpv: &'static Mpv) {
    let version = |name| mpv.get_property::<String>(name).unwrap_or_default();
    let (major, minor) = context::api_version();
    log::info!(
        "{}, API {major}.{minor}, FFmpeg {}",
        version("mpv-version"),
        version("ffmpeg-version"),
    );
    let client: &'static Mpv = match mpv.create_client(Some("log")) {
        Ok(client) => Box::leak(Box::new(client)),
        Err(e) => return log::error!("no messages from mpv: {}", describe(&e)),
    };
    let _ = CLIENT.set(client);
    set_message_level(log::max_level());
    std::thread::spawn(move || {
        loop {
            match client.wait_event(-1.0) {
                Some(Ok(Event::Shutdown)) => break,
                Some(Ok(Event::LogMessage {
                    prefix,
                    level,
                    text,
                    ..
                })) => {
                    let level = match level {
                        "fatal" | "error" => Level::Error,
                        "warn" => Level::Warn,
                        "info" => Level::Info,
                        "v" => Level::Debug,
                        _ => Level::Trace,
                    };
                    log::log!(target: "mpv", level, "{prefix}: {}", text.trim_end());
                }
                _ => {}
            }
        }
    });
}

/// Call when the level of the log changes.
pub fn set_message_level(level: LevelFilter) {
    let Some(client) = CLIENT.get() else { return };
    let name = match level {
        LevelFilter::Off => c"no",
        LevelFilter::Error => c"error",
        LevelFilter::Warn => c"warn",
        LevelFilter::Info => c"info",
        LevelFilter::Debug => c"v",
        // mpv's "trace" has messages for every packet.
        LevelFilter::Trace => c"debug",
    };
    // SAFETY: the client is never freed, and the name is a valid string.
    let status = unsafe { sys::mpv_request_log_messages(client.ctx.as_ptr(), name.as_ptr()) };
    if status < 0 {
        log::error!("no messages from mpv: {}", describe(&Error::Raw(status)));
    }
}

/// "invalid parameter (mpv error -4)" instead of `Raw(-4)`.
pub fn describe(error: &Error) -> String {
    let Error::Raw(code) = error else {
        return error.to_string();
    };
    // SAFETY: gives a constant string for every number.
    let text = unsafe { std::ffi::CStr::from_ptr(sys::mpv_error_string(*code)) };
    format!("{} (mpv error {code})", text.to_string_lossy())
}
