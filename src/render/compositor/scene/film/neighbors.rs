//! Films two apps side by side. The left one paints at once, and the overlay has to stay for the
//! right one.

use super::*;

const NEWS: u32 = 0x00c0_40e0;
const SIZE: (i32, i32) = (780, 340);

struct Pair {
    scene: HybridCompositor,
    timeline: MotionTimeline,
    origin: Instant,
    area: Rect,
    dpi: u32,
    wallpaper: Vec<u32>,
    apps: [FakeElectron; 2],
    /// Each with its left edge and its width. They are as high as the display.
    places: [(i32, i32); 2],
    generation: u64,
    _panel: FakeElectron,
}

impl Pair {
    fn new(places: [(i32, i32); 2]) -> Self {
        let mut display = film_display();
        let (x, y) = (display.work_rect.x + 60, display.work_rect.y + 60);
        let area = Rect::new(x, y, SIZE.0, SIZE.1);
        display.work_rect = area;
        let (dpi, origin) = (display.dpi_x, Instant::now());
        let config = HybridCompositorConfig::default();
        let mut scene = HybridCompositor::new(&[display], origin, config).unwrap();
        let stage = scene.overlay_handles()[0];
        let panel = FakeElectron::open(area, stage);
        let wallpaper = bare_stage(&mut scene, &panel, area, origin.elapsed().as_nanos() as u64);
        panel.show_picture(SIZE, &wallpaper);
        let mut timeline = MotionTimeline::with_capacity(2);
        timeline.set_motion(MotionSection {
            compositor_slides: true,
            window_easing: Easing::Hyprland,
            reflow_or_swap_ms: 180,
            ..MotionSection::DEFAULT
        });
        let place = |(x, width)| Rect::new(area.x + x, area.y, width, area.height);
        let apps = places.map(|at| FakeElectron::open(place(at), stage));
        std::thread::sleep(Duration::from_millis(200));
        Self {
            scene,
            timeline,
            origin,
            area,
            dpi,
            wallpaper,
            apps,
            places,
            generation: 0,
            _panel: panel,
        }
    }

    fn now(&self) -> u64 {
        self.origin.elapsed().as_nanos() as u64
    }

    fn rects(&self) -> [Rect; 2] {
        let area = self.area;
        self.places
            .map(|(x, width)| Rect::new(area.x + x, area.y, width, area.height))
    }

    fn goes_to(&mut self, places: [(i32, i32); 2], divider: bool) {
        let from = self.rects();
        self.places = places;
        self.generation += 1;
        let (to, now) = (self.rects(), self.now());
        let ids = [WindowId(1), WindowId(2)];
        let handles = HashMap::from([0, 1].map(|i| (ids[i], self.apps[i].0.0 as isize)));
        let targets = [0, 1].map(|i| TrackTarget {
            window: ids[i],
            start: Pose::opaque(from[i]),
            end: Pose::opaque(to[i]),
            native_scale: true,
        });
        let kind = TransitionKind::ReflowOrSwap;
        let (scene, timeline) = (&mut self.scene, &mut self.timeline);
        timeline.start_or_retarget(self.generation, now, kind, &targets);
        assert!(
            scene.prepare_transition(timeline, now, None, &targets, &handles, None, kind, divider)
        );
        for (i, app) in self.apps.iter().enumerate() {
            app.resize(from[i], to[i]);
        }
        let resized = (0..2).filter(|&i| from[i].width != to[i].width).count();
        let watched = scene.after_placement(timeline, &handles, &[], &[], |_, _, _, base| base);
        assert_eq!(watched.len(), resized, "a shrinking app is watched too");
    }

    /// The app has painted its new size, and the capture worker has seen it.
    fn paints(&mut self, i: usize) {
        let (size, now) = ((self.places[i].1, self.area.height), self.now());
        self.apps[i].paint(size.0, size.1);
        let mut frame = self.apps[i].picture(&self.scene.dev.gpu, self.generation, size);
        frame.window = WindowId(i as u32 + 1);
        frame.capture_scale.dpi_x = self.dpi;
        let event = CaptureEvent::FrameReady {
            generation: self.generation,
            window: frame.window,
            monitor_id: 0,
            dominant_bg_bgra: None,
            edge_bands: None,
            interior_edge_density: 1.0,
            content_hash: now,
            frame_ns: Some(now),
            capture_startup_us: Some(0),
            saw_transient: false,
            exposed_cells: Some(64),
            readback_slot: None,
            frame_seq: self.generation,
            frame_token: self.generation,
            newest_received_seq: self.generation,
            client_paint_ms: Some(40.0),
            reason: HandoffReason::ValidatedFrame,
            is_shown: false,
        };
        self.scene.on_capture_event(event, Some(frame), now);
    }

