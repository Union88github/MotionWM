//! Hides and restores the Windows 11 taskbar across all displays.
//!
//! Uses `SHAppBarMessage(ABM_SETSTATE)` with `ABS_AUTOHIDE` so Explorer natively expands
//! `rcWork` on every monitor while preserving external AppBars (YASB, Zebar, Caelestia),
//! combined with `ShowWindowAsync(SW_HIDE)` on `Shell_TrayWnd` and `Shell_SecondaryTrayWnd`
//! so the taskbar disappears completely without popping up on mouse hover.

use std::mem::size_of;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::Shell::{
    ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetClassNameW, IsHungAppWindow, IsWindowVisible, SW_HIDE,
    SW_SHOWNA, ShowWindowAsync,
};
use windows::core::{PCWSTR, w};

use crate::recovery::{RecoveryJournal, TaskbarRecovery};

const PRIMARY_CLASS: PCWSTR = w!("Shell_TrayWnd");
const SECONDARY_CLASS: PCWSTR = w!("Shell_SecondaryTrayWnd");

/// Returns true if `hwnd` is a primary or secondary Windows taskbar window.
pub(crate) fn is_taskbar_window(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    let mut buf = [0u16; 32];
    let len = unsafe { GetClassNameW(HWND(hwnd as *mut _), &mut buf) } as usize;
    if len == 0 {
        return false;
    }
    let class = &buf[..len];
    matches_wide_ascii_ci(class, b"Shell_TrayWnd")
        || matches_wide_ascii_ci(class, b"Shell_SecondaryTrayWnd")
}

fn matches_wide_ascii_ci(wide: &[u16], ascii: &[u8]) -> bool {
    wide.len() == ascii.len()
        && wide
            .iter()
            .zip(ascii.iter())
            .all(|(&w, &a)| u8::try_from(w).is_ok_and(|b| b.eq_ignore_ascii_case(&a)))
}

fn primary_taskbar() -> Option<HWND> {
    unsafe { FindWindowW(PRIMARY_CLASS, None) }
        .ok()
        .filter(|h| !h.0.is_null())
}

fn collect_taskbar_windows() -> Vec<HWND> {
    let mut out = Vec::with_capacity(4);
    for class in [PRIMARY_CLASS, SECONDARY_CLASS] {
        let mut after: Option<HWND> = None;
        while let Ok(hwnd) = unsafe { FindWindowExW(None, after, class, None) } {
            if hwnd.0.is_null() {
                break;
            }
            out.push(hwnd);
            after = Some(hwnd);
        }
    }
    out
}

fn query_autohide(tray: HWND) -> Option<bool> {
    if unsafe { IsHungAppWindow(tray) }.as_bool() {
        return None;
    }
    let mut abd = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: tray,
        ..Default::default()
    };
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
    Some((state & (ABS_AUTOHIDE as usize)) != 0)
}

fn set_autohide(tray: HWND, autohide: bool) -> bool {
    if unsafe { IsHungAppWindow(tray) }.as_bool() {
        return false;
    }
    let mut abd = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: tray,
        lParam: LPARAM(if autohide { ABS_AUTOHIDE as isize } else { 0 }),
        ..Default::default()
    };
    let _ = unsafe { SHAppBarMessage(ABM_SETSTATE, &mut abd) };
    true
}

/// Restores all taskbar windows and clears `ABS_AUTOHIDE` if MotionWM enabled it.
pub(crate) fn restore_taskbar(record: TaskbarRecovery) -> Result<(), super::PlatformError> {
    for hwnd in collect_taskbar_windows() {
        let _ = unsafe { ShowWindowAsync(hwnd, SW_SHOWNA) };
    }
    if record.restore_autohide {
        let Some(tray) = primary_taskbar() else {
            return Err(super::PlatformError::ApiFailed {
                api: "FindWindowW(Shell_TrayWnd)",
                code: 0,
            });
        };
        if !set_autohide(tray, false) {
            return Err(super::PlatformError::NoAnswer(tray.0 as isize));
        }
    }
    Ok(())
}

/// RAII controller for hiding the Windows taskbar during a live MotionWM session.
/// Persists recovery intent before mutating Explorer and guarantees restoration on `Drop`.
pub(crate) struct TaskbarGuard {
    journal: RecoveryJournal,
    hidden: bool,
    recovery: Option<TaskbarRecovery>,
    known_hwnds: Vec<isize>,
}

