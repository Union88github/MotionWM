//! Watches dialogs, floating windows and a video in the corner while tiles move below them.

use super::*;
use crate::render::compositor::scene::others::Other;
use crate::win32::order::{FloatLayer, WindowOrder};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CLOAK, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_NOTOPMOST, HWND_TOPMOST, WINDOW_EX_STYLE, WINDOW_STYLE, WS_CAPTION, WS_SYSMENU,
};

const AREA: (i32, i32) = (900, 560);
const GAP: i32 = 20;
/// As the camera sees them.
const DIALOG: u32 = 0x30_a060;
const VIDEO: u32 = 0xb0_3070;
const FLOAT: u32 = 0x40_40d0;

const fn for_gdi(color: u32) -> u32 {
    color.swap_bytes() >> 8
}

/// A window above those of the user, but below the one that they work in.
fn open(rect: Rect, owner: Option<&FakeElectron>, style: WINDOW_STYLE) -> FakeElectron {
    open_as(rect, owner, style, WS_EX_TOOLWINDOW)
}

fn open_as(
    rect: Rect,
    owner: Option<&FakeElectron>,
    style: WINDOW_STYLE,
    kind: WINDOW_EX_STYLE,
) -> FakeElectron {
    // Registers the class.
    drop(FakeElectron::open(Rect::new(-32_000, -32_000, 9, 9), 0));
    let hwnd = unsafe {
        let module = GetModuleHandleW(None).unwrap();
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | kind,
            w!("Chrome_WidgetWin_MotionWMLab"),
            w!("MotionWM test"),
            WS_POPUP | style,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            owner.map(|o| o.0),
            None,
            Some(module.into()),
            None,
        )
        .unwrap();
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // Windows can keep it below the app that the user works in.
        for after in [HWND_TOPMOST, HWND_NOTOPMOST] {
            SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, flags).unwrap();
        }
        hwnd
    };
    FakeElectron(hwnd)
}

fn id(app: &FakeElectron) -> isize {
    app.0.0 as isize
}

fn paint_all(app: &FakeElectron, color: u32) {
    unsafe {
        let dc = GetDC(Some(app.0));
        FakeElectron::fill(dc, 0, 0, 2_000, 2_000, for_gdi(color));
        FakeElectron::fill(dc, 20, 20, 60, 40, TEXT);
        ReleaseDC(Some(app.0), dc);
        let _ = DwmFlush();
    }
}

fn dialog_of(owner: &FakeElectron, rect: Rect, kind: WINDOW_EX_STYLE) -> FakeElectron {
    let dialog = open_as(rect, Some(owner), WS_CAPTION | WS_SYSMENU, kind);
    let dark = 1i32;
    let name = DWMWA_USE_IMMERSIVE_DARK_MODE;
    unsafe { DwmSetWindowAttribute(dialog.0, name, (&raw const dark).cast(), 4) }.unwrap();
    paint_all(&dialog, DIALOG);
    dialog
}

fn cloak(app: &FakeElectron, on: i32) {
    unsafe { DwmSetWindowAttribute(app.0, DWMWA_CLOAK, (&raw const on).cast(), 4) }.unwrap();
}

struct Desk {
    scene: HybridCompositor,
    origin: Instant,
    area: Rect,
    left: FakeElectron,
    right: FakeElectron,
    video: FakeElectron,
    /// The one that the user works in.
    focused: Option<WindowId>,
    floats: Vec<WindowId>,
    /// The backdrop and the dialogs.
    _others: [FakeElectron; 3],
}

impl Desk {
    fn new(mut display: DisplayInfo) -> Self {
        let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let at = display.work_rect;
        let area = Rect::new(at.x + 60, at.y + 80, AREA.0, AREA.1);
        display.work_rect = area;
        let origin = Instant::now();
        let config = HybridCompositorConfig::default();
        let mut scene = HybridCompositor::new(&[display], origin, config).unwrap();
        let panel = open(area, None, WINDOW_STYLE::default());
        let now = origin.elapsed().as_nanos() as u64;
        let wallpaper = bare_stage(&mut scene, &panel, area, now);
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        unsafe {
            // It was the backdrop of topmost windows for a moment.
            SetWindowPos(panel.0, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags).unwrap();
        }
        panel.show_picture(AREA, &wallpaper);
        let [l, r] = Self::places(area);
        let plain = WINDOW_STYLE::default();
        let (left, right) = (open(l, None, plain), open(r, None, plain));
        left.paint(l.width, l.height);
        right.paint(r.width, r.height);
        let palette = dialog_of(&right, Self::palette_place(area), WS_EX_TOOLWINDOW);
        let plain_dialog = WINDOW_EX_STYLE::default();
        let dialog = dialog_of(&right, Self::dialog_place(area), plain_dialog);
        let video = open(Self::video_place(area), None, plain);
        unsafe { SetWindowPos(video.0, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) }.unwrap();
        paint_all(&video, VIDEO);
        std::thread::sleep(Duration::from_millis(400));
        Self {
            scene,
            origin,
            area,
            left,
            right,
            video,
            focused: None,
            floats: Vec::new(),
            _others: [panel, dialog, palette],
        }
    }

