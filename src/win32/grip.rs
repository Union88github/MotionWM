//! Takes over from Windows while the user drags a window or one of its edges with the mouse.

use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId, GetThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowThreadProcessId, HCURSOR, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IDC_SIZEALL, IDC_SIZENESW,
    IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, LoadCursorW, MA_NOACTIVATE, MSG, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostMessageW, PostThreadMessageW,
    QS_ALLINPUT, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SMTO_ABORTIFHUNG, SW_SHOWNOACTIVATE, SendMessageTimeoutW, SetCursor,
    SetWindowLongPtrW, ShowWindow, WM_CANCELMODE, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_NCHITTEST,
    WM_NULL, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::load::Load;
use crate::input::cursor_position;
use crate::layout::{Direction, Rect};

/// One side for each axis.
pub type Sides = [Option<Direction>; 2];

/// Which sides of a window somebody grabs at this point. The window itself knows best.
pub fn sides_at(hwnd: isize, (x, y): (i32, i32)) -> Sides {
    use Direction::{Down, Left, Right, Up};
    // For an old app, whose window Windows makes larger, Windows converts the point too.
    let point = LPARAM((u32::from(y as u16) << 16 | u32::from(x as u16)) as isize);
    let mut hit = 0usize;
    let answered = unsafe {
        SendMessageTimeoutW(
            HWND(hwnd as *mut _),
            WM_NCHITTEST,
            WPARAM(0),
            point,
            SMTO_ABORTIFHUNG,
            50,
            Some(&mut hit),
        )
    };
    match hit as u32 {
        _ if answered.0 == 0 => [None, None],
        HTLEFT => [Some(Left), None],
        HTRIGHT => [Some(Right), None],
        HTTOP => [None, Some(Up)],
        HTBOTTOM => [None, Some(Down)],
        HTTOPLEFT => [Some(Left), Some(Up)],
        HTTOPRIGHT => [Some(Right), Some(Up)],
        HTBOTTOMLEFT => [Some(Left), Some(Down)],
        HTBOTTOMRIGHT => [Some(Right), Some(Down)],
        _ => [None, None],
    }
}

/// Lets Windows drop the drag, as with Escape: the window goes back to where it was. False if
/// this process may not do that to the app.
pub fn end_native_drag(hwnd: isize) -> bool {
    let hwnd = HWND(hwnd as *mut _);
    unsafe { PostMessageW(Some(hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0)) }.is_ok()
}

/// An invisible window above everything. As long as it is there, the pointer keeps its arrows
/// and no app notices the mouse, whose button is still down. It goes when the button comes up.
pub struct Grip {
    is_over: Arc<AtomicBool>,
    thread: JoinHandle<Option<()>>,
}

impl Grip {
    /// The button went down on the window of this `app`. It is 0 if no app knows about that.
    pub fn new(app: isize, sides: Sides, is_held: fn() -> bool) -> Option<Self> {
        Self::over(desktop(), app, sides, None, is_held)
    }

    /// Lets a window follow the mouse.
    pub fn carry(load: Load, is_held: fn() -> bool) -> Option<Self> {
        Self::over(desktop(), 0, load.sides, Some(load), is_held)
    }

    /// Has a thread of its own, because one that shares its input with an app can have to wait
    /// for it.
    fn over(
        area: Rect,
        app: isize,
        sides: Sides,
        mut load: Option<Load>,
        is_held: fn() -> bool,
    ) -> Option<Self> {
        let is_over = Arc::new(AtomicBool::new(false));
        let ends = Arc::clone(&is_over);
        let thread = std::thread::Builder::new().name("motionwm-grip".to_owned());
        let hold = move || {
            if !is_held() {
                return None;
            }
            let cursor = unsafe { LoadCursorW(None, arrows(sides)) }.ok()?;
            let pane = Pane::over(area, cursor)?;
            let shared = SharedInput::with(app);
            unsafe { SetCursor(Some(cursor)) };
            let mut message = MSG::default();
            while is_held() && !ends.load(Ordering::Acquire) {
                // The button comes up on another desktop, for example that of a password prompt.
                if cursor_position().is_none() {
                    super::hooks::forget_buttons();
                    break;
                }
                let wait_ms = load.as_mut().map_or(10, Load::follow);
                unsafe {
                    MsgWaitForMultipleObjectsEx(None, wait_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&message);
                    }
                }
            }
            // The next click belongs to an app, or takes hold of another window.
            drop((shared, pane));
            if let Some(load) = &mut load {
                load.arrive();
            }
            Some(())
        };
        let thread = thread.spawn(hold).ok()?;
        Some(Self { is_over, thread })
    }

    /// Lets go, and returns once the window is where the mouse has left it.
    pub fn finish(self) {
        self.is_over.store(true, Ordering::Release);
        unsafe {
            let thread = GetThreadId(HANDLE(self.thread.as_raw_handle()));
            let _ = PostThreadMessageW(thread, WM_NULL, WPARAM(0), LPARAM(0));
        }
        let begun = std::time::Instant::now();
        while !self.thread.is_finished() && begun.elapsed() < LAY_DOWN {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// An app that has not moved its window by then does it later.
const LAY_DOWN: std::time::Duration = std::time::Duration::from_millis(100);

/// All displays together.
fn desktop() -> Rect {
    let [x, y, width, height] = [
        SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
        SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN,
    ]
    .map(|metric| unsafe { GetSystemMetrics(metric) });
    Rect::new(x, y, width, height)
}

impl Drop for Grip {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Release);
    }
}

