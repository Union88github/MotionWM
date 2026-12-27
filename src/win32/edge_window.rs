//! An empty window at the edge of a display. All that it does is to hear clicks on the picture
//! that lies below it.

use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
    GetWindowLongPtrW, HWND_BOTTOM, IDC_ARROW, LoadCursorW, MA_NOACTIVATE, RegisterClassW, SW_HIDE,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{Result, w};

use crate::layout::{Rect, WindowId};

const NOBODY: u32 = u32::MAX;
static CLICKED: AtomicU32 = AtomicU32::new(NOBODY);

/// The window that the user wants to see, because of a click on its picture.
pub fn take_click() -> Option<WindowId> {
    let clicked = CLICKED.swap(NOBODY, Ordering::Relaxed);
    (clicked != NOBODY).then_some(WindowId(clicked))
}

pub struct EdgeWindow(HWND);

impl EdgeWindow {
    /// Nobody sees it yet.
    pub fn new() -> Result<Self> {
        unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            match msg {
                // It counts once the button is up. Until then, the window of the app must not
                // come here, because it would hear the end of the click.
                WM_LBUTTONDOWN => {
                    unsafe { SetCapture(hwnd) };
                    LRESULT(0)
                }
                WM_LBUTTONUP if unsafe { GetCapture() } == hwnd => {
                    let _ = unsafe { ReleaseCapture() };
                    let mut size = RECT::default();
                    let _ = unsafe { GetClientRect(hwnd, &mut size) };
                    let [x, y] = [l.0, l.0 >> 16].map(|px| i32::from(px as i16));
                    if (0..size.right).contains(&x) && (0..size.bottom).contains(&y) {
                        let window = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
                        CLICKED.store(window as u32, Ordering::Relaxed);
                    }
                    LRESULT(0)
                }
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
            }
        }

        static REGISTER: Once = Once::new();
        let class = w!("MotionWM_EdgeWindow");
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
        let style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        let module = Some(module.into());
        let (title, size) = (w!("MotionWM edge of a display"), 1);
        let hwnd = unsafe {
            CreateWindowExW(
                style, class, title, WS_POPUP, 0, 0, size, size, None, None, module, None,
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

    /// Shows it at this place right below another window, or below all of them. A click on it
    /// stands for `window` from now on.
    pub fn show(&self, window: WindowId, at: Rect, above: Option<isize>) {
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let put = |after: HWND| unsafe {
            SetWindowPos(self.0, Some(after), at.x, at.y, at.width, at.height, flags)
        };
        unsafe { SetWindowLongPtrW(self.0, GWLP_USERDATA, window.0 as isize) };
        // Windows may not let it follow the window of an administrator.
        let is_there = above.is_some_and(|hwnd| put(HWND(hwnd as *mut _)).is_ok());
        if !is_there {
            let _ = put(HWND_BOTTOM);
        }
    }

    pub fn hide(&self) {
        let _ = unsafe { ShowWindow(self.0, SW_HIDE) };
    }
}

impl Drop for EdgeWindow {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}