impl TaskbarGuard {
    pub(crate) fn new(journal: RecoveryJournal) -> Self {
        Self {
            journal,
            hidden: false,
            recovery: None,
            known_hwnds: Vec::new(),
        }
    }

    pub(crate) fn is_hidden(&self) -> bool {
        self.hidden
    }

    pub(crate) fn tracks_hwnd(&self, hwnd: isize) -> bool {
        self.known_hwnds.contains(&hwnd)
    }

    /// Hides the Windows taskbar across all monitors. Returns `true` if the state changed.
    pub(crate) fn hide(&mut self, inherited: Option<TaskbarRecovery>) -> bool {
        if self.hidden {
            self.rehide_all();
            return false;
        }
        let tray = primary_taskbar();
        let record = if let Some(existing) = inherited {
            existing
        } else {
            let had_autohide = tray.and_then(query_autohide).unwrap_or(true);
            TaskbarRecovery {
                restore_autohide: !had_autohide,
            }
        };
        if let Err(err) = self.journal.record_taskbar_hidden(record) {
            eprintln!("MotionWM could not record taskbar recovery state: {err}");
            return false;
        }
        self.recovery = Some(record);
        self.hidden = true;
        if record.restore_autohide
            && let Some(tray) = tray
        {
            let _ = set_autohide(tray, true);
        }
        self.hide_current_windows();
        true
    }

    /// Restores the Windows taskbar to its original visibility and auto-hide state.
    /// Returns `true` if the taskbar was previously hidden by this guard.
    pub(crate) fn restore(&mut self) -> bool {
        if !self.hidden {
            return false;
        }
        let record = self.recovery.take().unwrap_or(TaskbarRecovery {
            restore_autohide: false,
        });
        self.hidden = false;
        self.known_hwnds.clear();
        if restore_taskbar(record).is_ok() {
            self.journal.record_taskbar_restored();
        }
        true
    }

    /// Re-hides a specific taskbar HWND after Explorer tried to show it.
    pub(crate) fn rehide_hwnd(&mut self, hwnd: isize) {
        if !self.hidden || hwnd == 0 {
            return;
        }
        if !self.known_hwnds.contains(&hwnd) {
            self.known_hwnds.push(hwnd);
        }
        let _ = unsafe { ShowWindowAsync(HWND(hwnd as *mut _), SW_HIDE) };
    }

    /// Re-hides a tracked taskbar HWND if Windows made it visible again.
    pub(crate) fn rehide_if_visible(&self, hwnd: isize) {
        if !self.hidden || hwnd == 0 {
            return;
        }
        let h = HWND(hwnd as *mut _);
        if unsafe { IsWindowVisible(h) }.as_bool() {
            let _ = unsafe { ShowWindowAsync(h, SW_HIDE) };
        }
    }

    /// Re-enumerates all taskbar windows (e.g. after Explorer restarts or monitor hotplug)
    /// and ensures they stay hidden.
    pub(crate) fn rehide_all(&mut self) {
        if !self.hidden {
            return;
        }
        if let Some(tray) = primary_taskbar() {
            // If Explorer was unavailable at hide time, capture its auto-hide state now.
            if self.recovery.is_some_and(|r| !r.restore_autohide)
                && query_autohide(tray) == Some(false)
            {
                let record = TaskbarRecovery {
                    restore_autohide: true,
                };
                if self.journal.record_taskbar_hidden(record).is_ok() {
                    self.recovery = Some(record);
                    let _ = set_autohide(tray, true);
                }
            }
        }
        self.hide_current_windows();
    }

    fn hide_current_windows(&mut self) {
        let windows = collect_taskbar_windows();
        self.known_hwnds.clear();
        for hwnd in windows {
            self.known_hwnds.push(hwnd.0 as isize);
            let _ = unsafe { ShowWindowAsync(hwnd, SW_HIDE) };
        }
    }
}

impl Drop for TaskbarGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_wide_class_names_case_insensitively() {
        let primary: Vec<u16> = "Shell_TrayWnd".encode_utf16().collect();
        let secondary: Vec<u16> = "shell_secondarytraywnd".encode_utf16().collect();
        let other: Vec<u16> = "Notepad".encode_utf16().collect();
        assert!(matches_wide_ascii_ci(&primary, b"Shell_TrayWnd"));
        assert!(matches_wide_ascii_ci(&secondary, b"Shell_SecondaryTrayWnd"));
        assert!(!matches_wide_ascii_ci(&other, b"Shell_TrayWnd"));
    }
}
