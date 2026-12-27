//! The window of a display that shows all of its workspaces. What is on it comes from the
//! compositor. It only tells what the mouse does there.

use std::sync::{Mutex, Once};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GetWindowLongPtrW, IDC_ARROW,
    LoadCursorW, MA_NOACTIVATE, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CAPTURECHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Result, w};

use crate::layout::Rect;

/// What the left button does.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum Press {
    Down,
    /// The mouse has moved meanwhile.
    Held,
    Up,
    /// Something else has taken the mouse away.
    Lost,
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Touch {
    /// On the desktop.
    pub at: (i32, i32),
    pub press: Press,
}

static TOUCHES: Mutex<Vec<Touch>> = Mutex::new(Vec::new());

/// What the mouse has done on these windows since the last time.
pub fn take_touches() -> Vec<Touch> {
    TOUCHES
        .lock()
        .map(|mut all| std::mem::take(&mut *all))
        .unwrap_or_default()
}

pub struct OverviewWindow(HWND);

impl OverviewWindow {
    /// Nobody sees it yet.
    pub fn new(place: Rect) -> Result<Self> {
        unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            let note = |press| {
                let [x, y] = [l.0, l.0 >> 16].map(|px| i32::from(px as i16));
                let mut at = POINT { x, y };
                let _ = unsafe { ClientToScreen(hwnd, &mut at) };
                let at = (at.x, at.y);
                if let Ok(mut all) = TOUCHES.lock() {
                    // Only the last place counts.
                    if press == Press::Held && all.last().is_some_and(|t| t.press == press) {
                        all.pop();
                    }
                    all.push(Touch { at, press });
                }
                LRESULT(0)
            };
            match msg {
                WM_LBUTTONDOWN => {
                    unsafe { SetCapture(hwnd) };
                    note(Press::Down)
                }
                WM_MOUSEMOVE if unsafe { GetCapture() } == hwnd => note(Press::Held),
                WM_LBUTTONUP if unsafe { GetCapture() } == hwnd => {
                    note(Press::Up);
                    let _ = unsafe { ReleaseCapture() };
                    LRESULT(0)
                }
                WM_CAPTURECHANGED => note(Press::Lost),
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
            }
        }

        static REGISTER: Once = Once::new();
        let class = w!("MotionWM_Overview");
        let module = unsafe { GetModuleHandleW(None)? };
        REGISTER.call_once(|| unsafe {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: module.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class,
                ..Default::default()
            });
        });
        // It lies among the windows that are always on top, below the bars.
        let style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP;
        let (title, module) = (w!("MotionWM overview"), Some(module.into()));
        let (x, y, width, height) = (place.x, place.y, place.width, place.height);
        let hwnd = unsafe {
            CreateWindowExW(
                style, class, title, WS_POPUP, x, y, width, height, None, None, module, None,
            )?
        };
        let still = 1u32;
        let name = DWMWA_TRANSITIONS_FORCEDISABLED;
        let _ = unsafe { DwmSetWindowAttribute(hwnd, name, (&raw const still).cast(), 4) };
        Ok(Self(hwnd))
    }

    pub fn raw_handle(&self) -> isize {
        self.0.0 as isize
    }

    pub fn show(&self) {
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_SHOWWINDOW;
        let _ = unsafe { SetWindowPos(self.0, None, 0, 0, 0, 0, flags) };
    }

    /// Whether it hears clicks, or lets them through to what lies below it.
    pub fn hear(&self, on: bool) {
        let through = (WS_EX_LAYERED | WS_EX_TRANSPARENT).0 as isize;
        let kind = unsafe { GetWindowLongPtrW(self.0, GWL_EXSTYLE) };
        let wanted = if on { kind & !through } else { kind | through };
        if wanted != kind {
            unsafe { SetWindowLongPtrW(self.0, GWL_EXSTYLE, wanted) };
        }
    }

    pub fn hide(&self) {
        let _ = unsafe { ShowWindow(self.0, SW_HIDE) };
    }
}

impl Drop for OverviewWindow {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}