    /// The loop of the session, until the given time after `start`.
    fn run_until(&mut self, start: Instant, ms: u64) {
        while start.elapsed() < Duration::from_millis(ms) {
            if self.scene.is_visible() {
                let now = self.now();
                advance(&mut self.scene, &mut self.timeline, now);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The left app changes again while the right one still works, so the overlay has to stay and
/// must not freeze the left one.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about two seconds"]
fn a_quick_app_stays_live_while_its_slow_neighbor_paints() {
    let (w, h) = SIZE;
    let mut pair = Pair::new([(0, 500), (520, 260)]);
    let camera = Camera::roll(pair.area);
    std::thread::sleep(Duration::from_millis(80));
    let start = Instant::now();
    pair.goes_to([(0, 380), (400, 380)], false);
    pair.run_until(start, 40);
    pair.paints(0);
    // The left tile has landed and shows its window, even if the start took long.
    pair.run_until(start, 420);
    assert!(
        pair.scene.is_visible(),
        "the slow neighbor holds the overlay"
    );
    unsafe {
        let dc = GetDC(Some(pair.apps[0].0));
        FakeElectron::fill(dc, 100, 100, 300, 200, NEWS);
        ReleaseDC(Some(pair.apps[0].0), dc);
    }
    pair.run_until(start, 650);
    pair.paints(1);
    pair.run_until(start, 1100);
    let shots = camera.cut();
    assert!(!pair.scene.is_visible(), "the overlay got stuck");
    let ms = |s: &Shot| s.at.duration_since(start).as_secs_f64() * 1e3;
    let during: Vec<_> = shots.iter().filter(|s| s.at >= start).collect();
    if let Some(dir) = std::env::var_os("MOTIONWM_FILM_DIR") {
        film(
            &std::path::Path::new(&dir).join("neighbors.ppm"),
            (w as usize, h as usize),
            &during.iter().map(|s| (ms(s), &s.px)).collect::<Vec<_>>(),
            &[40.0, 80.0, 120.0, 180.0, 300.0, 670.0, 710.0, 900.0],
        );
    }
    let spot = (150 * w + 200) as usize;
    let seen = during
        .iter()
        .find(|s| close(s.px[spot], NEWS.swap_bytes() >> 8, 12))
        .map(|s| ms(s));
    println!("the change of the quick app at 420 ms shows after {seen:.0?} ms");
    assert!(seen.is_some_and(|at| at < 550.0), "the tile was frozen");
    // Neither app may vanish for a frame once both have landed.
    let bare = |s: &Shot, x: i32| {
        (60..280).step_by(20).all(|y| {
            let at = (y * w + x) as usize;
            close(s.px[at], pair.wallpaper[at], 4)
        })
    };
    let gone = during
        .iter()
        .filter(|s| ms(s) > 250.0 && (bare(s, 40) || bare(s, 440)))
        .count();
    assert_eq!(gone, 0, "the wallpaper flashed");
}

/// The left app is done, but still in the overlay, when the next command comes.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn a_quick_app_stays_in_every_picture_when_the_next_command_comes() {
    let (w, h) = SIZE;
    let halves = [(0, 380), (400, 380)];
    let next = [
        ("both get another size", [(0, 500), (520, 260)], false),
        ("it rests", [(0, 380), (400, 300)], true),
        ("it moves", [(20, 380), (420, 360)], false),
        ("its edge moves", [(0, 440), (460, 320)], true),
    ];
    let mut bad = Vec::new();
    for (name, places, divider) in next {
        let mut pair = Pair::new([(0, 500), (520, 260)]);
        let camera = Camera::roll(pair.area);
        std::thread::sleep(Duration::from_millis(80));
        let start = Instant::now();
        pair.goes_to(halves, false);
        pair.run_until(start, 40);
        pair.paints(0);
        pair.run_until(start, 420);
        let begins = start.elapsed();
        assert!(pair.scene.is_visible(), "the neighbor holds the overlay");
        pair.goes_to(places, divider);
        pair.run_until(start, 480);
        if places[0].1 != halves[0].1 {
            pair.paints(0);
        }
        pair.run_until(start, 700);
        pair.paints(1);
        pair.run_until(start, 1100);
        let shots = camera.cut();
        let ms = |s: &Shot| s.at.saturating_duration_since(start).as_secs_f64() * 1e3;
        // Each page has a bar of the same width at its left edge.
        let bar = |s: &Shot| {
            let is_bar = |px: &&u32| close(**px, SIDEBAR.swap_bytes() >> 8, 4);
            s.px.iter().filter(is_bar).count()
        };
        let seen: Vec<_> = shots.iter().map(|s| (ms(s), bar(s))).collect();
        let usual = seen.iter().filter(|s| s.0 > 300.0 && s.0 < 410.0);
        let usual = usual.map(|s| s.1).max().unwrap();
        let least = (0..seen.len()).min_by_key(|&i| (seen[i].0 < 300.0, seen[i].1));
        let least = least.unwrap();
        let (at, amount) = seen[least];
        let after = at - begins.as_secs_f64() * 1e3;
        println!("{name}: at least {amount} of {usual}, {after:.0} ms after the command");
        if amount * 10 < usual * 9 {
            bad.push(name);
            if let Some(dir) = std::env::var_os("MOTIONWM_FILM_DIR") {
                film(
                    &std::path::Path::new(&dir).join(format!("quick-{name}.ppm")),
                    (w as usize, h as usize),
                    &shots.iter().map(|s| (ms(s), &s.px)).collect::<Vec<_>>(),
                    &[at - 30.0, at, at + 20.0, at + 40.0],
                );
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}
