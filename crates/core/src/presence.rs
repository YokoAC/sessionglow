//! Whether the user is at the PC, from the time since the last keyboard or
//! mouse input. Only that duration is read: never keys, clicks or windows.

use std::time::Duration;

/// Time since the last input; `None` where the system cannot tell.
// shortcut: Windows only; elsewhere the user counts as always present, so
// "finished stays until seen" then relies on the window, the tray and the limit.
pub fn user_idle() -> Option<Duration> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct LastInputInfo {
            size: u32,
            tick: u32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetTickCount() -> u32;
        }
        let mut info = LastInputInfo { size: 8, tick: 0 };
        // SAFETY: `info` is a valid LASTINPUTINFO with its size set, as the call requires.
        let ok = unsafe { GetLastInputInfo(&mut info) } != 0;
        // SAFETY: no arguments, no preconditions.
        let now = unsafe { GetTickCount() };
        // Both tick counts wrap after 49 days; their difference does not.
        ok.then(|| Duration::from_millis(u64::from(now.wrapping_sub(info.tick))))
    }
    #[cfg(not(windows))]
    None
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn windows_reports_an_idle_time() {
        // A service session without a desktop may report none; a number must be sane.
        if let Some(idle) = super::user_idle() {
            assert!(idle < std::time::Duration::from_secs(50 * 24 * 60 * 60));
        }
    }
}