    /// Opens a floating window above both tiles.
    fn float(&mut self, window: WindowId, rect: Rect) -> (FakeElectron, FloatLayer) {
        let plain = WINDOW_EX_STYLE::default();
        let float = open_as(rect, None, WS_CAPTION | WS_SYSMENU, plain);
        let dark = 1i32;
        let name = DWMWA_USE_IMMERSIVE_DARK_MODE;
        unsafe { DwmSetWindowAttribute(float.0, name, (&raw const dark).cast(), 4) }.unwrap();
        // The session gives all of its windows a border.
        let [b, g, r, _] = self.scene.config.unfocused_border_bgra;
        let border = COLORREF(u32::from_le_bytes([r, g, b, 0]));
        let name = DWMWA_BORDER_COLOR;
        unsafe { DwmSetWindowAttribute(float.0, name, (&raw const border).cast(), 4) }.unwrap();
        paint_all(&float, FLOAT);
        let layer = FloatLayer::new(self.area).unwrap();
        let mut order = WindowOrder::now();
        let (above, _) = layer.arrange(&mut order, &[id(&float)], self.area);
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        for after in [HWND_TOPMOST, HWND(above as *mut _)] {
            unsafe { SetWindowPos(float.0, Some(after), 0, 0, 0, 0, flags) }.unwrap();
        }
        self.floats.push(window);
        (float, layer)
    }

    fn places(area: Rect) -> [Rect; 2] {
        let width = (area.width - GAP) / 3;
        let wide = area.width - GAP - width;
        [
            Rect::new(area.x, area.y, width, area.height),
            Rect::new(area.x + width + GAP, area.y, wide, area.height),
        ]
    }

    fn dialog_place(area: Rect) -> Rect {
        let [_, r] = Self::places(area);
        Rect::new(r.x + 110, r.y + 60, 330, 220)
    }

    fn palette_place(area: Rect) -> Rect {
        let [_, r] = Self::places(area);
        Rect::new(r.x + 200, r.y + 340, 220, 150)
    }

    fn video_place(area: Rect) -> Rect {
        Rect::new(area.x + 30, area.bottom() - 130, 170, 100)
    }

    fn now(&self) -> u64 {
        self.origin.elapsed().as_nanos() as u64
    }