/// While a button is down, the pointer belongs to the thread in whose window it went down.
/// Above the windows of all others, Windows makes a plain arrow of it.
struct SharedInput {
    app: u32,
}

impl SharedInput {
    fn with(hwnd: isize) -> Option<Self> {
        unsafe {
            let app = GetWindowThreadProcessId(HWND(hwnd as *mut _), None);
            let shares = AttachThreadInput(GetCurrentThreadId(), app, true);
            shares.as_bool().then_some(Self { app })
        }
    }
}

impl Drop for SharedInput {
    fn drop(&mut self) {
        let _ = unsafe { AttachThreadInput(GetCurrentThreadId(), self.app, false) };
    }
}

struct Pane(HWND);

impl Pane {
    fn over(area: Rect, cursor: HCURSOR) -> Option<Self> {
        static REGISTERED: OnceLock<bool> = OnceLock::new();
        const CLASS: PCWSTR = w!("MotionWM_Grip");
        // Chromium goes on painting below a tool window. Without a surface, it costs nothing.
        let style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP;
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None).ok()?.into();
            let registered = *REGISTERED.get_or_init(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: CLASS,
                    ..Default::default()
                }) != 0
            });
            if !registered {
                return None;
            }
            let hwnd = CreateWindowExW(
                style,
                CLASS,
                PCWSTR::null(),
                WS_POPUP,
                area.x,
                area.y,
                area.width,
                area.height,
                None,
                None,
                Some(instance),
                None,
            );
            let pane = Self(hwnd.ok()?);
            SetWindowLongPtrW(pane.0, GWLP_USERDATA, cursor.0 as isize);
            let _ = ShowWindow(pane.0, SW_SHOWNOACTIVATE);
            Some(pane)
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn arrows(sides: Sides) -> PCWSTR {
    match sides {
        [Some(Direction::Left), Some(Direction::Up)]
        | [Some(Direction::Right), Some(Direction::Down)] => IDC_SIZENWSE,
        [Some(_), Some(_)] => IDC_SIZENESW,
        [None, Some(_)] => IDC_SIZENS,
        [Some(_), None] => IDC_SIZEWE,
        [None, None] => IDC_SIZEALL,
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_SETCURSOR => unsafe {
            let cursor = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            SetCursor(Some(HCURSOR(cursor as *mut _)));
            LRESULT(1)
        },
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // Windows drops a hook that was too slow. Then the release ends up here.
        WM_LBUTTONUP | WM_RBUTTONUP => {
            super::hooks::forget_buttons();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, SendMessageW, WS_OVERLAPPEDWINDOW, WindowFromPoint,
    };

    /// Outside of every display.
    const PLACE: Rect = Rect::new(31_000, 31_500, 300, 200);

    unsafe extern "system" fn app_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    #[test]
    fn a_window_tells_which_sides_a_point_belongs_to() {
        let hwnd = unsafe {
            let class = w!("MotionWM_GripTest");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(app_proc),
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                None,
                WS_OVERLAPPEDWINDOW,
                PLACE.x,
                PLACE.y,
                PLACE.width,
                PLACE.height,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let at = |x, y| sides_at(hwnd.0 as isize, (x, y));
        let (left, top) = (PLACE.left() + 2, PLACE.top() + 2);
        let (right, bottom) = (PLACE.right() - 2, PLACE.bottom() - 2);
        let (middle_x, middle_y) = (PLACE.x + 150, PLACE.y + 100);
        use Direction::{Down, Left, Right, Up};
        assert_eq!(at(left, middle_y), [Some(Left), None]);
        assert_eq!(at(right, middle_y), [Some(Right), None]);
        assert_eq!(at(middle_x, top), [None, Some(Up)]);
        assert_eq!(at(middle_x, bottom), [None, Some(Down)]);
        assert_eq!(at(left, top), [Some(Left), Some(Up)]);
        assert_eq!(at(right, bottom), [Some(Right), Some(Down)]);
        assert_eq!(at(middle_x, middle_y), [None, None]);
        let _ = unsafe { DestroyWindow(hwnd) };
        assert_eq!(at(left, middle_y), [None, None]);
    }

    /// Windows makes the windows of an old app larger, and the app does not know that.
    #[test]
    fn an_old_app_tells_its_sides_too() {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
            SetThreadDpiAwarenessContext,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, WM_QUIT,
        };
        let (tell, told) = std::sync::mpsc::channel();
        let app = std::thread::spawn(move || unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
            let class = w!("MotionWM_OldAppTest");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(app_proc),
                lpszClassName: class,
                ..Default::default()
            });
            let style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(
                style,
                class,
                None,
                WS_OVERLAPPEDWINDOW,
                40,
                40,
                300,
                200,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let thread = windows::Win32::System::Threading::GetCurrentThreadId();
            tell.send((hwnd.0 as isize, thread)).unwrap();
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                DispatchMessageW(&message);
            }
            let _ = DestroyWindow(hwnd);
        });
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let (hwnd, thread) = told.recv().unwrap();
        // As large as the user sees it.
        let place = crate::win32::Win32Backend::raw_window_rect(hwnd).unwrap();
        let (x, y) = (place.x + place.width / 2, place.y + place.height / 2);
        let sides = [
            (place.left() + 3, y),
            (place.right() - 3, y),
            (x, place.bottom() - 3),
        ];
        let sides = sides.map(|at| sides_at(hwnd, at));
        let _ = unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        app.join().unwrap();
        use Direction::{Down, Left, Right};
        let expected = [[Some(Left), None], [Some(Right), None], [None, Some(Down)]];
        assert_eq!(sides, expected);
    }

    #[test]
    fn the_grip_takes_the_mouse_without_the_keyboard() {
        let place = Rect::new(31_000, 31_000, 40, 40);
        let cursor = unsafe { LoadCursorW(None, IDC_SIZEWE) }.unwrap();
        let pane = Pane::over(place, cursor).unwrap();
        let hwnd = pane.0;
        let point = POINT {
            x: 31_020,
            y: 31_020,
        };
        assert_eq!(unsafe { WindowFromPoint(point) }, hwnd);
        let answer = unsafe { SendMessageW(hwnd, WM_MOUSEACTIVATE, None, None) };
        assert_eq!(answer.0, MA_NOACTIVATE as isize);
        let answer = unsafe { SendMessageW(hwnd, WM_SETCURSOR, None, None) };
        assert_eq!(answer.0, 1);
        drop(pane);
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
    }

    /// It would take all clicks if it stayed.
    #[test]
    fn the_grip_goes_when_the_button_comes_up_or_the_drag_ends() {
        static IS_HELD: AtomicBool = AtomicBool::new(true);
        let place = Rect::new(31_100, 31_000, 40, 40);
        let is_there = |expected: bool| {
            let point = POINT {
                x: 31_120,
                y: 31_020,
            };
            let begun = std::time::Instant::now();
            while (unsafe { WindowFromPoint(point) } != HWND::default()) != expected {
                assert!(begun.elapsed().as_secs() < 5, "is there: {}", !expected);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        let sides = [Some(Direction::Right), None];
        let is_held = || IS_HELD.load(Ordering::Acquire);
        let grip = Grip::over(place, 0, sides, None, is_held);
        is_there(true);
        IS_HELD.store(false, Ordering::Release);
        is_there(false);
        drop(grip);
        IS_HELD.store(true, Ordering::Release);
        let grip = Grip::over(place, 0, sides, None, is_held);
        is_there(true);
        drop(grip);
        is_there(false);
    }
}
