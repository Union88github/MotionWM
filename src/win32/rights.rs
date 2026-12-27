//! Who may touch the windows of whom.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, HWND};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
};
use windows::core::Result;

use super::Win32Backend;

impl Win32Backend {
    /// Whether Windows keeps MotionWM away from the windows of a process, because that runs as
    /// administrator and MotionWM does not.
    pub fn is_out_of_reach(pid: u32) -> bool {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) };
        let level = process.and_then(|process| {
            let process = unsafe { OwnedHandle::from_raw_handle(process.0) };
            level_of(HANDLE(process.as_raw_handle()))
        });
        is_above(level_of(unsafe { GetCurrentProcess() }), level)
    }

    /// Whether Windows denies a change to this window. The change itself does nothing.
    pub(super) fn refuses_changes(hwnd: isize) -> bool {
        let nothing = SWP_ASYNCWINDOWPOS
            | SWP_NOACTIVATE
            | SWP_NOMOVE
            | SWP_NOOWNERZORDER
            | SWP_NOSENDCHANGING
            | SWP_NOSIZE
            | SWP_NOZORDER;
        unsafe { SetWindowPos(HWND(hwnd as *mut _), None, 0, 0, 0, 0, nothing) }
            .is_err_and(|err| err.code() == ERROR_ACCESS_DENIED.to_hresult())
    }
}

/// Windows does not even tell everybody the level of an administrator. If that is another
/// account, the process does not open at all.
fn is_above(own: Result<u32>, other: Result<u32>) -> bool {
    match other {
        Ok(other) => own.is_ok_and(|own| other > own),
        Err(err) => err.code() == ERROR_ACCESS_DENIED.to_hresult(),
    }
}

/// The integrity level of a process.
fn level_of(process: HANDLE) -> Result<u32> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle::from_raw_handle(token.0);
        // The label, and right behind it the SID that it points to.
        let mut label = [0u64; 8];
        let mut size = 0;
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenIntegrityLevel,
            Some(label.as_mut_ptr().cast()),
            size_of_val(&label) as u32,
            &mut size,
        )?;
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = u32::from(*GetSidSubAuthorityCount(sid));
        Ok(*GetSidSubAuthority(sid, count.saturating_sub(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_process_with_more_rights_is_out_of_reach() {
        let own = level_of(unsafe { GetCurrentProcess() }).unwrap();
        assert!((0x1000..=0x4000).contains(&own), "{own:#x}");
        assert!(!Win32Backend::is_out_of_reach(std::process::id()));
        // Nobody has this number, and the kernel has the other one.
        assert!(!Win32Backend::is_out_of_reach(u32::MAX - 1));
        assert!(Win32Backend::is_out_of_reach(4));

        let (medium, high) = (0x2000, 0x3000);
        assert!(is_above(Ok(medium), Ok(high)));
        assert!(!is_above(Ok(high), Ok(medium)));
        assert!(!is_above(Ok(high), Ok(high)));
        assert!(is_above(Ok(medium), Err(ERROR_ACCESS_DENIED.into())));
    }

    #[test]
    fn a_window_with_the_same_rights_takes_changes() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
        };
        use windows::core::w;

        let (class, name) = (w!("STATIC"), w!(""));
        let style = WINDOW_EX_STYLE(0);
        let window = unsafe {
            CreateWindowExW(
                style, class, name, WS_POPUP, 0, 0, 9, 9, None, None, None, None,
            )
        }
        .unwrap();
        let hwnd = window.0 as isize;
        assert!(!Win32Backend::refuses_changes(hwnd));
        unsafe { DestroyWindow(window) }.unwrap();
        // It is gone, which is something else than denied.
        assert!(!Win32Backend::refuses_changes(hwnd));
    }
}
