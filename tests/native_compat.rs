#![cfg(windows)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use motionwm::model::HandleFingerprint;
use motionwm::win32::{Band, PlatformBackend, Win32Backend};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

// The tests create only private, invisible windows, even during the topmost test.
struct Hidden(HWND);

impl Hidden {
    fn new(class: PCWSTR, extra: WINDOW_EX_STYLE) -> Self {
        Self::of(None, class, extra, WS_OVERLAPPEDWINDOW)
    }

    fn of(
        owner: Option<&Self>,
        class: PCWSTR,
        extra: WINDOW_EX_STYLE,
        style: WINDOW_STYLE,
    ) -> Self {
        let instance = unsafe { GetModuleHandleW(None) }.unwrap();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | extra,
                class,
                PCWSTR::null(),
                style,
                20,
                20,
                900,
                600,
                owner.map(|owner| owner.0),
                None,
                Some(instance.into()),
                None,
            )
        }
        .unwrap();
        Self(hwnd)
    }

    fn fingerprint(&self) -> HandleFingerprint {
        HandleFingerprint {
            hwnd: self.0.0 as isize,
            pid: std::process::id(),
        }
    }

    fn has(&self, ex: WINDOW_EX_STYLE) -> bool {
        (unsafe { GetWindowLongW(self.0, GWL_EXSTYLE) } as u32 & ex.0) == ex.0
    }

    fn alpha(&self) -> u8 {
        let mut alpha = 0;
        unsafe { GetLayeredWindowAttributes(self.0, None, Some(&mut alpha), None) }.unwrap();
        alpha
    }
}
impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

#[test]
fn reversible_style_changes_preserve_native_flags_and_validate_pid() {
    let win = Hidden::new(w!("STATIC"), WINDOW_EX_STYLE::default());
    let mut backend = Win32Backend::new();
    let fp = win.fingerprint();
    let above = Hidden::new(w!("STATIC"), WS_EX_TOPMOST);
    let above = above.0.0 as isize;
    let other = HandleFingerprint { pid: 0, ..fp };
    backend.apply_style(other, true, 50, Band::Floating);
    assert!(!backend.lift(other, above));
    assert!(Win32Backend::window_has_caption(fp.hwnd));
    assert!(!win.has(WS_EX_TOPMOST));
    assert!(!win.has(WS_EX_LAYERED));

    backend.apply_style(fp, true, 60, Band::Floating);
    assert!(!Win32Backend::window_has_caption(fp.hwnd));
    assert!(!win.has(WS_EX_TOPMOST));
    assert_eq!(win.alpha(), 153);
    assert!(backend.lift(fp, above) && win.has(WS_EX_TOPMOST));
    assert_eq!(backend.lifted(), [fp]);
    backend.apply_style(fp, true, 80, Band::Floating);
    assert!(win.has(WS_EX_TOPMOST), "it stays where it is");
    assert_eq!(win.alpha(), 204);
    backend.restore_styles();
    assert!(Win32Backend::window_has_caption(fp.hwnd));
    assert!(!win.has(WS_EX_LAYERED));
    assert!(!win.has(WS_EX_TOPMOST));
    assert!(win.has(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW));
    assert!(!unsafe { IsWindowVisible(win.0) }.as_bool());
}

#[test]
fn native_layer_and_original_topmost_band_are_preserved() {
    let win = Hidden::new(w!("STATIC"), WS_EX_LAYERED | WS_EX_TOPMOST);
    unsafe { SetLayeredWindowAttributes(win.0, COLORREF(0), 177, LWA_ALPHA) }.unwrap();
    let fp = win.fingerprint();
    let mut backend = Win32Backend::new();
    backend.apply_style(fp, false, 50, Band::Normal);
    assert!(!win.has(WS_EX_TOPMOST));
    assert_eq!(win.alpha(), 177);
    backend.restore_style(fp);
    assert!(win.has(WS_EX_TOPMOST));
    assert_eq!(win.alpha(), 177);
}

#[test]
fn backend_shutdown_restores_only_its_own_style_changes() {
    let win = Hidden::new(w!("STATIC"), WINDOW_EX_STYLE::default());
    let fp = win.fingerprint();
    {
        let mut backend = Win32Backend::new();
        backend.apply_style(fp, true, 80, Band::Floating);
        let above = Hidden::new(w!("STATIC"), WS_EX_TOPMOST);
        assert!(backend.lift(fp, above.0.0 as isize) && win.has(WS_EX_TOPMOST));
        // The target modifies an unrelated style while managed.
        let style = unsafe { GetWindowLongW(win.0, GWL_STYLE) };
        unsafe { SetWindowLongW(win.0, GWL_STYLE, style | WS_CLIPCHILDREN.0 as i32) };
        assert!(!Win32Backend::window_has_caption(fp.hwnd));
    }
    assert!(Win32Backend::window_has_caption(fp.hwnd));
    assert!(!win.has(WS_EX_LAYERED));
    assert!(!win.has(WS_EX_TOPMOST));
    assert_ne!(
        unsafe { GetWindowLongW(win.0, GWL_STYLE) } as u32 & WS_CLIPCHILDREN.0,
        0
    );
}