    /// Runs a motion and returns what the camera saw, with the time of each picture.
    fn film(
        &mut self,
        targets: &[TrackTarget],
        handles: &HashMap<WindowId, isize>,
        kind: TransitionKind,
        workspace: bool,
        place: impl Fn(&Self),
    ) -> Vec<(f64, Vec<u32>)> {
        let mut timeline = MotionTimeline::with_capacity(4);
        timeline.set_motion(MotionSection {
            compositor_slides: true,
            window_easing: Easing::Hyprland,
            ..MotionSection::DEFAULT
        });
        let camera = Camera::roll(self.area);
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        timeline.start_or_retarget(1, self.now(), kind, targets);
        timeline.set_on_top(|window| self.floats.contains(&window));
        let home = workspace.then_some(self.area);
        let now = self.now();
        assert!(self.scene.prepare_transition(
            &mut timeline,
            now,
            home,
            targets,
            handles,
            self.focused,
            kind,
            false,
        ));
        place(self);
        if workspace {
            let none = |_, _, _, base| base;
            self.scene
                .after_placement_workspace(self.area, &mut timeline, handles, &[], none);
        } else {
            let none = |_, _, _, base| base;
            self.scene
                .after_placement(&mut timeline, handles, &[], &[], none);
        }
        while start.elapsed() < Duration::from_millis(700) {
            let now = self.now();
            pump();
            if self.scene.is_visible() {
                self.scene.present_frame(&mut timeline, now, home);
                self.scene.tick_post_slide_hold(now);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!self.scene.is_visible());
        let shots = camera.cut();
        shots
            .into_iter()
            .map(|s| {
                let late = s.at.saturating_duration_since(start).as_secs_f64();
                (late * 1000.0, s.px)
            })
            .collect()
    }
}

/// What the camera sees once nothing moves any more. Windows zooms new windows in.
fn settled(area: Rect) -> Vec<u32> {
    let start = Instant::now();
    let mut still = Camera::still(area);
    loop {
        std::thread::sleep(Duration::from_millis(150));
        let next = Camera::still(area);
        if next == still || start.elapsed() > Duration::from_secs(3) {
            return next;
        }
        still = next;
    }
}

fn pump() {
    unsafe {
        let mut msg = Default::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

/// How far apart two pixels are, in the color that differs the most.
fn distance(a: u32, b: u32) -> u32 {
    let part = |px: u32, i: u32| px >> (8 * i) & 255;
    let parts = (0..3).map(|i| part(a, i).abs_diff(part(b, i)));
    parts.max().unwrap()
}

/// Writes a picture that people can look at, if they ask for it.
fn save(name: &str, px: &[u32], (w, h): (i32, i32)) {
    let Some(dir) = std::env::var_os("MOTIONWM_FILM_DIR") else {
        return;
    };
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    out.extend(
        px.iter()
            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]),
    );
    std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), out).unwrap();
}

/// The pixels of a part of the area, without a border of `cut` pixels.
fn part_of(px: &[u32], area: Rect, part: Rect, cut: i32) -> Vec<u32> {
    let rows = part.y - area.y + cut..part.bottom() - area.y - cut;
    let columns = part.x - area.x + cut..part.right() - area.x - cut;
    rows.flat_map(|y| columns.clone().map(move |x| (x, y)))
        .map(|(x, y)| px[(y * area.width + x) as usize])
        .collect()
}

