//! Gives memory back to the system.

use std::{cell::Cell, time::Duration};

use slint::{ComponentHandle, Timer, TimerMode};

use crate::App;

const INTERVAL: Duration = Duration::from_millis(300);
const TIMES: u32 = 50;

thread_local! {
    static TIMER: Timer = Timer::default();
    static LEFT: Cell<u32> = const { Cell::new(0) };
}

/// Call after freeing something large, such as images or the player.
///
/// Graphics drivers only free memory after several seconds, and while something is
/// drawn. The pages rarely change by themselves, so hundreds of MB could stay until
/// the user does something. This draws the window a few times a second for a while.
pub fn free_soon(app: &App) {
    LEFT.set(TIMES);
    let app = app.as_weak();
    TIMER.with(|timer| {
        if timer.running() {
            return;
        }
        timer.start(TimerMode::Repeated, INTERVAL, move || {
            if let Some(app) = app.upgrade() {
                app.window().request_redraw();
            }
            LEFT.set(LEFT.get().saturating_sub(1));
            if LEFT.get() == 0 {
                TIMER.with(Timer::stop);
                // C libraries, such as mpv, keep much of what they freed for later.
                std::thread::spawn(trim);
            }
        });
    });
}

#[cfg(windows)]
fn trim() {
    use windows_sys::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};

    // HEAP_OPTIMIZE_RESOURCES_INFORMATION, which windows-sys has elsewhere: the
    // version, and no flags.
    let information = [1u32, 0];
    // SAFETY: the pointer and size are those of the struct this call wants. No heap
    // means all of them. Failing changes nothing.
    unsafe {
        HeapSetInformation(
            std::ptr::null_mut(),
            HeapOptimizeResources,
            (&raw const information).cast(),
            size_of_val(&information),
        );
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim() {
    // SAFETY: may be called at any time, from any thread.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(any(windows, all(target_os = "linux", target_env = "gnu"))))]
fn trim() {}
