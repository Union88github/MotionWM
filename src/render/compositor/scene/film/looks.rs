//! Compares tiles pixel by pixel: with each other, and with the window that they stand for.

use super::*;
use crate::render::compositor::edge_fill::EdgeFill;
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
    DwmSetWindowAttribute,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};

const AREA: (i32, i32) = (900, 700);
const SIZE: (i32, i32) = (480, 360);
const BORDER_BGRA: [u8; 4] = [90, 180, 250, 255];

/// A desktop that shows wherever something shines through.
fn checkered((w, h): (i32, i32)) -> Vec<u32> {
    let color = |i: i32| match (i % w / 6 + i / w / 6) % 2 {
        0 => 0xffe8_c840,
        _ => 0xff20_50b0,
    };
    (0..w * h).map(color).collect()
}

/// How a capture shows a window: its round corners are empty.
fn as_captured(px: &[u32], (w, h): (i32, i32), radius: f32) -> Vec<u32> {
    let past = |at: i32, len: i32| (radius - (at.min(len - 1 - at) as f32 + 0.5)).max(0.0);
    let pixel = |(i, &px): (usize, &u32)| {
        let (x, y) = (i as i32 % w, i as i32 / w);
        let share = (radius + 0.5 - past(x, w).hypot(past(y, h))).clamp(0.0, 1.0);
        let part = |shift: u32| (((px >> shift & 255) as f32 * share).round() as u32) << shift;
        part(24) | part(16) | part(8) | part(0)
    };
    px.iter().enumerate().map(pixel).collect()
}

fn frame_of(
    gpu: &D3d11Context,
    px: &[u32],
    (w, h): (i32, i32),
    is_opaque: bool,
) -> ValidatedGpuFrame {
    let mut frame = super::super::tests::make_frame(gpu, 0, WindowId(1), w as u32, h as u32);
    let _guard = gpu.lock_context();
    let (context, bytes) = (gpu.immediate_context(), px.as_ptr().cast());
    unsafe { context.UpdateSubresource(&frame.texture, 0, None, bytes, w as u32 * 4, 0) };
    frame.is_opaque = is_opaque;
    frame
}

fn set<T>(app: &FakeElectron, name: DWMWINDOWATTRIBUTE, value: T) {
    let size = size_of::<T>() as u32;
    unsafe { DwmSetWindowAttribute(app.0, name, (&raw const value).cast(), size) }.unwrap();
}

/// How far apart two pixels are, in the color that differs the most.
fn distance(a: u32, b: u32) -> u32 {
    let part = |px: u32, i: u32| px >> (8 * i) & 255;
    let parts = (0..3).map(|i| part(a, i).abs_diff(part(b, i)));
    parts.max().unwrap()
}

/// DWM leaves out what lies below an opaque picture, and what lies below the base of a tile
/// that shows its window. Both must not change a pixel.
#[test]
#[ignore = "shows a small tile on a Windows 11 x64 desktop for about two seconds"]
fn a_solid_tile_looks_like_the_window() {
    let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let displays = inspect_displays(GapConfig::default()).unwrap().displays;
    for display in displays {
        compare_on(display);
    }
}

