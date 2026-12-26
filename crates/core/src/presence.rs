//! The person at this computer: whether they are using it right now, and their brake.
//!
//! Computer use shares one screen with the person it works for. Three things here let it behave
//! beside them: how long ago they last touched the keyboard or pointer ([`idle_secs`]), whether
//! they are holding Esc ([`escape_down`]), and a mark on disk that says they stopped the screen
//! work ([`stop`]), which every agent's computer server honours until they write again
//! ([`resume`]).
//!
//! The first two ask the operating system and need no permission. Where there is no cheap way
//! to ask (Linux), they answer `None` and the callers carry on without them.

use std::path::{Path, PathBuf};

/// Seconds since the keyboard, mouse or trackpad was last used. `None` where this desktop
/// cannot say.
pub fn idle_secs() -> Option<f64> {
    os::idle_secs()
}

/// Whether the Esc key is being held down right now. `None` where this desktop cannot say.
pub fn escape_down() -> Option<bool> {
    os::escape_down()
}

/// The mark that says the user stopped the screen work, inside Workmate's data folder.
fn stop_file(data_dir: &Path) -> PathBuf {
    data_dir.join("screen-stopped")
}

/// Records that the user stopped the screen work. It stays stopped until [`resume`].
pub fn stop(data_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(stop_file(data_dir), b"")
}

/// Whether the user has stopped the screen work and not written since.
pub fn stopped(data_dir: &Path) -> bool {
    stop_file(data_dir).exists()
}

/// The user has written again: the screen may be worked on.
pub fn resume(data_dir: &Path) {
    std::fs::remove_file(stop_file(data_dir)).ok();
}

#[cfg(target_os = "macos")]
mod os {
    // CGEventSource.h. The HID state is what the hardware did, so input an agent delivers to
    // one app in the background does not show up in it.
    const HID_SYSTEM_STATE: i32 = 1;
    const ANY_INPUT_EVENT: u32 = u32::MAX;
    const ESCAPE_KEY: u16 = 53;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    }

    pub fn idle_secs() -> Option<f64> {
        let secs = unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, ANY_INPUT_EVENT) };
        (secs.is_finite() && secs >= 0.0).then_some(secs)
    }

    pub fn escape_down() -> Option<bool> {
        Some(unsafe { CGEventSourceKeyState(HID_SYSTEM_STATE, ESCAPE_KEY) })
    }
}

#[cfg(target_os = "windows")]
mod os {
    const ESCAPE_KEY: i32 = 0x1B;

    #[repr(C)]
    struct LastInput {
        size: u32,
        tick: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetLastInputInfo(info: *mut LastInput) -> i32;
        fn GetAsyncKeyState(key: i32) -> i16;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTickCount() -> u32;
    }

    pub fn idle_secs() -> Option<f64> {
        let mut info = LastInput { size: std::mem::size_of::<LastInput>() as u32, tick: 0 };
        if unsafe { GetLastInputInfo(&mut info) } == 0 {
            return None;
        }
        // Both are milliseconds since the system started, and both wrap together.
        Some(f64::from(unsafe { GetTickCount() }.wrapping_sub(info.tick)) / 1000.0)
    }

    pub fn escape_down() -> Option<bool> {
        // The top bit says the key is down now.
        Some(unsafe { GetAsyncKeyState(ESCAPE_KEY) } < 0)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod os {
    pub fn idle_secs() -> Option<f64> {
        None
    }

    pub fn escape_down() -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_holds_until_the_user_writes_again() {
        let dir = std::env::temp_dir().join(format!("workmate-presence-{}", std::process::id()));
        assert!(!stopped(&dir), "nothing is stopped before anyone stops it");
        stop(&dir).unwrap();
        assert!(stopped(&dir));
        stop(&dir).unwrap();
        resume(&dir);
        assert!(!stopped(&dir));
        resume(&dir);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn asking_the_desktop_never_fails() {
        // Whatever this desktop can say, it says without a permission prompt or a panic.
        assert!(idle_secs().is_none_or(|secs| secs >= 0.0));
        let _ = escape_down();
    }
}
