//! Windows fades a window out that closes, above the overlay. The tile next to it grows into
//! the free place meanwhile.

use super::*;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, SetWindowLongW, WS_CAPTION,
};

const AREA: (i32, i32) = (900, 560);
const GAP: i32 = 20;
/// The page of the window that closes, as the camera sees it.
const CLOSING: u32 = 0x30_a060;

struct Seen {
    at_ms: f64,
    /// How much of the closing window shows in its middle, from 0 to 1.
    strength: f64,
    /// Its left and right edge, while one can still see it.
    edges: Option<(i32, i32)>,
}

/// Only an app with a title bar fades out.
fn open_app(rect: Rect, stage: isize) -> FakeElectron {
    let app = FakeElectron::open(rect, stage);
    unsafe {
        // It keeps its page over the whole window, because it does not get to know.
        let style = GetWindowLongW(app.0, GWL_STYLE) as u32 | WS_CAPTION.0;
        SetWindowLongW(app.0, GWL_STYLE, style as i32);
        let kind = GetWindowLongW(app.0, GWL_EXSTYLE) as u32 & !WS_EX_TOOLWINDOW.0;
        SetWindowLongW(app.0, GWL_EXSTYLE, kind as i32);
        let dc = GetDC(Some(app.0));
        let color = CLOSING.swap_bytes() >> 8;
        FakeElectron::fill(dc, 0, 0, rect.width, rect.height, color);
        ReleaseDC(Some(app.0), dc);
    }
    app
}

fn film_closing(motion: MotionSection) -> Vec<Seen> {
    let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mut display = film_display();
    let at = display.work_rect;
    let area = Rect::new(at.x + 60, at.y + 80, AREA.0, AREA.1);
    display.work_rect = area;
    let origin = Instant::now();
    let now = || origin.elapsed().as_nanos() as u64;
    let config = HybridCompositorConfig::default();
    let mut scene = HybridCompositor::new(&[display], origin, config).unwrap();
    let stage = scene.overlay_handles()[0];
    let panel = FakeElectron::open(area, stage);
    let wallpaper = bare_stage(&mut scene, &panel, area, now());
    panel.show_picture(AREA, &wallpaper);

    let half = (area.width - GAP) / 2;
    let left = Rect::new(area.x, area.y, half, area.height);
    let right = Rect::new(area.x + half + GAP, area.y, half, area.height);
    let staying = WindowId(1);
    let app = FakeElectron::open(left, stage);
    let gone = open_app(right, stage);
    std::thread::sleep(Duration::from_millis(200));
    let camera = Camera::roll(area);
    std::thread::sleep(Duration::from_millis(60));

    let start = Instant::now();
    drop(gone);
    let targets = [TrackTarget {
        window: staying,
        start: Pose::opaque(left),
        end: Pose::opaque(area),
        native_scale: true,
    }];
    let mut timeline = MotionTimeline::with_capacity(1);
    timeline.set_motion(motion);
    let kind = TransitionKind::ReflowOrSwap;
    let handles = HashMap::from([(staying, app.0.0 as isize)]);
    let begun = now();
    timeline.start_or_retarget(1, begun, kind, &targets);
    assert!(scene.prepare_transition(
        &mut timeline,
        begun,
        None,
        &targets,
        &handles,
        Some(staying),
        kind,
        false,
    ));
    app.resize(left, area);
    scene.after_placement(&mut timeline, &handles, &[], &[], |_, _, _, base| base);
    let mut painted = false;
    while start.elapsed() < Duration::from_millis(900) {
        if !painted && start.elapsed() > Duration::from_millis(60) {
            app.paint(area.width, area.height);
            painted = true;
        }
        unsafe {
            let mut msg = Default::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        if scene.is_visible() {
            advance(&mut scene, &mut timeline, now());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let shots = camera.cut();
    scene.cancel_and_hide();
    let green = |px: u32| {
        // Neither the wallpaper nor the other window has more green than red and blue.
        let [b, g, r, _] = px.to_le_bytes().map(i32::from);
        g - r.max(b)
    };
    let full = green(CLOSING);
    let w = area.width;
    let (middle_x, middle_y) = (right.x - area.x + half / 2, area.height / 2);
    let seen = shots.iter().map(|shot| {
        let at = |x: i32, y: i32| green(shot.px[(y * w + x) as usize]);
        let strength = f64::from(at(middle_x, middle_y).max(0)) / f64::from(full);
        let shows = |x: &i32| f64::from(at(*x, middle_y)) > strength * f64::from(full) / 2.0;
        let edges = (strength > 0.08)
            .then(|| Some(((0..w).find(shows)?, (0..w).rev().find(shows)?)))
            .flatten();
        Seen {
            at_ms: shot.at.saturating_duration_since(start).as_secs_f64() * 1000.0,
            strength,
            edges,
        }
    });
    seen.collect()
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about two seconds"]
fn windows_fades_a_closing_window_out_above_the_overlay() {
    let motion = MotionSection {
        compositor_slides: true,
        window_easing: Easing::Hyprland,
        ..MotionSection::DEFAULT
    };
    let seen = film_closing(motion);
    let seen: Vec<_> = seen.iter().filter(|s| s.at_ms > 0.0).collect();
    for s in seen.iter().take_while(|s| s.at_ms < 420.0) {
        println!("{:6.1} ms: {:.2} {:?}", s.at_ms, s.strength, s.edges);
    }
    // It never comes back, and in between one sees several steps.
    assert!(
        seen.windows(2)
            .all(|w| w[1].strength <= w[0].strength + 0.02)
    );
    let steps = seen.iter().filter(|s| (0.1..0.95).contains(&s.strength));
    assert!(steps.count() >= 3);
    let gone = seen.iter().find(|s| s.strength < 0.03).unwrap();
    assert!(gone.at_ms < 300.0, "gone after {:.0} ms", gone.at_ms);
    // It shrinks a little around its middle.
    let (first, last) = (
        seen[0].edges.unwrap(),
        seen.iter().rev().find_map(|s| s.edges),
    );
    let (left, right) = last.unwrap();
    assert!(left > first.0 && right < first.1, "{first:?} -> {last:?}");
}
