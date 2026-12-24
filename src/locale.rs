//! Formats the time of day the way the user has set up their system.

use chrono::{DateTime, Local};

/// Such as "9:41 PM" or "21:41".
#[cfg(windows)]
pub fn time_of_day(time: DateTime<Local>) -> String {
    use chrono::Timelike;
    use windows_sys::Win32::{
        Foundation::SYSTEMTIME,
        Globalization::{GetTimeFormatEx, TIME_NOSECONDS},
    };

    let system_time = SYSTEMTIME {
        wHour: time.hour() as u16,
        wMinute: time.minute() as u16,
        // Not part of the result, but it has to be a valid date.
        wYear: 2000,
        wMonth: 1,
        wDay: 1,
        ..Default::default()
    };
    let mut text = [0u16; 64];
    // SAFETY: the time and the buffer outlive the call, and null means the
    // user's own locale and time format.
    let length = unsafe {
        GetTimeFormatEx(
            std::ptr::null(),
            TIME_NOSECONDS,
            &system_time,
            std::ptr::null(),
            text.as_mut_ptr(),
            text.len() as i32,
        )
    };
    match length {
        ..=0 => format(time, false),
        // The length includes the final zero.
        length => String::from_utf16_lossy(&text[..length as usize - 1]),
    }
}

#[cfg(unix)]
pub fn time_of_day(time: DateTime<Local>) -> String {
    use std::{ffi::CStr, sync::LazyLock};

    static TWELVE_HOURS: LazyLock<bool> = LazyLock::new(|| {
        // SAFETY: the locale is only used and freed in here. This leaves the
        // locale of the program alone, which mpv needs to be "C" for numbers.
        let format = unsafe {
            let locale = libc::newlocale(libc::LC_TIME_MASK, c"".as_ptr(), std::ptr::null_mut());
            if locale.is_null() {
                return false;
            }
            let format = libc::nl_langinfo_l(libc::T_FMT, locale);
            let format = CStr::from_ptr(format).to_string_lossy().into_owned();
            libc::freelocale(locale);
            format
        };
        ["%r", "%I", "%l", "%p"]
            .iter()
            .any(|code| format.contains(code))
    });
    format(time, *TWELVE_HOURS)
}

fn format(time: DateTime<Local>, twelve_hours: bool) -> String {
    let format = if twelve_hours { "%-I:%M %p" } else { "%H:%M" };
    time.format(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn formats() {
        let time = Local.with_ymd_and_hms(2026, 1, 2, 21, 5, 0).unwrap();
        assert_eq!(format(time, true), "9:05 PM");
        assert_eq!(format(time, false), "21:05");
        // Depends on the system, but always has the minutes.
        assert!(time_of_day(time).contains("05"));
    }
}