/// The overlay shows up and leaves without a motion here, so nothing may change.
#[test]
#[ignore = "shows small nonactivating windows on a Windows 11 x64 desktop for about four seconds"]
fn a_dialog_looks_the_same_below_the_overlay() {
    for display in inspect_displays(GapConfig::default()).unwrap().displays {
        let corner = display.dpi_x as i32 / 8;
        let mut desk = Desk::new(display);
        let area = desk.area;
        // It lies above the tile that the user works in.
        let float = Rect::new(area.x + 64, area.y + 54, 290, 230);
        let (float, _layer) = desk.float(WindowId(3), float);
        // One on another workspace waits beside the display. Its shadow must not reach back.
        let away = Rect::new(area.x, area.y + 40, 300, 420);
        let plain = WINDOW_EX_STYLE::default();
        let away = open_as(away, None, WS_CAPTION | WS_SYSMENU, plain);
        cloak(&away, 1);
        let real = settled(area);
        let float_place = Win32Backend::new().extended_frame_bounds(id(&float));
        let float_place = float_place.unwrap();
        let [l, r] = Desk::places(area);
        let tiles = [
            (WindowId(1), id(&desk.left), l),
            (WindowId(2), id(&desk.right), r),
            (WindowId(3), id(&float), float_place),
        ];
        let now = desk.now();
        let focused = Some(WindowId(1));
        let away = [(WindowId(4), id(&away), None)];
        assert!(desk.scene.stand_by(area, &tiles, &away, focused, now));
        assert!(desk.scene.stages[0].nodes.contains_key(&WindowId(4)));
        let others = &desk.scene.stages[0].others;
        let own = |o: &Other| Win32Backend::current_pid(o.node.hwnd) == Some(std::process::id());
        if !others.iter().all(own) {
            println!("the user works on this display");
            continue;
        }
        assert_eq!(others.len(), 2, "only the dialogs");
        let until = now + 5_000_000_000;
        assert!(desk.scene.raise_stand_by(area, until));
        std::thread::sleep(Duration::from_millis(250));
        assert!(desk.scene.covers(area));
        let drawn = Camera::still(area);
        save("real", &real, AREA);
        save("drawn", &drawn, AREA);

        let far = |part: Rect, cut: i32| {
            let (a, b) = (
                part_of(&real, area, part, cut),
                part_of(&drawn, area, part, cut),
            );
            let far = a.iter().zip(&b).map(|(&a, &b)| distance(a, b));
            let worst = far.clone().max().unwrap();
            (worst, far.filter(|&d| d > 3).count())
        };
        for place in [
            Desk::dialog_place(area),
            Desk::palette_place(area),
            float_place,
        ] {
            let (x, y) = (place.x - 60, place.y - 50);
            let around = Rect::new(x, y, place.width + 120, place.height + 100);
            let (page, whole) = (far(place, corner), far(around, 0));
            println!("page {page:?}, with its frame and shadow {whole:?}");
            // Only the corners of the border differ, by a few pixels.
            assert!(page.0 <= 1 && whole.0 <= 60, "{page:?} {whole:?}");
            assert!(whole.1 < 99, "{page:?} {whole:?}");
        }
        assert_eq!(far(Desk::video_place(area), 0).0, 0);
        let edge = Rect::new(area.right() - 44, area.y + 40, 40, area.height - 80);
        let edge = far(edge, 0);
        println!("the edge next to the other workspace {edge:?}");
        assert!(edge.0 <= 1, "{edge:?}");
        desk.scene.cancel_and_hide();
    }
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about three seconds"]
fn a_dialog_and_a_video_stay_while_tiles_move() {
    let mut desk = Desk::new(film_display());
    let area = desk.area;
    let before = settled(area);
    let [l, r] = Desk::places(area);
    let (a, b) = (WindowId(1), WindowId(2));
    let handles = HashMap::from([(a, id(&desk.left)), (b, id(&desk.right))]);
    let moves = |window, from: Rect, to: Rect| TrackTarget {
        window,
        start: Pose::opaque(from),
        end: Pose::opaque(to),
        native_scale: true,
    };
    // They change places and keep their sizes.
    let [to_right, to_left] = [
        Rect::new(area.right() - l.width, l.y, l.width, l.height),
        Rect::new(area.x, r.y, r.width, r.height),
    ];
    let targets = [moves(a, l, to_right), moves(b, r, to_left)];
    let kind = TransitionKind::ReflowOrSwap;
    let shots = desk.film(&targets, &handles, kind, false, |desk| {
        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE;
        for (app, to) in [(&desk.left, to_right), (&desk.right, to_left)] {
            unsafe { SetWindowPos(app.0, None, to.x, to.y, 0, 0, flags) }.unwrap();
        }
    });
    let moved = shots.iter().filter(|(_, px)| *px != before).count();
    println!("{} pictures, {moved} of them changed", shots.len());
    assert!(moved > 5);
    let (dialog, video) = (Desk::dialog_place(area), Desk::video_place(area));
    for (at, px) in &shots {
        for (name, part, cut) in [("dialog", dialog, 12), ("video", video, 0)] {
            let (now, was) = (
                part_of(px, area, part, cut),
                part_of(&before, area, part, cut),
            );
            let far = now.iter().zip(&was).filter(|&(&a, &b)| distance(a, b) > 2);
            let far = far.count();
            if far > 0 {
                save(&format!("{name}-{at:.0}"), px, AREA);
            }
            assert_eq!(far, 0, "{name} changes after {at:.0} ms");
        }
    }
}

/// A picture above the wallpaper that one can partly see through, like a clock on the desktop.
fn clock(rect: Rect, kind: WINDOW_EX_STYLE, below: &FakeElectron) -> FakeElectron {
    use windows::Win32::Foundation::{POINT, SIZE};
    use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
    use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow, WS_EX_LAYERED};
    let clock = open_as(
        rect,
        None,
        WINDOW_STYLE::default(),
        WS_EX_TOOLWINDOW | WS_EX_LAYERED | kind,
    );
    // Nothing at the top, a dark pane below it, and bright lines on that.
    let pixel = |(x, y): (i32, i32)| match y {
        _ if y < rect.height / 3 => 0,
        _ if y % 24 < 9 && x > 20 && x < rect.width - 20 => 0xffe0_e8f0,
        _ => 0x9010_1820,
    };
    let (w, h) = (rect.width, rect.height);
    let px: Vec<u32> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(pixel)
        .collect();
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let mut bits = std::ptr::null_mut();
        let info = bitmap_info(w, h);
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits.cast(), px.len());
        let old = SelectObject(dc, bitmap.into());
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let size = SIZE { cx: w, cy: h };
        let from = POINT::default();
        UpdateLayeredWindow(
            clock.0,
            None,
            None,
            Some(&size),
            Some(dc),
            Some(&from),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .unwrap();
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        SetWindowPos(clock.0, Some(below.0), 0, 0, 0, 0, flags).unwrap();
    }
    clock
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about three seconds"]
fn a_clock_on_the_desktop_stays_while_tiles_move() {
    use windows::Win32::UI::WindowsAndMessaging::WS_EX_TRANSPARENT;
    let mut desk = Desk::new(film_display());
    let area = desk.area;
    // There is one tile, and room beside it.
    cloak(&desk.right, 1);
    let [l, _] = Desk::places(area);
    let to = Rect::new(l.x + 120, l.y, l.width, l.height);
    let places = [
        Rect::new(area.x + 480, area.y + 60, 320, 200),
        Rect::new(area.x + 480, area.y + 300, 320, 200),
        Rect::new(area.x + 820, area.y + 60, 60, 440),
    ];
    // Clicks go through the second one, and through an outline around the tile.
    let plain = WINDOW_EX_STYLE::default();
    let outline = Rect::new(l.x - 6, l.y - 6, l.width + 12, l.height + 12);
    let _clocks = [
        clock(places[0], plain, &desk.left),
        clock(places[1], WS_EX_TRANSPARENT, &desk.left),
        clock(outline, WS_EX_TRANSPARENT, &desk.left),
    ];
    // An app that MotionWM leaves alone, and two that nobody sees: one behind that app, and
    // one behind the tile, both before and after.
    let behind_tile = Rect::new(to.x + 10, l.y + 100, 140, 120);
    let _apps = [places[2], places[2], behind_tile].map(|place| {
        let app = open(place, None, WINDOW_STYLE::default());
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        unsafe { SetWindowPos(app.0, Some(desk.left.0), 0, 0, 0, 0, flags) }.unwrap();
        paint_all(&app, FLOAT);
        app
    });
    let before = settled(area);
    save("before", &before, AREA);
    let a = WindowId(1);
    let handles = HashMap::from([(a, id(&desk.left))]);
    let targets = [TrackTarget {
        window: a,
        start: Pose::opaque(l),
        end: Pose::opaque(to),
        native_scale: true,
    }];
    let kind = TransitionKind::ReflowOrSwap;
    let shown = std::cell::Cell::new(0);
    let shots = desk.film(&targets, &handles, kind, false, |desk| {
        shown.set(desk.scene.stages[0].others.len());
        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE;
        unsafe { SetWindowPos(desk.left.0, None, to.x, to.y, 0, 0, flags) }.unwrap();
    });
    let moved = shots.iter().filter(|(_, px)| *px != before).count();
    println!("{} pictures, {moved} of them changed", shots.len());
    assert!(moved > 5);
    for (at, px) in &shots {
        for (i, &place) in places.iter().enumerate() {
            let now = part_of(px, area, place, 0);
            let was = part_of(&before, area, place, 0);
            let far = now.iter().zip(&was).map(|(&a, &b)| distance(a, b));
            let (worst, far) = (far.clone().max().unwrap(), far.filter(|&d| d > 2).count());
            if far > 0 {
                save(&format!("clock-{i}-{at:.0}"), px, AREA);
            }
            assert_eq!(far, 0, "clock {i} after {at:.0} ms, by up to {worst}");
        }
    }
    assert_eq!(shown.get(), 3, "the clocks and one app");
}