fn compare_on(mut display: DisplayInfo) {
    let at = display.work_rect;
    let area = Rect::new(at.x + 40, at.y + 60, AREA.0, AREA.1);
    display.work_rect = area;
    let origin = Instant::now();
    let config = HybridCompositorConfig::default();
    let mut scene = HybridCompositor::new(&[display], origin, config).unwrap();
    let (gpu, dcomp) = (scene.dev.gpu.clone(), scene.dev.dcomp.clone());
    let stage = &mut scene.stages[0];
    let dest = HWND(stage.surface.raw_handle() as *mut _);
    let still = Rect::new(area.x + 60, area.y + 50, SIZE.0, SIZE.1);
    let whole = Rect::new(0, 0, SIZE.0, SIZE.1);

    // First what Windows shows.
    let app = FakeElectron::open(still, stage.surface.raw_handle());
    let desktop = FakeElectron::open(area, stage.surface.raw_handle());
    put_below(desktop.0, app.0.0 as isize);
    stage.backdrop = Some(desktop.0.0 as isize);
    desktop.show_picture(AREA, &checkered(AREA));
    set(&app, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
    let [b, g, r, _] = BORDER_BGRA;
    set(&app, DWMWA_BORDER_COLOR, u32::from_le_bytes([r, g, b, 0]));
    std::thread::sleep(Duration::from_millis(400));
    let real = Camera::still(area);

    let page: Vec<u32> = unsafe {
        let dc = GetDC(Some(app.0));
        let px = read_pixels(dc, whole);
        ReleaseDC(Some(app.0), dc);
        px.iter().map(|px| px | 0xff00_0000).collect()
    };
    let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
    let edges = EdgeFill {
        size: SIZE,
        wide: false,
        right: (1..=h).map(|y| page[y * w - 1].into()).collect(),
        bottom: page[(h - 1) * w..].iter().map(|&px| px.into()).collect(),
        bars: None,
    };
    let id = WindowId(1);
    let looks = (&gpu, &dcomp);
    scene.edge_fills.learn(id, 0, edges);
    let fill = scene
        .edge_fills
        .find_or_guess(looks, id, 0, SIZE, (true, true));

    let mut picture_of = |px: &[u32], size: (i32, i32), solid: bool| {
        let frame = frame_of(&gpu, px, size, solid);
        let rect = Rect::new(0, 0, size.0, size.1);
        let (pool, upload) = (&mut scene.pool, frame.upload());
        pool.create_provisional_surface(&gpu, &dcomp, rect, upload)
            .unwrap()
    };
    let behind = unsafe { dcomp.CreateVisual() }.unwrap();
    let below = picture_of(&checkered(AREA), AREA, true);
    unsafe { behind.SetContent(&**below) }.unwrap();
    stage.show();

    // A motion that takes hours stands still in every picture.
    let mut timeline = MotionTimeline::with_capacity(1);
    timeline.set_motion(MotionSection {
        compositor_slides: true,
        window_easing: Easing::Linear,
        reflow_or_swap_ms: 20_000_000,
        ..MotionSection::DEFAULT
    });
    let look = FrameLook {
        dpi: stage.scale.dpi_x,
        framed: true,
        rounded: true,
        small: false,
        dark: false,
        active: false,
        border_bgra: BORDER_BGRA,
        hdr_page: stage.scale.hdr_white_level.map(|_| [3; 3]),
        is_glass: false,
    };
    let moved = Rect::new(still.x + 100, still.y + 70, SIZE.0, SIZE.1);
    let grown = Rect::new(still.x + 11, still.y + 7, 700, 560);
    let small = Rect::new(still.x - 29, still.y + 47, 330, 250);
    for (shows, to, share) in [
        ("a picture", still, 0.0),
        ("a picture", moved, 0.3737),
        ("a picture", grown, 0.437),
        ("a picture", small, 0.5757),
        ("the window", still, 0.0),
        ("the window", moved, 0.3737),
        ("a frozen window", grown, 0.437),
        ("a frozen window", small, 0.5757),
    ] {
        let mut shoot = |solid: bool| {
            let captured = as_captured(&page, SIZE, look.radius_px());
            let picture = picture_of(if solid { &page } else { &captured }, SIZE, solid);
            let mut node = WindowNode::new(id, &gpu, &dcomp).unwrap();
            node.set_frame(&gpu, &dcomp, &mut scene.frame_skins, look)
                .unwrap();
            node.shape =
                TileTransitionShape::classify(still, to, false, false, false, false, false, false);
            node.is_opaque = solid;
            let (start, end) = (Pose::opaque(still), Pose::opaque(to));
            let (source, live) = match shows {
                "a picture" => (Some(StillSource::GpuSurface(picture)), None),
                "the window" => {
                    let (dev, (w, h)) = (&scene.dev, SIZE);
                    let (visual, _thumb) = dev
                        .create_shared_thumbnail(dest, app.0, whole, w, h, false)
                        .unwrap();
                    let live = LiveThumbVisual {
                        hwnd: app.0.0 as isize,
                        visual,
                        _thumb,
                        origin: (0, 0),
                    };
                    (None, Some(live))
                }
                _ => {
                    let known = Known {
                        fill: fill.clone(),
                        bars: Some(picture),
                        is_current: false,
                    };
                    let margins = Margins::new(SIZE, look.dpi, None);
                    let bands = scene
                        .dev
                        .freeze_window(dest, app.0, (0, 0), SIZE, margins, known);
                    (Some(StillSource::DwmFrozen(bands.unwrap())), None)
                }
            };
            let content = if live.is_some() {
                AuthoritativeContent::LiveWindow
            } else {
                AuthoritativeContent::SourceSnapshot
            };
            node.configure_layers(
                &gpu, &dcomp, content, source, SIZE, look.dpi, look.dpi, false, live, None, None,
                area, start, end, still,
            )
            .unwrap();
            if let Some(fill) = &fill {
                node.fill_gaps(&dcomp, SIZE, fill).unwrap();
            }
            let target = TrackTarget {
                window: id,
                start,
                end,
                native_scale: true,
            };
            timeline.start_or_retarget(1, 0, TransitionKind::ReflowOrSwap, &[target]);
            let timing = timeline.resize_timing().unwrap();
            let now_ns = origin.elapsed().as_nanos() as u64;
            let gone = (timing.duration_ns as f64 * share / 100.0) as i64;
            let begin = win_sched::begin_qpc_at(&dcomp, origin, now_ns).unwrap() - gone;
            node.commit_gpu_animations(
                &dcomp,
                area,
                start,
                end,
                timing,
                win_sched::Begin::At(begin),
            )
            .unwrap();
            unsafe {
                stage.tiles_layer.RemoveAllVisuals().unwrap();
                for visual in [&behind, &node.group] {
                    stage.tiles_layer.AddVisual(visual, false, None).unwrap();
                }
                dcomp.Commit().unwrap();
                dcomp.WaitForCommitCompletion().unwrap();
                for _ in 0..3 {
                    DwmFlush().unwrap();
                }
            }
            Camera::still(area)
        };
        let far = |a: &[u32], b: &[u32], most: u32| {
            let pairs = a.iter().zip(b);
            pairs.filter(|&(&a, &b)| distance(a, b) > most).count()
        };
        let (captured, solid) = (shoot(false), shoot(true));
        // A pixel or two of the round corners can blend in another way. The empty corners of
        // a captured picture lie inside of a tile that has grown.
        let apart = far(&captured, &solid, 20);
        let most = if to == grown { 24 } else { 4 };
        assert!(apart <= most, "{shows} to {to:?}: {apart} pixels differ");
        if (shows, to) == ("the window", still) {
            assert_eq!(far(&real, &solid, 8), 0, "unlike the real window");
        }
    }
    unsafe { stage.tiles_layer.RemoveAllVisuals() }.unwrap();
    scene.cancel_and_hide();
}
