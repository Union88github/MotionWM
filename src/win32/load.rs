//! A window that follows the mouse, as a whole or with some of its sides.
//!
//! Windows does the same for somebody who drags a title bar, but only inside of the app, which
//! would have to see the click for that.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromRect};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXDRAG, SM_CYDRAG, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
};

use super::grip::Sides;
use super::{PlatformBackend, Win32Backend};
use crate::input::cursor_position;
use crate::layout::{Direction, Rect};

/// More steps than this do not look any smoother.
const STEP: Duration = Duration::from_millis(4);
/// A busy app gets its next step only after the last one, or it would fall behind more and
/// more. After this time it gets one anyway.
const PATIENCE: Duration = Duration::from_millis(100);
/// How long to wait for the app once the user has let go.
const LAST_STEP: Duration = Duration::from_millis(50);
/// The mouse wakes the thread. This is only for the case that nobody does.
const REST_MS: u32 = 10;

pub struct Load {
    hwnd: isize,
    /// Where the button went down.
    from: (i32, i32),
    /// These follow the pointer. Without any, the whole window does.
    pub(super) sides: Sides,
    /// It does not get smaller than this. That includes its invisible frame.
    least: (i32, i32),
    /// Its place at that time.
    start: Option<Rect>,
    asked: Option<Asked>,
}

#[derive(Copy, Clone)]
struct Asked {
    goal: Rect,
    before: Rect,
    at: Instant,
}

/// Whether the mouse has only shaken a bit during a click.
pub fn is_click(from: (i32, i32), to: (i32, i32)) -> bool {
    let [x, y] = [SM_CXDRAG, SM_CYDRAG].map(|m| unsafe { GetSystemMetrics(m) });
    (to.0.abs_diff(from.0) as i32) < x && (to.1.abs_diff(from.1) as i32) < y
}

impl Load {
    pub fn whole(hwnd: isize, from: (i32, i32)) -> Self {
        Self::by_sides(hwnd, from, [None, None], (0, 0))
    }

    pub fn by_sides(hwnd: isize, from: (i32, i32), sides: Sides, least: (i32, i32)) -> Self {
        Self {
            hwnd,
            from,
            sides,
            least,
            start: None,
            asked: None,
        }
    }

    /// Takes the window to the pointer. Returns how long the next look can wait.
    pub(super) fn follow(&mut self) -> u32 {
        cursor_position().map_or(REST_MS, |at| self.follow_to(at))
    }