/// While the mouse drags something, a new motion begins at least every 16 ms. The pictures of
/// what does not move are the same all the time, because a new one is empty at first.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about four seconds"]
fn a_dialog_and_a_clock_stay_during_many_quick_steps() {
    let mut desk = Desk::new(film_display());
    let _ = unsafe { DestroyWindow(desk.video.0) };
    let area = desk.area;
    let [l, r] = Desk::places(area);
    let l = Rect::new(l.x, l.y, l.width, 300);
    let flags = SWP_NOACTIVATE | SWP_NOZORDER;
    unsafe { SetWindowPos(desk.left.0, None, l.x, l.y, l.width, l.height, flags) }.unwrap();
    desk.left.paint(l.width, l.height);
    let place = Rect::new(area.x + 10, area.bottom() - 50, 270, 45);
    let _clock = clock(place, WINDOW_EX_STYLE::default(), &desk.left);
    let before = settled(area);
    let (a, b) = (WindowId(1), WindowId(2));
    let handles = HashMap::from([(a, id(&desk.left)), (b, id(&desk.right))]);
    let mut timeline = MotionTimeline::with_capacity(4);
    timeline.set_motion(MotionSection {
        compositor_slides: true,
        window_easing: Easing::Hyprland,
        ..MotionSection::DEFAULT
    });
    let kind = TransitionKind::ReflowOrSwap;
    let at = |step: i32| Rect::new(l.x, l.y + 4 * step, l.width, l.height);
    let mut pictures = Vec::new();
    let camera = Camera::roll(area);
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    let mut step = 0;
    while step < 50 || desk.scene.is_visible() {
        let due = Duration::from_millis(16 * step as u64);
        if step < 50 && start.elapsed() >= due {
            let moves = |window, from, to| TrackTarget {
                window,
                start: Pose::opaque(from),
                end: Pose::opaque(to),
                native_scale: true,
            };
            let targets = [moves(a, at(step), at(step + 1)), moves(b, r, r)];
            step += 1;
            let now = desk.now();
            timeline.start_or_retarget(step as u64, now, kind, &targets);
            let (scene, none) = (&mut desk.scene, |_, _, _, base| base);
            assert!(scene.prepare_transition(
                &mut timeline,
                now,
                None,
                &targets,
                &handles,
                None,
                kind,
                false
            ));
            let to = at(step);
            let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE;
            unsafe { SetWindowPos(desk.left.0, None, to.x, to.y, 0, 0, flags) }.unwrap();
            scene.after_placement(&mut timeline, &handles, &[], &[], none);
            let live = |o: &Other| (o.node.hwnd, o.node.live.as_ref().unwrap().visual.as_raw());
            pictures.push(scene.stages[0].others.iter().map(live).collect::<Vec<_>>());
        }
        pump();
        let now = desk.now();
        desk.scene.present_frame(&mut timeline, now, None);
        desk.scene.tick_post_slide_hold(now);
        std::thread::sleep(Duration::from_millis(1));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    let shots = camera.cut();
    assert_eq!(pictures[0].len(), 3, "two dialogs and the clock");
    assert!(pictures.iter().all(|now| *now == pictures[0]));
    let moved = shots.iter().filter(|s| s.px != before).count();
    println!("{} pictures, {moved} of them changed", shots.len());
    assert!(moved > 20);
    let parts = [
        ("dialog", Desk::dialog_place(area), 12),
        ("palette", Desk::palette_place(area), 12),
        ("clock", place, 0),
        // The tile that rests, beside its dialogs.
        ("tile", Rect::new(r.x + 460, r.y + 40, 110, 500), 0),
    ];
    let mut bad = Vec::new();
    for (i, shot) in shots.iter().enumerate() {
        for (name, part, cut) in parts {
            let now = part_of(&shot.px, area, part, cut);
            let was = part_of(&before, area, part, cut);
            let far = now.iter().zip(&was).filter(|&(&a, &b)| distance(a, b) > 2);
            let far = far.count();
            if far > 0 {
                save(&format!("{name}-{i}"), &shot.px, AREA);
                bad.push(format!("{name}: {far} pixels in picture {i}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// It takes part in the motion like a tile, but does not move.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about three seconds"]
fn a_floating_window_stays_above_tiles_that_move() {
    let mut desk = Desk::new(film_display());
    let area = desk.area;
    let (a, b, c) = (WindowId(1), WindowId(2), WindowId(3));
    let place = Rect::new(area.x + 220, area.y + 130, 300, 260);
    let (float, _layer) = desk.float(c, place);
    // The user works in the tile that crosses below it.
    desk.focused = Some(b);
    let before = settled(area);
    save("float", &before, AREA);
    let [l, r] = Desk::places(area);
    let handles = HashMap::from([(a, id(&desk.left)), (b, id(&desk.right)), (c, id(&float))]);
    let moves = |window, from: Rect, to: Rect| TrackTarget {
        window,
        start: Pose::opaque(from),
        end: Pose::opaque(to),
        native_scale: true,
    };
    let [to_right, to_left] = [
        Rect::new(area.right() - l.width, l.y, l.width, l.height),
        Rect::new(area.x, r.y, r.width, r.height),
    ];
    let seen = Win32Backend::new()
        .extended_frame_bounds(id(&float))
        .unwrap();
    let targets = [
        moves(a, l, to_right),
        moves(b, r, to_left),
        moves(c, seen, seen),
    ];
    let kind = TransitionKind::ReflowOrSwap;
    let shots = desk.film(&targets, &handles, kind, false, |desk| {
        let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE;
        for (app, to) in [(&desk.left, to_right), (&desk.right, to_left)] {
            unsafe { SetWindowPos(app.0, None, to.x, to.y, 0, 0, flags) }.unwrap();
        }
    });
    let moved = shots.iter().filter(|(_, px)| *px != before).count();
    println!(
        "{} pictures, {moved} of them changed, {seen:?}",
        shots.len()
    );
    assert!(moved > 5);
    let was = part_of(&before, area, seen, 12);
    let mut bad = 0;
    for (at, px) in &shots {
        let now = part_of(px, area, seen, 12);
        let far = now.iter().zip(&was).map(|(&a, &b)| distance(a, b));
        let (worst, far) = (far.clone().max().unwrap(), far.filter(|&d| d > 2).count());
        if far > 0 {
            save(&format!("float-{at:.0}"), px, AREA);
            println!("{at:6.1} ms: {far} pixels differ, by up to {worst}");
            bad += 1;
        }
    }
    assert_eq!(bad, 0, "the floating window changes");
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about three seconds"]
fn the_dialogs_of_a_workspace_slide_with_their_apps() {
    let mut desk = Desk::new(film_display());
    let area = desk.area;
    let [l, r] = Desk::places(area);
    // The other workspace has one app with a dialog, and both are hidden.
    let next = open(area, None, WINDOW_STYLE::default());
    paint_all(&next, 0x40_40d0);
    let its_place = Rect::new(area.x + 300, area.y + 100, 260, 200);
    let its_dialog = dialog_of(&next, its_place, WS_EX_TOOLWINDOW);
    paint_all(&its_dialog, VIDEO);
    cloak(&next, 1);
    assert!(Win32Backend::is_cloaked(id(&its_dialog)));
    let _ = unsafe { DestroyWindow(desk.video.0) };
    std::thread::sleep(Duration::from_millis(200));
    let (a, b, c) = (WindowId(1), WindowId(2), WindowId(3));
    let handles = HashMap::from([(a, id(&desk.left)), (b, id(&desk.right)), (c, id(&next))]);
    let slide = |window, rect: Rect, (from, to): (i32, i32)| TrackTarget {
        window,
        start: Pose::opaque(rect).shifted(from, 0),
        end: Pose::opaque(rect).shifted(to, 0),
        native_scale: false,
    };
    let w = area.width;
    let targets = [
        slide(a, l, (0, -w)),
        slide(b, r, (0, -w)),
        slide(c, area, (w, 0)),
    ];
    let kind = TransitionKind::WorkspaceSwitch;
    let shots = desk.film(&targets, &handles, kind, true, |desk| {
        cloak(&next, 0);
        cloak(&desk.left, 1);
        cloak(&desk.right, 1);
    });
    // The page of the next app begins at its left edge, and each dialog has its own color.
    let left_edge = |px: &[u32], y: i32, color: u32| {
        let row = &px[(y * w) as usize..((y + 1) * w) as usize];
        row.iter().position(|&p| distance(p, color) <= 3)
    };
    let row = its_place.y - area.y + its_place.height - 30;
    let old = Desk::dialog_place(area);
    let mut seen = [0; 2];
    for (at, px) in &shots {
        let page = left_edge(px, 30, 0x40_40d0);
        let dialog = left_edge(px, row, VIDEO);
        let gone = left_edge(px, old.bottom() - area.y - 30, DIALOG);
        println!("{at:6.1} ms: page {page:?}, its dialog {dialog:?}, the old one {gone:?}");
        let Some(page) = page.filter(|&x| x > 0) else {
            continue;
        };
        // One pixel of border lies in between.
        let rest = its_place.x - area.x + 1;
        let expected = page as i32 + rest;
        if expected < w - 4 {
            let dialog = dialog.unwrap_or_else(|| panic!("no dialog after {at:.0} ms"));
            assert!((dialog as i32 - expected).abs() <= 9, "after {at:.0} ms");
            seen[0] += 1;
        }
        let expected = page as i32 - w + old.x - area.x + 1;
        if expected > 2 {
            let gone = gone.unwrap_or_else(|| panic!("the old dialog is gone after {at:.0} ms"));
            assert!((gone as i32 - expected).abs() <= 9, "after {at:.0} ms");
            seen[1] += 1;
        }
    }
    assert!(seen[0] > 2, "{seen:?}");
}
