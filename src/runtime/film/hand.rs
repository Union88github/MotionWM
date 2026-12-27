//! A hand on the real mouse and on the Win key. Nobody else may use the PC in the meantime.

use super::*;
use crate::win32::grip::Grip;
use crate::win32::hooks::{KeyboardHookGuard, TEST_TAG, hold_window, holds_window};
use crate::win32::load::Load;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_LWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetSystemMetrics, HCURSOR, IDC_SIZEALL, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

fn send(input: INPUT) {
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    assert_eq!(sent, 1, "Windows does not take it");
}

/// What it holds goes up again in the end, whatever happens. The pointer goes back.
struct Hand {
    from: (i32, i32),
    has_win: bool,
    button: Option<bool>,
}

impl Hand {
    fn new() -> Self {
        Self {
            from: cursor_position().unwrap(),
            has_win: false,
            button: None,
        }
    }

    fn win(&mut self, is_down: bool) {
        let up = if is_down {
            Default::default()
        } else {
            KEYEVENTF_KEYUP
        };
        let ki = KEYBDINPUT {
            wVk: VIRTUAL_KEY(VK_LWIN.0),
            dwFlags: KEYEVENTF_EXTENDEDKEY | up,
            dwExtraInfo: TEST_TAG,
            ..Default::default()
        };
        self.has_win = is_down;
        send(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki },
        });
    }

    /// Presses only above a window of this test.
    fn press(&mut self, is_right: bool, app: isize) {
        let (x, y) = cursor_position().unwrap();
        let hit = Win32Backend::window_at_point(x, y);
        assert_eq!(hit, Some(app), "another window lies at {x}, {y}");
        self.button = Some(is_right);
        mouse(if is_right {
            MOUSEEVENTF_RIGHTDOWN
        } else {
            MOUSEEVENTF_LEFTDOWN
        });
    }

    fn release(&mut self) {
        match self.button.take() {
            Some(true) => mouse(MOUSEEVENTF_RIGHTUP),
            Some(false) => mouse(MOUSEEVENTF_LEFTUP),
            None => {}
        }
    }

    /// Takes the pointer somewhere, like a hand does. A key that stays down repeats meanwhile.
    fn go(&mut self, to: (i32, i32), ms: u64) {
        let from = cursor_position().unwrap();
        let begun = Instant::now();
        let mut repeated = begun;
        let mut last = from;
        loop {
            let now = cursor_position().unwrap();
            let is_mine = now.0.abs_diff(last.0) < 9 && now.1.abs_diff(last.1) < 9;
            assert!(is_mine, "somebody else has the mouse");
            let t = (begun.elapsed().as_secs_f64() * 1000.0 / ms as f64).min(1.0);
            let part = t * t * (3.0 - 2.0 * t);
            let at = |from: i32, to: i32| from + (f64::from(to - from) * part).round() as i32;
            last = (at(from.0, to.0), at(from.1, to.1));
            point(last);
            if t >= 1.0 {
                break;
            }
            if self.has_win && repeated.elapsed() > Duration::from_millis(33) {
                repeated = Instant::now();
                self.win(true);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        self.release();
        if self.has_win {
            self.win(false);
        }
        point(self.from);
    }
}

fn mouse(flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS) {
    let mi = MOUSEINPUT {
        dwFlags: flags,
        ..Default::default()
    };
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    });
}

/// In the units of Windows, all displays together are 65,536 wide.
fn point((x, y): (i32, i32)) {
    let size = |m| unsafe { GetSystemMetrics(m) };
    let [left, top] = [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN].map(size);
    let [width, height] = [SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN].map(size);
    let unit = |px: i32, all: i32| ((i64::from(px) * 65_536 + 32_768) / i64::from(all)) as i32;
    let mi = MOUSEINPUT {
        dx: unit(x - left, width),
        dy: unit(y - top, height),
        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        ..Default::default()
    };
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    });
}

fn has_cursor(name: windows::core::PCWSTR) -> bool {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetCursorInfo(&mut info).unwrap();
        info.hCursor == HCURSOR(LoadCursorW(None, name).unwrap().0)
    }
}