    /// Returns once the window is where the user has let go of it.
    pub(super) fn arrive(&mut self) {
        let begun = Instant::now();
        while self.follow() < REST_MS && begun.elapsed() < LAST_STEP {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn follow_to(&mut self, at: (i32, i32)) -> u32 {
        // An app can do that at any time. The window has to stay where Windows has put it.
        let backend = Win32Backend::new();
        if backend.is_window_minimized(self.hwnd) || backend.is_window_maximized(self.hwnd) {
            return REST_MS;
        }
        let Some(now) = Win32Backend::raw_window_rect(self.hwnd) else {
            return REST_MS;
        };
        let start = *self.start.get_or_insert(now);
        if let Some(asked) = self.asked {
            let has_moved = now == asked.goal || now != asked.before;
            let age = asked.at.elapsed();
            if age < STEP || (!has_moved && age < PATIENCE) {
                return 1;
            }
        }
        let goal = self.goal(start, now, at);
        let goal = if self.sides == [None, None] {
            wait_at_the_edge(now, goal, at, display_of)
        } else {
            goal
        };
        // An app may refuse a place or a size.
        if goal == now || self.asked.is_some_and(|asked| asked.goal == goal) {
            return REST_MS;
        }
        self.place(goal);
        self.asked = Some(Asked {
            goal,
            before: now,
            at: Instant::now(),
        });
        1
    }

    /// Where the window belongs while the pointer is here.
    fn goal(&self, start: Rect, now: Rect, at: (i32, i32)) -> Rect {
        let (x, y) = (at.0 - self.from.0, at.1 - self.from.1);
        if self.sides == [None, None] {
            // On a display with another scale, it has another size. The pointer stays above
            // the same part of it.
            let left = part(self.from.0 - start.x, now.width, start.width);
            let above = part(self.from.1 - start.y, now.height, start.height);
            return Rect::new(at.0 - left, at.1 - above, now.width, now.height);
        }
        let (left, top, right, bottom) = (start.left(), start.top(), start.right(), start.bottom());
        let (width, height) = self.least;
        let [across, along] = self.sides;
        let (left, right) = match across {
            Some(Direction::Left) => ((left + x).min(right - width), right),
            Some(_) => (left, (right + x).max(left + width)),
            None => (left, right),
        };
        let (top, bottom) = match along {
            Some(Direction::Up) => ((top + y).min(bottom - height), bottom),
            Some(_) => (top, (bottom + y).max(top + height)),
            None => (top, bottom),
        };
        Rect::from_ltrb(left, top, right, bottom)
    }

    fn place(&self, goal: Rect) {
        // The window belongs to another thread. If that hangs, this one does not have to wait.
        let mut flags = SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER;
        if self.sides == [None, None] {
            flags |= SWP_NOSIZE;
        }
        let (x, y, width, height) = (goal.x, goal.y, goal.width, goal.height);
        let hwnd = HWND(self.hwnd as *mut _);
        let _ = unsafe { SetWindowPos(hwnd, None, x, y, width, height, flags) };
    }
}

fn part(px: i32, of: i32, whole: i32) -> i32 {
    if of == whole || whole == 0 {
        return px;
    }
    (i64::from(px) * i64::from(of) / i64::from(whole)) as i32
}

/// Windows gives a window another size as soon as most of it lies on a display with another
/// scale. With that size, most of it could lie on the first one again, and so on forever. So
/// it waits at the edge until it can stay on the other side.
fn wait_at_the_edge(
    now: Rect,
    goal: Rect,
    at: (i32, i32),
    display_of: impl Fn(Rect) -> (isize, u32),
) -> Rect {
    let ((here, dpi), (there, new_dpi)) = (display_of(now), display_of(goal));
    if here == there || dpi == new_dpi {
        return goal;
    }
    let scaled = |px| part(px, new_dpi as i32, dpi as i32);
    let later = Rect::new(
        at.0 - scaled(at.0 - goal.x),
        at.1 - scaled(at.1 - goal.y),
        scaled(goal.width),
        scaled(goal.height),
    );
    if display_of(later).0 == there {
        return goal;
    }
    let along_the_edge = [Rect { x: now.x, ..goal }, Rect { y: now.y, ..goal }];
    let mut stays = along_the_edge.into_iter();
    stays.find(|&r| display_of(r).0 == here).unwrap_or(now)
}

/// The display that most of a place lies on, and its scale.
fn display_of(place: Rect) -> (isize, u32) {
    let rect = RECT {
        left: place.left(),
        top: place.top(),
        right: place.right(),
        bottom: place.bottom(),
    };
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) };
    let (mut dpi, mut dpi_y) = (96, 96);
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) };
    (monitor.0 as isize, dpi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Direction::{Down, Left, Right, Up};

    #[test]
    fn the_pointer_stays_above_the_same_part_of_the_window() {
        let start = Rect::new(100, 200, 1_000, 800);
        let load = Load::whole(0, (350, 400));
        let goal = |now, at| load.goal(start, now, at);
        assert_eq!(
            goal(start, (340, 460)),
            Rect::new(90, 260, 1_000, 800),
            "10 px to the left and 60 px down"
        );
        // Half as large on another display.
        let now = Rect::new(-900, 100, 500, 400);
        assert_eq!(goal(now, (-600, 300)), Rect::new(-725, 200, 500, 400));
    }

    #[test]
    fn the_sides_follow_until_the_window_is_as_small_as_it_gets() {
        let start = Rect::from_ltrb(100, 200, 700, 600);
        let goal = |sides, x, y| {
            let load = Load::by_sides(0, (50, 50), sides, (200, 150));
            load.goal(start, start, (50 + x, 50 + y))
        };
        let rect = Rect::from_ltrb;
        assert_eq!(
            goal([Some(Left), Some(Up)], -30, 40),
            rect(70, 240, 700, 600)
        );
        assert_eq!(
            goal([Some(Right), Some(Down)], -30, 40),
            rect(100, 200, 670, 640)
        );
        assert_eq!(goal([Some(Right), None], 9, 40), rect(100, 200, 709, 600));
        // The other side never moves.
        assert_eq!(
            goal([Some(Left), Some(Up)], 5_000, 5_000),
            rect(500, 450, 700, 600)
        );
        assert_eq!(
            goal([Some(Right), Some(Down)], -5_000, -5_000),
            rect(100, 200, 300, 350)
        );
    }

    /// A window that changed its size at the edge would lie on the first display again.
    #[test]
    fn a_window_crosses_to_another_scale_only_once() {
        // A large scale to the right of 0, and a small one to the left.
        let display_of = |r: Rect| {
            let is_left = r.x + r.width / 2 < 0;
            if is_left { (1, 100) } else { (2, 200) }
        };
        for grabbed in [100, 500, 900] {
            for to_left in [true, false] {
                let start = if to_left { 1_500 } else { -1_500 };
                let size = |display| if display == 1 { 500 } else { 1_000 };
                let mut now = Rect::new(start, 0, size(1 + isize::from(to_left)), 400);
                let load = Load::whole(0, (start + grabbed * now.width / 1_000, 50));
                let first = now;
                let mut crossed = 0;
                for step in 0..3_500 {
                    let x = load.from.0 + if to_left { -step } else { step };
                    let goal = load.goal(first, now, (x, 50));
                    let next = wait_at_the_edge(now, goal, (x, 50), display_of);
                    let before = display_of(now).0;
                    now = next;
                    // What Windows and the app make of it.
                    let display = display_of(now).0;
                    if display != before {
                        crossed += 1;
                        now = load.goal(
                            first,
                            Rect {
                                width: size(display),
                                ..now
                            },
                            (x, 50),
                        );
                        assert_eq!(display_of(now).0, display, "it stays there");
                    }
                }
                assert_eq!(crossed, 1, "grabbed at {grabbed}, to the left: {to_left}");
            }
        }
    }

    #[test]
    fn a_real_window_goes_where_the_pointer_goes() {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, GWL_STYLE, MSG, PM_REMOVE,
            PeekMessageW, SetWindowLongPtrW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_MAXIMIZE,
            WS_MINIMIZE, WS_POPUP,
        };
        use windows::core::w;
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let place = Rect::new(31_300, 31_000, 200, 100);
        let hwnd = unsafe {
            let style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let (x, y, width, height) = (place.x, place.y, place.width, place.height);
            let class = w!("Static");
            CreateWindowExW(
                style, class, None, WS_POPUP, x, y, width, height, None, None, None, None,
            )
        }
        .unwrap();
        let id = hwnd.0 as isize;
        let from = (31_350, 31_050);
        let mut load = Load::whole(id, from);
        // What the thread of its app does.
        let mut follow = |at| {
            let begun = Instant::now();
            while begun.elapsed() < Duration::from_millis(30) {
                load.follow_to(at);
                let mut message = MSG::default();
                while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe { DispatchMessageW(&message) };
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Win32Backend::raw_window_rect(id).unwrap()
        };
        for (x, y) in [(0, 0), (1, 0), (120, -45), (0, 30)] {
            let expected = Rect::new(place.x + x, place.y + y, 200, 100);
            assert_eq!(follow((from.0 + x, from.1 + y)), expected);
        }
        assert!(is_click(from, (from.0 + 1, from.1 - 1)));
        assert!(!is_click(from, (from.0 + 40, from.1)));
        let last = Win32Backend::raw_window_rect(id);
        for other in [WS_MINIMIZE, WS_MAXIMIZE] {
            unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | other).0 as isize) };
            assert_eq!(load.follow_to((0, 0)), REST_MS, "{other:?}");
            assert_eq!(Win32Backend::raw_window_rect(id), last);
        }
        let _ = unsafe { DestroyWindow(hwnd) };
        assert_eq!(load.follow_to(from), REST_MS, "it is gone");
    }
}
