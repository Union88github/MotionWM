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
    autohide_applied: bool,
    recovery: Option<TaskbarRecovery>,
    known_hwnds: Vec<isize>,
}

impl TaskbarGuard {
    pub(crate) fn new(journal: RecoveryJournal) -> Self {
        Self {
            journal,
            hidden: false,
            autohide_applied: false,
            recovery: None,
            known_hwnds: Vec::new(),
        }
    }

    pub(crate) fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Removes a destroyed window handle from taskbar tracking.
    pub(crate) fn forget_hwnd(&mut self, hwnd: isize) {
        self.known_hwnds.retain(|&h| h != hwnd);
    }

    /// Hides the Windows taskbar across all monitors.
    /// Returns `Ok(true)` if the state changed, `Ok(false)` if already hidden.
    pub(crate) fn hide(&mut self, inherited: Option<TaskbarRecovery>) -> Result<bool, String> {
        if self.hidden {
            self.rehide_all();
            return Ok(false);
        }
        let tray = primary_taskbar();
        let current_autohide = tray.and_then(query_autohide);
        let record = if let Some(existing) = inherited.or(self.recovery) {
            existing
        } else {
            let had_autohide = current_autohide.unwrap_or(true);
            TaskbarRecovery {
                restore_autohide: !had_autohide,
            }
        };
        self.journal
            .record_taskbar_hidden(record)
            .map_err(|err| format!("failed to persist taskbar recovery state: {err}"))?;
        self.recovery = Some(record);
        self.hidden = true;
        self.autohide_applied = match (tray, current_autohide) {
            (_, Some(true)) => true,
            (Some(tray), Some(false)) => set_autohide(tray, true),
            _ => false,
        };
        self.hide_current_windows();
        Ok(true)
    }

    /// Restores the Windows taskbar to its original visibility and auto-hide state.
    /// Returns `Ok(true)` if restored, `Ok(false)` if already visible.
    /// Preserves the recovery obligation on failure so a later retry or `motionwm recover`
    /// still restores the user's original auto-hide setting.
    pub(crate) fn restore(&mut self) -> Result<bool, String> {
        if !self.hidden {
            return Ok(false);
        }
        let record = self.recovery.unwrap_or(TaskbarRecovery {
            restore_autohide: false,
        });
        restore_taskbar(record).map_err(|err| format!("failed to restore taskbar: {err}"))?;
        self.recovery = None;
        self.hidden = false;
        self.autohide_applied = false;
        self.known_hwnds.clear();
        self.journal.record_taskbar_restored();
        Ok(true)
    }

    /// Re-hides a specific taskbar HWND after Explorer tried to show it.
    pub(crate) fn rehide_hwnd(&mut self, hwnd: isize) {
        if !self.hidden || hwnd == 0 || !is_taskbar_window(hwnd) {
            return;
        }
        if !self.known_hwnds.contains(&hwnd) {
            self.known_hwnds.push(hwnd);
        }
        let _ = unsafe { ShowWindowAsync(HWND(hwnd as *mut _), SW_HIDE) };
    }

    /// Re-hides a tracked HWND if it still belongs to a taskbar window and became visible.
    /// Removes stale or reused handles from tracking and returns `true` only when `hwnd`
    /// is still a taskbar window.
    pub(crate) fn rehide_tracked(&mut self, hwnd: isize) -> bool {
        if !self.hidden || hwnd == 0 || !self.known_hwnds.contains(&hwnd) {
            return false;
        }
        if !is_taskbar_window(hwnd) {
            self.forget_hwnd(hwnd);
            return false;
        }
        let h = HWND(hwnd as *mut _);
        if unsafe { IsWindowVisible(h) }.as_bool() {
            let _ = unsafe { ShowWindowAsync(h, SW_HIDE) };
        }
        true
    }

    /// Re-enumerates all taskbar windows (e.g. after Explorer restarts or monitor hotplug)
    /// and ensures they stay hidden, retrying `ABS_AUTOHIDE` if it has not succeeded yet.
    pub(crate) fn rehide_all(&mut self) {
        if !self.hidden {
            return;
        }
        if !self.autohide_applied
            && let Some(tray) = primary_taskbar()
        {
            match query_autohide(tray) {
                Some(true) => self.autohide_applied = true,
                Some(false) => {
                    let updated = TaskbarRecovery {
                        restore_autohide: true,
                    };
                    if self.journal.record_taskbar_hidden(updated).is_ok() {
                        self.recovery = Some(updated);
                        if set_autohide(tray, true) {
                            self.autohide_applied = true;
                        }
                    }
                }
                None => {}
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

    #[test]
    fn reused_non_taskbar_hwnd_is_forgotten_and_never_hidden() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SW_SHOWNOACTIVATE, ShowWindow, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_POPUP,
        };

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("motionwm-reused-handle-test"),
                WS_POPUP,
                31_000,
                31_000,
                20,
                20,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        let raw = hwnd.0 as isize;

        let mut guard = TaskbarGuard::new(RecoveryJournal::in_memory());
        guard.hidden = true;
        guard.known_hwnds.push(raw);

        assert!(!guard.rehide_tracked(raw));
        assert!(!guard.known_hwnds.contains(&raw));
        assert!(unsafe { IsWindowVisible(hwnd) }.as_bool());

        // Clear hidden before Drop so this test never touches the real Windows taskbar.
        guard.hidden = false;
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}