fn front_class() -> String {
    let mut name = [0u16; 64];
    let length = unsafe { GetClassNameW(GetForegroundWindow(), &mut name) };
    String::from_utf16_lossy(&name[..length.max(0) as usize])
}

/// Win and a mouse button from the hook to the tiles.
#[test]
#[ignore = "takes the real mouse and the Win key for about six seconds"]
fn win_and_the_mouse_move_and_resize_tiles() {
    let mut stage = Stage::new();
    let place = stage.place();
    let left = stage.takes(App::with_thread(place), LEFT);
    stage.run_for(700);
    let right = stage.takes(App::with_thread(place), RIGHT);
    stage.run_for(900);
    let (tx, rx) = std::sync::mpsc::channel();
    let _hook = KeyboardHookGuard::start(crate::input::HotkeyRouter::default(), tx).unwrap();
    CLICKS.store(0, Ordering::Release);
    let turn = |s: &mut Stage| {
        let now = s.session.now();
        s.session.keyboard(&rx, None, now);
        if s.session.edge_drag.is_some() {
            s.session.follow_edge(edges::Mouse::now());
        }
        s.session.watch_carried(now);
        s.session.offer_windows();
        s.turn();
    };
    turn(&mut stage);
    let mut bad = Vec::new();
    let slots = [left.rect(), right.rect()];
    let middle = |r: Rect| (r.x + r.width / 2, r.y + r.height / 2);
    let front = front_class();

    // Takes the left tile to the right one, from the middle of its page.
    let (from, to) = (middle(slots[0]), middle(slots[1]));
    let id = left.id();
    let hand = thread::spawn(move || {
        let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let mut hand = Hand::new();
        hand.go(from, 60);
        thread::sleep(Duration::from_millis(60));
        hand.win(true);
        thread::sleep(Duration::from_millis(120));
        hand.press(false, id);
        thread::sleep(Duration::from_millis(80));
        hand.go((to.0, to.1 - 60), 500);
        thread::sleep(Duration::from_millis(120));
        hand.release();
        thread::sleep(Duration::from_millis(600));
        hand
    });
    let mut behind = Vec::new();
    let mut is_cross = true;
    let mut path = Vec::new();
    let shots = stage.film(300, |s| {
        while !hand.is_finished() {
            turn(s);
            if s.session.carried.is_some() {
                let (at, now) = (cursor_position().unwrap(), left.rect());
                path.push((s.session.now(), at.0 - from.0, now.x - slots[0].x));
                if now != slots[0] {
                    is_cross &= has_cursor(IDC_SIZEALL);
                    behind.push((now.x - slots[0].x) - (at.0 - from.0));
                }
            }
        }
    });
    let mut hand = hand.join().unwrap();
    behind.sort_unstable();
    println!(
        "moves: {} looks, behind the pointer by {behind:?} px",
        path.len()
    );
    let rests = behind.iter().filter(|px| px.abs() < 2).count();
    if rests < 40 || behind.iter().any(|px| px.abs() > 60) || !is_cross {
        bad.push(format!("it does not follow the mouse, cross: {is_cross}"));
    }
    let now = [left.rect(), right.rect()];
    if now != [slots[1], slots[0]] {
        bad.push(format!("they did not swap: {now:?} instead of {slots:?}"));
    }
    if let Ok(folder) = std::env::var("MOTIONWM_FILM_DIR") {
        println!("{} pictures in {folder}", shots.len());
        for (ms, px) in shots.iter().step_by((shots.len() / 12).max(1)) {
            save(&format!("hand {ms:05.0}"), px, stage.area);
        }
    }

    // The left half of the right tile, which has nothing but the edge of the display there.
    let (tile, dx) = (left.rect(), -90);
    let from = (tile.x + tile.width * 3 / 4, tile.y + tile.height / 3);
    let line = right.rect().right();
    let id = left.id();
    let pull = thread::spawn(move || {
        let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        hand.go(from, 60);
        thread::sleep(Duration::from_millis(60));
        hand.press(true, id);
        thread::sleep(Duration::from_millis(60));
        hand.go((from.0 + dx, from.1 + 20), 400);
        thread::sleep(Duration::from_millis(120));
        hand.release();
        thread::sleep(Duration::from_millis(500));
        hand.win(false);
        thread::sleep(Duration::from_millis(400));
    });
    let mut had_arrows = false;
    while !pull.is_finished() {
        turn(&mut stage);
        had_arrows |= stage.session.edge_drag.is_some() && has_arrows();
    }
    pull.join().unwrap();
    let moved = right.rect().right() - line;
    println!("resizes: the line moved by {moved} px of {dx}");
    if moved.abs_diff(dx) > 3 || !had_arrows {
        bad.push(format!(
            "the line moved by {moved} px, arrows: {had_arrows}"
        ));
    }
    let heard = CLICKS.load(Ordering::Acquire);
    if heard != 0 {
        bad.push(format!("the apps heard {heard} clicks"));
    }
    println!("in front: {front} before, {} after", front_class());
    if front_class().contains("CoreWindow") {
        bad.push("Start has opened".to_owned());
    }
    drop((left, right));
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The displays of this PC have different scales, and the window gets another size on the way.
#[test]
#[ignore = "takes the real mouse for about four seconds"]
fn a_window_in_the_hand_goes_to_the_other_display_and_back() {
    let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let displays = inspect_displays(MotionConfig::default().gap_config()).unwrap();
    let find = |main: bool| displays.displays.iter().find(|d| d.is_primary == main);
    let (Some(main), Some(other)) = (find(true), find(false)) else {
        println!("only one display");
        return;
    };
    let area = main.work_rect;
    let app = App::with_thread(Rect::new(area.x + 300, area.y + 300, 900, 600));
    app.paint(0x40_6080);
    app.show();
    app.come_to_front();
    thread::sleep(Duration::from_millis(300));
    let start = Win32Backend::raw_window_rect(app.id()).unwrap();
    let mut bad = Vec::new();
    for part in [2, 8] {
        let from = (start.x + start.width * part / 10, start.y + 200);
        let far = other.work_rect;
        let to = (far.x + far.width / 2, from.1 + 100);
        point(from);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(
            Win32Backend::window_at_point(from.0, from.1),
            Some(app.id())
        );
        let mut hand = Hand::new();
        hold_window();
        let grip = Grip::carry(Load::whole(app.id(), from), holds_window).unwrap();
        thread::sleep(Duration::from_millis(80));
        let done = AtomicBool::new(false);
        let mut sizes = vec![(start.width, monitor_of(app.id()))];
        let mut outside = 0;
        thread::scope(|scope| {
            scope.spawn(|| {
                let _ = unsafe {
                    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                };
                hand.go(to, 700);
                thread::sleep(Duration::from_millis(150));
                hand.go(from, 700);
                thread::sleep(Duration::from_millis(150));
                done.store(true, Ordering::Release);
            });
            while !done.load(Ordering::Acquire) {
                let now = Win32Backend::raw_window_rect(app.id()).unwrap();
                let at = cursor_position().unwrap();
                let seen = (now.width, monitor_of(app.id()));
                if sizes.last() != Some(&seen) {
                    sizes.push(seen);
                }
                outside += i32::from(!now.overlaps(Rect::new(at.0 - 80, at.1 - 80, 160, 160)));
                thread::sleep(Duration::from_millis(1));
            }
        });
        crate::win32::hooks::forget_buttons();
        grip.finish();
        let end = Win32Backend::raw_window_rect(app.id()).unwrap();
        println!("grabbed at {part}/10: sizes {sizes:?}, outside {outside}, {start:?} to {end:?}");
        let mut widths: Vec<_> = sizes.iter().map(|s| s.0).collect();
        widths.dedup();
        // Windows rounds on both ways.
        let is_same = end.width.abs_diff(start.width) < 3 && end.height.abs_diff(start.height) < 3;
        if widths.len() != 3 || !is_same {
            bad.push(format!("the size changed {} times", widths.len() - 1));
        }
        drop(hand);
        app.move_to(start);
        thread::sleep(Duration::from_millis(100));
    }
    drop(app);
    assert!(bad.is_empty(), "{bad:#?}");
}

fn monitor_of(hwnd: isize) -> isize {
    unsafe { MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST) }.0 as isize
}