#[test]
fn native_app_taking_over_our_layer_keeps_it_on_exit() {
    let win = Hidden::new(w!("STATIC"), WINDOW_EX_STYLE::default());
    let fp = win.fingerprint();
    let mut backend = Win32Backend::new();
    backend.apply_style(fp, false, 60, Band::Own);
    assert_eq!(win.alpha(), 153);
    unsafe { SetLayeredWindowAttributes(win.0, COLORREF(0), 177, LWA_ALPHA) }.unwrap();
    backend.restore_style(fp);
    assert_eq!(win.alpha(), 177);
}

#[test]
fn a_floating_window_goes_up_and_down_with_its_dialogs() {
    let on_top = Hidden::new(w!("STATIC"), WS_EX_TOPMOST);
    let win = Hidden::new(w!("STATIC"), WINDOW_EX_STYLE::default());
    let game = Hidden::new(w!("STATIC"), WINDOW_EX_STYLE::default());
    let dialogs = [0, 1].map(|_| {
        let dialog = Hidden::new(w!("STATIC"), WINDOW_EX_STYLE::default());
        unsafe { SetWindowLongPtrW(dialog.0, GWLP_HWNDPARENT, win.0.0 as isize) };
        dialog
    });
    // Nobody sees one of them, and the other one lies outside of every display.
    let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
    unsafe { SetWindowPos(dialogs[1].0, None, 32_000, 29_000, 60, 40, flags) }.unwrap();
    let all = [&on_top, &win, &game, &dialogs[0], &dialogs[1]];
    let [o, f, g, d, e] = all.map(|w| w.0.0 as isize);
    let order = || {
        unsafe extern "system" fn each(hwnd: HWND, all: LPARAM) -> windows::core::BOOL {
            unsafe { &mut *(all.0 as *mut Vec<isize>) }.push(hwnd.0 as isize);
            true.into()
        }
        let mut order: Vec<isize> = Vec::new();
        unsafe { EnumWindows(Some(each), LPARAM(&raw mut order as isize)) }.unwrap();
        order.retain(|h| [o, f, g, d, e].contains(h));
        order
    };
    let mut backend = Win32Backend::new();
    let fp = win.fingerprint();
    assert!(backend.lift(fp, o));
    let above = |a: isize, b: isize| {
        let order = order();
        let at = |h| order.iter().position(|&other| other == h);
        at(a) < at(b)
    };
    let up = |dialogs: &[&Hidden]| dialogs.iter().all(|w| w.has(WS_EX_TOPMOST));
    let family = [&win, &dialogs[0], &dialogs[1]];
    assert!(up(&family) && above(o, e) && above(e, f) && above(d, f));
    assert!(above(f, g));
    // Below a game, also all of them together.
    assert!(backend.sink(fp, &[g]));
    assert!(!family.iter().any(|w| w.has(WS_EX_TOPMOST)));
    assert!(above(g, d) && above(g, e) && above(d, f) && above(e, f));
    assert!(backend.lifted().is_empty());
    assert!(backend.lift(fp, o) && up(&family));
    // The app makes another one, and Windows puts it on top like its owner.
    let later = Hidden::of(
        Some(&win),
        w!("STATIC"),
        WINDOW_EX_STYLE::default(),
        WS_OVERLAPPEDWINDOW,
    );
    assert!(later.has(WS_EX_TOPMOST));
    backend.put_back(fp);
    assert!(!family.iter().any(|w| w.has(WS_EX_TOPMOST)));
    assert!(!later.has(WS_EX_TOPMOST), "nobody sees it yet");
    assert!(above(f, g) && backend.lifted().is_empty());
    drop(later);

    // A session that crashes leaves them there. The recovery only knows what it finds.
    assert!(backend.lift(fp, o) && up(&family));
    std::mem::forget(std::mem::take(&mut backend));
    assert!(up(&family));
    assert_eq!(backend.restore_left_styles(&order()), 0);
    assert!(!family.iter().any(|w| w.has(WS_EX_TOPMOST)));
    assert!(on_top.has(WS_EX_TOPMOST) && above(f, g));

    // It steps down to get the keyboard, but stays above the other normal windows.
    assert!(backend.lift(fp, o) && up(&family));
    backend.step_down(fp);
    assert!(!family.iter().any(|w| w.has(WS_EX_TOPMOST)));
    assert!(above(f, g) && backend.lifted().is_empty());
    backend.step_down(fp);
    assert!(backend.lift(fp, o) && up(&family) && above(o, f));

    // An app that keeps itself on top does not go below a game. It steps down like all others,
    // and does not lose its place by that. Neither do its dialogs.
    let own = Hidden::new(w!("STATIC"), WS_EX_TOPMOST);
    let its = [WS_OVERLAPPEDWINDOW, WS_POPUP]
        .map(|style| Hidden::of(Some(&own), w!("STATIC"), WINDOW_EX_STYLE::default(), style));
    let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
    unsafe { SetWindowPos(its[1].0, None, 32_000, 29_100, 60, 40, flags) }.unwrap();
    let is_up = || up(&[&own, &its[0], &its[1]]);
    assert!(is_up());
    let fp = own.fingerprint();
    assert!(backend.lift(fp, o) && !backend.lifted().contains(&fp));
    assert!(!backend.sink(fp, &[g]) && own.has(WS_EX_TOPMOST));
    for lifts in [true, false] {
        backend.step_down(fp);
        assert!(!own.has(WS_EX_TOPMOST));
        if lifts {
            assert!(backend.lift(fp, o));
        } else {
            backend.restore_style(fp);
        }
        assert!(own.has(WS_EX_TOPMOST) && !backend.lifted().contains(&fp));
        assert!(is_up(), "{lifts}");
    }
}

/// An app of its own with one window. Once it is told to, it needs `BUSY` for everything.
fn busy_app() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    const BUSY: Duration = Duration::from_millis(120);
    let win = Hidden::new(w!("STATIC"), WINDOW_EX_STYLE::default());
    println!("hwnd={}", win.fingerprint().hwnd);
    let is_busy = Arc::new(AtomicBool::new(false));
    let told = Arc::clone(&is_busy);
    std::thread::spawn(move || {
        let _ = std::io::stdin().read_line(&mut String::new());
        told.store(true, Ordering::Relaxed);
    });
    let mut msg = MSG::default();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        let pause = if is_busy.load(Ordering::Relaxed) {
            BUSY
        } else {
            Duration::from_millis(1)
        };
        std::thread::sleep(pause);
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }
    }
}

#[test]
fn a_busy_app_gets_its_title_bar_back_when_motionwm_leaves() {
    const CHILD: &str = "MOTIONWM_BUSY_APP";
    if std::env::var_os(CHILD).is_some() {
        return busy_app();
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_busy_app_gets_its_title_bar_back_when_motionwm_leaves",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let hwnd = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .find_map(|line| line.split_once("hwnd=")?.1.trim().parse().ok())
        .unwrap();
    let fp = HandleFingerprint {
        hwnd,
        pid: child.id(),
    };
    let mut backend = Win32Backend::new();
    let start = Instant::now();
    while Win32Backend::window_has_caption(hwnd) && start.elapsed() < Duration::from_secs(10) {
        backend.apply_style(fp, true, 100, Band::Own);
    }
    let was_hidden = !Win32Backend::window_has_caption(hwnd);
    // It begins with something that takes longer than the next command waits.
    child.stdin.take().unwrap().write_all(b"\n").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let changed = backend.restore_styles();
    let is_back = Win32Backend::window_has_caption(hwnd);
    let _ = child.kill();
    child.wait().unwrap();
    assert!(was_hidden);
    assert_eq!((changed, is_back), (0, true));
}

fn minimum_probe() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static READY: AtomicBool = AtomicBool::new(false);
    static SLOW: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_GETMINMAXINFO && READY.load(Ordering::Relaxed) {
            if SLOW.swap(true, Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(700));
            }
            unsafe {
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 701, y: 397 };
            }
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(h, msg, w, l) }
    }
    let class = w!("MotionWMMinimumProbe");
    let instance = unsafe { GetModuleHandleW(None) }.unwrap();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: instance.into(),
        lpszClassName: class,
        ..Default::default()
    };
    assert_ne!(unsafe { RegisterClassW(&wc) }, 0);
    let win = Hidden::new(class, WINDOW_EX_STYLE::default());
    READY.store(true, Ordering::Relaxed);
    println!("hwnd={}", win.fingerprint().hwnd);
    let mut msg = MSG::default();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(4) {
        if unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn minimum_tracking_uses_foreign_app_answer_and_times_out_on_a_stall() {
    const CHILD: &str = "MOTIONWM_MINIMUM_PROBE";
    if std::env::var_os(CHILD).is_some() {
        return minimum_probe();
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "minimum_tracking_uses_foreign_app_answer_and_times_out_on_a_stall",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let hwnd = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .map_while(Result::ok)
        .find_map(|line| line.split_once("hwnd=")?.1.trim().parse().ok())
        .unwrap();
    let fp = HandleFingerprint {
        hwnd,
        pid: child.id(),
    };
    let backend = Win32Backend::new();
    let answer = backend.minimum_size(fp);
    let start = Instant::now();
    let slow = backend.minimum_size(fp);
    let elapsed = start.elapsed();
    let _ = child.kill();
    child.wait().unwrap();
    let (width, height) = answer.expect("responsive window's minimum");
    // The DWM frame, if present, may exclude invisible resize borders.
    assert!(
        (640..=701).contains(&width) && (336..=397).contains(&height),
        "{answer:?}"
    );
    assert_eq!(slow, None);
    assert!(elapsed < Duration::from_millis(400), "{elapsed:?}");
}

#[test]
fn a_window_without_a_redirection_surface_can_be_see_through_too() {
    // Browsers and Electron apps are built like this.
    let win = Hidden::new(w!("STATIC"), WS_EX_NOREDIRECTIONBITMAP);
    let fp = win.fingerprint();
    let mut backend = Win32Backend::new();
    assert_eq!(Win32Backend::opacity(fp.hwnd), 255);
    assert_eq!(Win32Backend::planned_opacity(fp.hwnd, 60), 153);
    backend.apply_style(fp, false, 60, Band::Own);
    assert_eq!(Win32Backend::opacity(fp.hwnd), 153);
    assert_eq!(Win32Backend::planned_opacity(fp.hwnd, 80), 204);
    backend.restore_style(fp);
    assert_eq!(Win32Backend::opacity(fp.hwnd), 255);

    // An app that controls its own opacity keeps it.
    let own = Hidden::new(w!("STATIC"), WS_EX_LAYERED);
    unsafe { SetLayeredWindowAttributes(own.0, COLORREF(0), 177, LWA_ALPHA) }.unwrap();
    assert_eq!(
        Win32Backend::planned_opacity(own.fingerprint().hwnd, 60),
        177
    );
}

/// A window that moves takes its page along, so the place of that in the window stays the same.
#[test]
fn the_page_of_a_window_that_moves_stays_where_it_is() {
    use std::sync::mpsc;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
    };
    // All places in pixels of the display, as in MotionWM.
    let in_pixels =
        || unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    const PAGE: PCWSTR = w!("Chrome_RenderWidgetHostHWND");
    let (hwnd_tx, hwnd_rx) = mpsc::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let owner = std::thread::spawn(move || {
        in_pixels();
        let instance = unsafe { GetModuleHandleW(None) }.unwrap();
        let class = WNDCLASSW {
            lpfnWndProc: Some(plain),
            hInstance: instance.into(),
            lpszClassName: PAGE,
            ..Default::default()
        };
        assert_ne!(unsafe { RegisterClassW(&class) }, 0);
        let create = |class, style, y, parent: Option<HWND>| {
            let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let (name, instance) = (PCWSTR::null(), Some(instance.into()));
            let x = if parent.is_none() { -20_000 } else { 0 };
            unsafe {
                CreateWindowExW(
                    ex, class, name, style, x, y, 400, 300, parent, None, instance, None,
                )
            }
            .unwrap()
        };
        // Nobody can see it so far away from every display.
        let window = Hidden(create(w!("STATIC"), WS_OVERLAPPEDWINDOW, -9_000, None));
        let page = create(PAGE, WS_CHILD | WS_VISIBLE, 70, Some(window.0));
        create(PAGE, WS_CHILD, 10, Some(window.0));
        let _ = unsafe { ShowWindow(window.0, SW_SHOWNA) };
        let top = |hwnd: HWND| Win32Backend::raw_window_rect(hwnd.0 as isize).unwrap().y;
        let below = top(page) - top(window.0);
        hwnd_tx.send((window.0.0 as isize, below)).unwrap();
        let mut is_down = false;
        while stopped.try_recv() == Err(mpsc::TryRecvError::Empty) {
            is_down = !is_down;
            let y = if is_down { -9_000 } else { -9_400 };
            let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            unsafe { SetWindowPos(window.0, None, -20_000, y, 0, 0, flags) }.unwrap();
        }
    });
    in_pixels();
    let (hwnd, below) = hwnd_rx.recv().unwrap();
    assert!(below > 90, "no title bar: {below}");
    let tops: Vec<_> = (0..5_000).map(|_| Win32Backend::page_top(hwnd)).collect();
    stop.send(()).unwrap();
    owner.join().unwrap();
    let wrong = tops
        .iter()
        .enumerate()
        .filter(|&(_, &top)| top != Some(below));
    let wrong: Vec<_> = wrong.collect();
    assert_eq!(wrong, [], "of {}", tops.len());
}
