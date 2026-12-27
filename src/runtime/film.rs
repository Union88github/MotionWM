//! Films a whole session on a small part of a real display: the engine, its overlay and real
//! windows, only without shortcuts.

use super::test_session::*;
use super::*;
use crate::config::Easing;
use crate::layout::{Direction, ResizeAxis};
use crate::model::LayoutMode;
use crate::render::compositor::scene::film::{Camera, film_display};
use crate::render::d3d11::D3d11Context;
use std::sync::mpsc::SyncSender;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, ID3D11Texture2D};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice3, IDCompositionDesktopDevice, IDCompositionTarget,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{CURSORINFO, GetCursorInfo, IDC_SIZEWE, LoadCursorW};

const LEFT: u32 = 0x5c4d46;
const RIGHT: u32 = 0x3a5a48;
const FLOAT: u32 = 0xd04040;
const NEW: u32 = 0x40a0c0;
/// The border of a page, its round corners, and the blend next to them.
const EDGE: i32 = 14;

struct Stage {
    session: LiveSession,
    tick: SyncSender<()>,
    ticks: Receiver<()>,
    area: Rect,
    /// The display where apps open their windows.
    home: Rect,
    /// Lies below all others, so nothing of the user's windows gets into the film.
    _desktop: App,
}

impl Stage {
    fn new() -> Self {
        Self::of(MotionConfig::default(), &[Rect::new(0, 0, 900, 560)], 0)
    }

    /// One with several displays next to each other. Apps open on the first one. A bar takes
    /// so many pixels on every side of them.
    fn of(mut config: MotionConfig, places: &[Rect], bar: i32) -> Self {
        let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        config.motion.compositor_slides = true;
        config.motion.window_easing = Easing::Hyprland;
        config.motion.workspace_easing = Easing::Hyprland;
        let display = film_display();
        let work = display.work_rect;
        let (x, y) = (work.x + 60, work.y + 80);
        let areas = places
            .iter()
            .map(|r| Rect::new(x + r.x, y + r.y, r.width, r.height));
        let areas: Vec<_> = areas.collect();
        let displays = areas.iter().map(|&area| {
            let mut display = display.clone();
            (display.work_rect, display.monitor_rect) = (area.inset(bar), area);
            display
        });
        let end = |end: fn(Rect) -> i32| areas.iter().map(|&r| end(r)).max().unwrap();
        let area = Rect::from_ltrb(x, y, end(Rect::right), end(Rect::bottom));
        let home = areas[0].inset(bar);
        let (tick, ticks) = std::sync::mpsc::sync_channel(1);
        let session = bare(displays.collect(), config, rules("tile"));
        let desktop = App::backdrop(area);
        desktop.paint(0x20_2020);
        desktop.show();
        desktop.come_to_front();
        Self {
            session,
            tick,
            ticks,
            area,
            home,
            _desktop: desktop,
        }
    }

    /// The loop of a real session.
    fn run_for(&mut self, ms: u64) {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_millis(ms) {
            self.turn();
        }
    }

    fn turn(&mut self) {
        pump_win32_messages();
        let session = &mut self.session;
        let now = session.now();
        let _ = self.tick.try_send(());
        session.controller.show_late_windows(now);
        session.render(&self.ticks);
        session.settle(None, false, now, || Ok(()));
        session.poll_openings(now);
        session.run_overview(now);
        thread::sleep(Duration::from_millis(3));
    }

    /// Where apps want their windows.
    fn place(&self) -> Rect {
        Rect::new(self.home.x + 200, self.home.y + 100, 420, 300)
    }

    /// Opens a window in a color, `0xRRGGBB`.
    fn open(&mut self, color: u32) -> App {
        self.takes(App::normal(self.place()), color)
    }

    fn takes(&mut self, app: App, color: u32) -> App {
        app.paint(color.swap_bytes() >> 8);
        // Apps make their windows some time before they show them.
        let now = self.session.now();
        self.session.window_created(app.id(), now);
        self.run_for(50);
        app.come_to_front();
        self.session.opens(&app);
        app
    }

    /// With `MOTIONWM_FILM_KEYS`, commands come from the keyboard, so many milliseconds after
    /// their first key. Without it, they come from a bar.
    fn does(&mut self, command: ManagerCommand) {
        let ahead = std::env::var("MOTIONWM_FILM_KEYS").ok();
        if let Some(ms) = ahead.and_then(|ms| ms.parse().ok()) {
            self.presses_command_key();
            self.run_for(ms);
        }
        self.does_now(command);
    }

    fn does_now(&mut self, command: ManagerCommand) {
        let now = self.session.now();
        self.session.execute_and_animate(command, now);
    }

    fn presses_command_key(&mut self) {
        let now = self.session.now();
        let session = &mut self.session;
        warm_visible_cache(
            session.controller.model(),
            &session.windows.hwnd_by_win,
            &mut session.renderer,
            now,
            Occasion::CommandAhead,
        );
        session.get_ready(now);
    }

    /// Films what comes after `action`, and returns the pictures with their times.
    fn film(&mut self, ms: u64, action: impl FnOnce(&mut Self)) -> Vec<(f64, Vec<u32>)> {
        let camera = Camera::roll(self.area);
        self.run_for(60);
        let start = Instant::now();
        action(self);
        self.run_for(ms);
        let shots = camera.cut().into_iter();
        let late = |at: Instant| at.saturating_duration_since(start).as_secs_f64() * 1000.0;
        shots.map(|s| (late(s.at), s.px)).collect()
    }
}

/// Looks at all of them, on several cores. A film has hundreds of pictures.
fn each<'a, T: Sync, R: Send>(items: &'a [T], look: impl Fn(&'a T) -> R + Sync) -> Vec<R> {
    let share = items.len().div_ceil(6).max(1);
    thread::scope(|scope| {
        let look = &look;
        let shares = items.chunks(share);
        let parts: Vec<_> = shares
            .map(|share| scope.spawn(move || share.iter().map(look).collect::<Vec<_>>()))
            .collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    })
}

/// Whether it has this color, also in the shadow of the next window.
fn is_color(px: u32, color: u32) -> bool {
    if px & 0xff_ffff == color {
        return true;
    }
    let part = |c: u32, i: u32| f64::from(c >> (8 * i) & 255);
    let sum = |c: u32| (0..3).map(|i| part(c, i)).sum::<f64>();
    let light = (sum(px) / sum(color)).clamp(0.75, 1.0);
    (0..3).all(|i| (part(px, i) - part(color, i) * light).abs() <= 3.0)
}

/// How much of a color each picture shows.
fn amounts(shots: &[(f64, Vec<u32>)], color: u32) -> Vec<(f64, usize)> {
    let count = |px: &[u32]| px.iter().filter(|&&p| is_color(p, color)).count();
    each(shots, |(at, px)| (*at, count(px)))
}

/// Every line of a picture crosses one of so many pixels in a row.
const APART: i32 = 4;

/// How many pixels within a page do not have its color, among those that are looked at.
fn holes(px: &[u32], area: Rect, color: u32) -> usize {
    let is_page = |x: i32, y: i32| is_color(px[(y * area.width + x) as usize], color);
    let inside = |ends: Option<(i32, i32)>| {
        let (first, last) = ends.unwrap_or_default();
        first + EDGE..last - EDGE
    };
    let across = inside(columns(px, area, color));
    let down = inside(rows(px, area, color));
    let looked_at = |y: i32| across.clone().filter(move |x| (x + y) % APART == 0);
    let pixels = down.flat_map(|y| looked_at(y).map(move |x| (x, y)));
    pixels.filter(|&(x, y)| !is_page(x, y)).count()
}

/// Writes a picture that people can look at, if they ask for it.
fn save(name: &str, px: &[u32], area: Rect) {
    let Some(dir) = std::env::var_os("MOTIONWM_FILM_DIR") else {
        return;
    };
    let mut out = format!("P6\n{} {}\n255\n", area.width, area.height).into_bytes();
    let bytes = |p: &u32| [(p >> 16) as u8, (p >> 8) as u8, *p as u8];
    out.extend(px.iter().flat_map(bytes));
    std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), out).unwrap();
}

/// The frozen picture of a window has its border and its round corners. They must not show up
/// in the middle of the page once that has grown, also if there is no other picture.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about seven seconds"]
fn a_growing_page_has_no_line_where_its_window_ended() {
    let mut stage = Stage::new();
    let first = stage.open(LEFT);
    stage.run_for(700);
    let second = stage.open(RIGHT);
    stage.run_for(700);
    let third = stage.open(FLOAT);
    stage.run_for(900);
    let area = stage.area;
    let toggle = ManagerCommand::ToggleFloating;
    let mut bad: Vec<(String, Vec<u32>)> = Vec::new();
    let mut look = |name: &str, shots: Vec<(f64, Vec<u32>)>, color: u32| {
        let begun = Instant::now();
        let holes = each(&shots, |s| holes(&s.1, area, color));
        println!(
            "{name}: {} pictures, looked for {:?}",
            shots.len(),
            begun.elapsed()
        );
        for (i, &n) in holes.iter().enumerate().filter(|&(_, &n)| n > 0) {
            println!("BAD {name}: {n} after {:.0} ms", shots[i].0);
            for (at, px) in &shots[i.saturating_sub(1)..(i + 2).min(shots.len())] {
                bad.push((format!("{name}-{at:.0}"), px.clone()));
            }
        }
    };
    let floats = stage.film(700, |s| s.does(toggle));
    look("it floats", floats, FLOAT);
    let higher = stage.film(700, |s| s.does(toggle));
    look("it gets higher", higher, FLOAT);
    let close = |app: App, stage: &mut Stage| {
        let hwnd = app.id();
        app.leaves_at_once();
        drop(app);
        let now = stage.session.now();
        stage.session.unmanage_window(hwnd, false, now);
    };
    let wider = stage.film(700, |s| close(third, s));
    look("it gets wider", wider, RIGHT);
    let widest = stage.film(700, |s| close(second, s));
    look("the other one gets wider", widest, LEFT);
    drop(first);
    for (name, px) in &bad {
        save(name, px, area);
    }
    assert!(bad.is_empty());
}

/// The first and the last of `across` lines that show a page.
fn ends(across: i32, along: i32, is_page: impl Fn(i32, i32) -> bool) -> Option<(i32, i32)> {
    // The wallpaper can have a few pixels of the same color.
    let shows = |&line: &i32| {
        let pixels = (0..along).step_by(APART as usize);
        pixels.filter(|&at| is_page(line, at)).count() > 15
    };
    let first = (0..across).find(shows)?;
    Some((first, (0..across).rfind(shows)?))
}

/// The first and the last column of a page.
fn columns(px: &[u32], area: Rect, color: u32) -> Option<(i32, i32)> {
    let is_page = |x: i32, y: i32| is_color(px[(y * area.width + x) as usize], color);
    ends(area.width, area.height, is_page)
}

/// The first and the last row of a page.
fn rows(px: &[u32], area: Rect, color: u32) -> Option<(i32, i32)> {
    let is_page = |y: i32, x: i32| is_color(px[(y * area.width + x) as usize], color);
    ends(area.height, area.width, is_page)
}

/// Checks that an edge of a page goes its way without a jump and without turning around.
/// Returns what is wrong.
fn check_way(name: &str, edge: &[(f64, Option<i32>)]) -> Vec<String> {
    let mut bad = Vec::new();
    let seen: Vec<(f64, i32)> = edge.iter().filter_map(|&(at, e)| Some((at, e?))).collect();
    if seen.len() < edge.len() {
        bad.push(format!("{name}: missing {} times", edge.len() - seen.len()));
    }
    let (from, to) = (seen[0].1, seen[seen.len() - 1].1);
    let way = (to - from).abs();
    let moving = seen.iter().filter(|s| s.1 != from && s.1 != to).count();
    let first = seen.iter().find(|s| s.1 != from).map_or(0.0, |s| s.0);
    let last = seen.iter().rfind(|s| s.1 != to).map_or(0.0, |s| s.0);
    println!(
        "{name}: {from} to {to}, {moving} pictures on the way from {first:.0} to {last:.0} ms"
    );
    if way < 20 || moving < 3 {
        bad.push(format!("{name}: jumped from {from} to {to}"));
    }
    for pair in seen.windows(2) {
        let step = (pair[1].1 - pair[0].1) * (to - from).signum();
        if step < -1 || step * 100 > way * 60 {
            bad.push(format!("{name}: {} px at {:.0} ms", step, pair[1].0));
        }
    }
    bad
}

/// Other room on a display, other gaps, and the end of a pause: windows move there, they do
/// not jump.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about eight seconds"]
fn windows_glide_when_their_room_changes() {
    let mut stage = Stage::new();
    let area = stage.area;
    let bar = 70;
    let below_bar = Rect::new(area.x, area.y + bar, area.width, area.height - bar);
    let with_room = |stage: &Stage, room: Rect| {
        let mut displays = stage.session.desktop.displays.clone();
        displays[0].work_rect = room;
        displays[0].usable_rect_from_work_area = room;
        displays
    };
    let left = stage.open(LEFT);
    stage.run_for(700);
    let right = stage.open(RIGHT);
    stage.run_for(900);
    let mut bad = Vec::new();
    let mut look = |name: &str, shots: &[(f64, Vec<u32>)], room: Rect| {
        // The bar itself covers the rest.
        let above = ((room.y - area.y) * area.width) as usize;
        let cut = |(at, px): &(f64, Vec<u32>)| (*at, px[above..].to_vec());
        let shots: Vec<_> = shots.iter().map(cut).collect();
        let area = Rect::new(0, 0, room.width, room.height);
        for (color, side) in [(LEFT, "left"), (RIGHT, "right")] {
            let top = |px: &[u32]| rows(px, area, color).map(|r| r.0);
            let edge = each(&shots, |(at, px)| (*at, top(px)));
            let name = format!("{name}, {side}");
            let wrong = check_way(&name, &edge);
            for (at, px) in shots.iter().filter(|_| !wrong.is_empty()) {
                save(&format!("{name}-{at:.0}"), px, area);
            }
            bad.extend(wrong);
            let holes = each(&shots, |s| holes(&s.1, area, color));
            if let Some(i) = holes.iter().position(|&n| n > 0) {
                bad.push(format!("{name}: a hole at {:.0} ms", shots[i].0));
                save(&format!("{name}-hole"), &shots[i].1, area);
            }
        }
    };
    for round in 0..2 {
        for (name, room) in [("a bar comes", below_bar), ("a bar leaves", area)] {
            let displays = with_room(&stage, room);
            let shots = stage.film(700, |s| {
                let now = s.session.now();
                s.session.follow_displays(displays, now);
            });
            look(&format!("{name} {round}"), &shots, room);
        }
    }
    let gaps = |stage: &mut Stage, outer| {
        let mut config = (*stage.session.config).clone();
        config.gaps.outer_logical_px = outer;
        let displays = stage.session.desktop.displays.clone();
        let mut model = stage.session.controller.model().clone();
        stage.session.config = Arc::new(config);
        model.configure_profiles(&stage.session.config, false);
        assert_eq!(displays.len(), model.monitor_count());
        let now = stage.session.now();
        stage.session.install(model, now, false).unwrap();
    };
    let shots = stage.film(700, |s| gaps(s, 60));
    look("larger gaps", &shots, area);
    let shots = stage.film(700, |s| gaps(s, 8));
    look("smaller gaps", &shots, area);
    stage.does(ManagerCommand::TogglePause);
    stage.run_for(100);
    for (app, x) in [(&left, 30), (&right, 470)] {
        let at = Rect::new(area.x + x, area.y + 180, 400, 300);
        app.move_to(at);
    }
    stage.run_for(300);
    let shots = stage.film(700, |s| s.does(ManagerCommand::TogglePause));
    look("after a pause", &shots, area);
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The first thing that a new user sees.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about three seconds"]
fn windows_glide_into_their_tiles_when_a_session_starts() {
    let mut stage = Stage::new();
    let area = stage.area;
    let place = |x, y| Rect::new(area.x + x, area.y + y, 420, 300);
    let apps = [(LEFT, place(40, 200)), (RIGHT, place(300, 60))].map(|(color, at)| {
        let app = App::normal(at);
        app.paint(color.swap_bytes() >> 8);
        app.show();
        app.come_to_front();
        app
    });
    stage.run_for(700);
    let session = &mut stage.session;
    let (windows, routed) = discover_windows(&mut session.controller, &session.rules, 0);
    assert_eq!((windows.by_hwnd.len(), routed.len()), (apps.len(), 0));
    session.windows = windows;
    let mut model = session.controller.model().clone();
    model.refresh_layouts();
    let shots = stage.film(700, |s| s.session.begin(model, false).unwrap());
    let mut bad = Vec::new();
    for (color, side) in [(LEFT, "left"), (RIGHT, "right")] {
        let bottom = |px: &[u32]| rows(px, area, color).map(|e| e.1);
        let way = each(&shots, |(ms, px)| (*ms, bottom(px)));
        bad.extend(check_way(&format!("{side}, lower edge"), &way));
        // One lies partly behind the other one at first. Its new part has its color as well.
        let sizes = amounts(&shots, color).into_iter();
        let way: Vec<_> = sizes.map(|(ms, n)| (ms, Some(n as i32 / 1000))).collect();
        bad.extend(check_way(&format!("{side}, size of the page"), &way));
    }
    for (at, px) in shots.iter().filter(|_| !bad.is_empty()) {
        save(&format!("start-{at:03.0}"), px, area);
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A tile that comes or goes behind a video moves its neighbors, and nobody may see that.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about six seconds"]
fn tiles_do_not_show_up_above_a_video() {
    let mut stage = Stage::new();
    let first = stage.open(LEFT);
    stage.run_for(700);
    let second = stage.open(RIGHT);
    stage.run_for(700);
    let video = stage.open(FLOAT);
    stage.run_for(900);
    let area = stage.area;
    let whole = (area.width * area.height) as usize;
    video.bare_at(area);
    video.come_to_front();
    let window = stage.session.windows.by_hwnd[&video.id()].window_id;
    let full = |active| ManagerCommand::SetNativeFullscreen { window, active };
    stage.does(full(true));
    // The user works on the other display.
    let other = stage.session.windows.by_hwnd[&first.id()].window_id;
    stage
        .session
        .controller
        .model_mut()
        .focus_window(other)
        .unwrap();
    stage.run_for(500);
    let mut bad = Vec::new();
    let mut look = |name: &str, shots: Vec<(f64, Vec<u32>)>| {
        let seen = amounts(&shots, FLOAT);
        let low = seen.iter().map(|s| s.1).min().unwrap();
        println!("{name}: {} pictures, {low} of {whole}", shots.len());
        if let Some(i) = seen.iter().position(|s| s.1 < whole * 99 / 100) {
            save(&format!("{name}-{:.0}", seen[i].0), &shots[i].1, area);
            bad.push(format!("{name}: covered at {:.0} ms", seen[i].0));
        }
    };
    let shots = stage.film(600, |s| {
        let hwnd = second.id();
        second.leaves_at_once();
        drop(second);
        let now = s.session.now();
        s.session.unmanage_window(hwnd, false, now);
    });
    look("a tile closes", shots);
    let mut displays = stage.session.desktop.displays.clone();
    displays[0].work_rect.height -= 80;
    let shots = stage.film(600, |s| {
        let now = s.session.now();
        s.session.follow_displays(displays, now);
    });
    look("a bar comes", shots);
    drop((first, video));
    assert!(bad.is_empty(), "{bad:?}");
}

/// Windows raises a window that gets the keyboard. A floating one is always on top, so it could
/// lie above the overlay, at its place, while the overlay still shows it on its way.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about seven seconds"]
fn a_floating_window_slides_in_with_its_workspace() {
    let mut stage = Stage::new();
    let tile = stage.open(LEFT);
    stage.run_for(700);
    let float = stage.open(FLOAT);
    stage.run_for(700);
    stage.does(ManagerCommand::ToggleFloating);
    stage.run_for(900);
    let switch = |workspace| ManagerCommand::SwitchWorkspace {
        monitor: None,
        workspace,
    };
    stage.does(switch(2));
    stage.run_for(700);
    let other = stage.open(NEW);
    stage.run_for(900);
    let area = stage.area;
    let mut bad = Vec::new();
    for round in 0..4 {
        let shots = stage.film(600, |s| s.does(switch(1)));
        // Both workspaces move as one picture.
        let ways = each(&shots, |(at, px)| {
            (*at, px, columns(px, area, FLOAT), columns(px, area, NEW))
        });
        let end = ways.last().unwrap().2.unwrap();
        let (start, _) = ways[0].3.unwrap();
        let both = ways.iter().filter(|way| way.2.is_some() && way.3.is_some());
        assert!(both.count() > 2, "they moved too fast");
        for (at, px, float, new) in &ways {
            let Some(((left, right), (gone, _))) = float.zip(*new) else {
                continue;
            };
            let apart = right - gone - (end.1 - area.width - start);
            if apart.abs() > 9 || right - left > end.1 - end.0 + 2 {
                println!("{at:6.1} ms: the floating window is {apart} px off");
                save(&format!("slide-{round}-{at:.0}"), px, area);
                bad.push(*at);
            }
        }
        println!("{} pictures", ways.len());
        stage.does(switch(2));
        stage.run_for(700);
    }
    drop((tile, float, other));
    assert!(bad.is_empty(), "{bad:?}");
}

/// Nothing may cover it at any time: no click, no motion, and no window that comes or goes.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn nothing_ever_covers_a_floating_window() {
    let mut stage = Stage::new();
    let left = stage.open(LEFT);
    stage.run_for(700);
    let right = stage.open(RIGHT);
    stage.run_for(700);
    let float = stage.open(FLOAT);
    stage.run_for(900);
    let area = stage.area;
    let mut bad = Vec::new();
    let mut look = |name: &str, shots: Vec<(f64, Vec<u32>)>, least: Option<usize>| {
        let seen = amounts(&shots, FLOAT);
        let [low, high] = [
            seen.iter().min_by_key(|s| s.1),
            seen.iter().max_by_key(|s| s.1),
        ];
        let (low, high) = (low.unwrap(), high.unwrap());
        println!("{name}: {} pictures, {low:?} to {high:?}", shots.len());
        let least = least.unwrap_or(high.1 * 99 / 100).max(1);
        let covered: Vec<_> = seen.iter().filter(|s| s.1 < least).map(|s| s.0).collect();
        if let (Some(first), Some(last)) = (covered.first(), covered.last()) {
            let shown = shots.iter().find(|s| s.0 == *first).unwrap();
            save(&format!("{name}-{first:.0}"), &shown.1, area);
            let count = covered.len();
            bad.push(format!(
                "{name}: {count} times from {first:.0} to {last:.0} ms"
            ));
        }
        high.1
    };
    let toggle = ManagerCommand::ToggleFloating;
    let shots = stage.film(700, |s| s.does(toggle));
    look("the tile starts to float", shots, Some(1));
    let click = |app: &App, stage: &mut Stage| {
        app.raise();
        let now_ms = stage.session.now() / 1_000_000;
        stage.session.check_floats(now_ms);
    };
    let shots = stage.film(300, |s| click(&left, s));
    let whole = look("a click on the left tile", shots, None);
    let shots = stage.film(300, |s| click(&right, s));
    look("a click on the right tile", shots, Some(whole * 99 / 100));
    let id = |stage: &Stage, app: &App| stage.session.windows.by_hwnd[&app.id()].window_id;
    let window = id(&stage, &right);
    stage.does(ManagerCommand::FocusWindow { window });
    stage.run_for(300);
    let swap = |direction| ManagerCommand::SwapDirection { direction };
    for direction in [Direction::Left, Direction::Right] {
        let shots = stage.film(600, |s| s.does(swap(direction)));
        look("two tiles change places", shots, Some(whole * 99 / 100));
    }
    let wider = ManagerCommand::Resize {
        axis: ResizeAxis::Width,
        delta_percent: 20,
    };
    let shots = stage.film(600, |s| s.does(wider));
    look("a tile gets wider", shots, Some(whole * 99 / 100));
    let mut new = None;
    let shots = stage.film(700, |s| new = Some(s.open(NEW)));
    look("a window opens", shots, Some(whole * 99 / 100));
    let shots = stage.film(700, |s| {
        let new = new.take().unwrap();
        let hwnd = new.id();
        drop(new);
        let now = s.session.now();
        s.session.unmanage_window(hwnd, false, now);
    });
    look("a window closes", shots, Some(whole * 99 / 100));
    let window = id(&stage, &float);
    stage.does(ManagerCommand::FocusWindow { window });
    stage.run_for(300);
    for _ in 0..2 {
        let shots = stage.film(700, |s| s.does(toggle));
        look("it becomes a tile, or floats again", shots, Some(1));
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// How far a hand has moved the mouse: it pulls to one side, rests, and goes back too far.
fn hand(ms: f64, first: f64, back: f64) -> f64 {
    let pull = |from: f64, length: f64| {
        let t = ((ms - from) / length).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    pull(0.0, 450.0) * first - pull(600.0, 500.0) * back
}

/// When the hand lets go.
const LET_GO_MS: f64 = 1200.0;

/// How far the close button of a tile is from the right edge of its page. Windows draws it
/// right beside that.
fn button_off(px: &[u32], area: Rect, (first, last): (i32, i32)) -> i32 {
    const BUTTON: u32 = 0xda_dada;
    const ROW: i32 = 30;
    let is_button = |x: &i32| is_color(px[(ROW * area.width + x) as usize], BUTTON);
    let end = (first..=last).rev().find(is_button);
    end.map_or(i32::MAX, |x| last - x)
}

/// Checks that the line between two tiles stays close to the mouse and moves as evenly as that
/// does, with both tiles right beside it, each in one piece. The line was at `start` before.
/// Returns what is wrong.
fn check_drag(
    name: &str,
    shots: &[(f64, Vec<u32>)],
    (area, start): (Rect, i32),
    let_go_ms: f64,
    hand: impl Fn(f64) -> f64,
) -> Vec<String> {
    let mut bad = Vec::new();
    let mut line = Vec::new();
    let seen = each(shots, |(_, px)| {
        [LEFT, RIGHT].map(|color| {
            let columns = columns(px, area, color);
            let button = columns.map_or(0, |columns| button_off(px, area, columns));
            (columns, holes(px, area, color), button)
        })
    });
    for ((at, px), [a, b]) in shots.iter().zip(seen) {
        let (holes, button) = (a.1 + b.1, a.2.max(b.2));
        let (Some(a), Some(b)) = (a.0, b.0) else {
            bad.push(format!("{name}: a tile is missing at {at:.0} ms"));
            save(&format!("{name}-{at:.0}"), px, area);
            continue;
        };
        line.push((*at, f64::from(a.1 + area.x - start + 1)));
        let gap = b.0 - a.1;
        if !(8..=24).contains(&gap) || holes > 0 || button > 4 {
            bad.push(format!(
                "{name}: gap {gap}, {holes} holes, a button {button} px off at {at:.0} ms"
            ));
            save(&format!("{name}-{at:.0}"), px, area);
        }
    }
    // How long after the mouse the line is at the same place, and how far off it is then.
    let off = |late: f64| {
        let on_the_way = line.iter().filter(|(at, _)| *at < let_go_ms);
        let miss = on_the_way.map(|(at, x)| (x - hand(at - late)).powi(2));
        let misses: Vec<_> = miss.collect();
        (misses.iter().sum::<f64>() / misses.len() as f64).sqrt()
    };
    let late = (0..150).map(f64::from);
    let late = late.min_by(|a, b| off(*a).total_cmp(&off(*b))).unwrap();
    let (_, end) = line[line.len() - 1];
    println!(
        "{name}: {} pictures, {late:.0} ms behind the mouse, {:.1} px off then, ends at {end} of {:.0}",
        line.len(),
        off(late),
        hand(let_go_ms)
    );
    if late > 60.0 || off(late) > 6.0 || (end - hand(let_go_ms)).abs() > 2.0 {
        bad.push(format!("{name}: does not follow"));
    }
    if std::env::var_os("MOTIONWM_FILM_LINE").is_some() {
        for (at, x) in &line {
            println!("{at:.1} {x} {:.1}", hand(*at));
        }
    }
    bad
}

/// However long the apps take, the tiles follow the mouse.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn the_neighbors_follow_an_edge_that_the_mouse_drags() {
    let mut stage = Stage::new();
    let left = stage.open(LEFT);
    stage.run_for(700);
    let right = stage.open(RIGHT);
    stage.run_for(1200);
    let area = stage.area;
    let mut bad = Vec::new();
    for round in 0..4 {
        let (first, back) = if round % 2 == 0 {
            (220.0, 400.0)
        } else {
            (400.0, 220.0)
        };
        let hand = |ms: f64| hand(ms, first, back);
        let window = stage.session.windows.by_hwnd[&left.id()].window_id;
        let from = (left.rect().right(), area.y + 200);
        let shots = stage.film(700, |s| {
            let sides = [Some(Direction::Right), None];
            let hwnd = left.id();
            assert!(s.session.begin_edge_drag(window, hwnd, sides, from));
            let begun = Instant::now();
            let mut is_down = true;
            while is_down {
                let ms = begun.elapsed().as_secs_f64() * 1000.0;
                is_down = ms < LET_GO_MS;
                let at = (from.0 + hand(ms) as i32, from.1);
                s.session.follow_edge(Some(edges::Mouse { at, is_down }));
                s.turn();
            }
        });
        let name = format!("round {round}");
        bad.extend(check_drag(&name, &shots, (area, from.0), LET_GO_MS, hand));
    }
    drop(right);
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Windows get other sizes all the time then, and each differs a little from the last one.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn a_slow_drag_leaves_no_line_in_the_tiles() {
    let mut stage = Stage::new();
    let left = stage.open(LEFT);
    stage.run_for(700);
    let right = stage.open(RIGHT);
    stage.run_for(1200);
    let area = stage.area;
    let mut bad = Vec::new();
    // Pixels in a second and a half.
    for (round, far) in [12.0, -12.0, 40.0, -40.0, 90.0, -90.0]
        .into_iter()
        .enumerate()
    {
        let window = stage.session.windows.by_hwnd[&left.id()].window_id;
        let from = (left.rect().right(), area.y + 200);
        let shots = stage.film(500, |s| {
            let sides = [Some(Direction::Right), None];
            assert!(s.session.begin_edge_drag(window, left.id(), sides, from));
            let begun = Instant::now();
            let mut is_down = true;
            while is_down {
                let part = begun.elapsed().as_secs_f64() / 1.5;
                is_down = part < 1.0;
                let at = (from.0 + (part.min(1.0) * far) as i32, from.1);
                s.session.follow_edge(Some(edges::Mouse { at, is_down }));
                s.turn();
            }
        });
        let seen = each(&shots, |(_, px)| {
            [LEFT, RIGHT].map(|color| holes(px, area, color))
        });
        println!("round {round}: {} pictures", shots.len());
        for ((at, px), n) in shots.iter().zip(seen).filter(|s| s.1 != [0; 2]) {
            bad.push(format!("round {round}: {n:?} holes at {at:.0} ms"));
            save(&format!("round {round}-{at:.0}"), px, area);
        }
    }
    drop(right);
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The mouse can go across first and down later. All three tiles stay whole and next to each
/// other, in every layout that has such a corner.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn a_corner_that_the_mouse_drags_takes_all_neighbors_along() {
    let mut stage = Stage::new();
    let apps = [LEFT, RIGHT, FLOAT].map(|color| {
        let app = stage.open(color);
        stage.run_for(700);
        app
    });
    let area = stage.area;
    let mut bad = Vec::new();
    for mode in [LayoutMode::Dwindle, LayoutMode::VerticalStack] {
        stage.does(ManagerCommand::Layout(Some(mode)));
        stage.run_for(900);
        for (across, down) in [(-160.0, 110.0), (160.0, -110.0)] {
            let hand = |ms: f64| {
                let x = hand(ms, across, across / 2.0);
                (x, hand(ms - 250.0, down, down / 2.0))
            };
            let hwnd = apps[1].id();
            let window = stage.session.windows.by_hwnd[&hwnd].window_id;
            let corner = apps[1].rect();
            let from = (corner.x, corner.bottom());
            let title = apps[2].title_px();
            let shots = stage.film(700, |s| {
                let sides = [Some(Direction::Left), Some(Direction::Down)];
                assert!(s.session.begin_edge_drag(window, hwnd, sides, from));
                let begun = Instant::now();
                let mut is_down = true;
                while is_down {
                    let ms = begun.elapsed().as_secs_f64() * 1000.0;
                    is_down = ms < LET_GO_MS;
                    let (x, y) = hand(ms.min(LET_GO_MS));
                    let at = (from.0 + x as i32, from.1 + y as i32);
                    s.session.follow_edge(Some(edges::Mouse { at, is_down }));
                    s.turn();
                }
            });
            let seen = each(&shots, |(_, px)| {
                [LEFT, RIGHT, FLOAT].map(|color| {
                    let across = columns(px, area, color)?;
                    Some((across, rows(px, area, color)?, holes(px, area, color)))
                })
            });
            let name = format!("{mode:?} {across}");
            let mut end = (0, 0);
            for ((at, px), seen) in shots.iter().zip(seen) {
                let [Some(main), Some(upper), Some(lower)] = seen else {
                    bad.push(format!("{name}: a tile is missing at {at:.0} ms"));
                    save(&format!("{name}-{at:.0}"), px, area);
                    continue;
                };
                let gaps = [
                    upper.0.0 - main.0.1,
                    lower.0.0 - main.0.1,
                    lower.1.0 - upper.1.1 - title,
                ];
                let holes = main.2 + upper.2 + lower.2;
                if gaps.iter().any(|gap| !(8..=24).contains(gap)) || holes > 0 {
                    bad.push(format!(
                        "{name}: gaps {gaps:?}, {holes} holes at {at:.0} ms"
                    ));
                    save(&format!("{name}-{at:.0}"), px, area);
                }
                end = (upper.0.0 + area.x - from.0, upper.1.1 + area.y - from.1);
            }
            let goal = hand(LET_GO_MS);
            println!(
                "{name}: {} pictures, ends at {end:?} of {goal:?}",
                shots.len()
            );
            if (f64::from(end.0) - goal.0).abs() > 3.0 || (f64::from(end.1) - goal.1).abs() > 3.0 {
                bad.push(format!("{name}: ends at {end:?} instead of {goal:?}"));
            }
        }
    }
    drop(apps);
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Whether the pointer is the one for the left and the right side of a window.
fn has_arrows() -> bool {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetCursorInfo(&mut info).unwrap();
        info.hCursor == LoadCursorW(None, IDC_SIZEWE).unwrap()
    }
}

/// The same from the press on the button to its release, with apps that Windows keeps busy until
/// the session takes over. Somebody has to drag the line between the two windows, twice.
#[test]
#[ignore = "films windows on a Windows 11 x64 desktop while somebody drags one of them"]
fn a_drag_of_windows_becomes_one_of_the_tiles() {
    let mut stage = Stage::new();
    let place = stage.place();
    let left = stage.takes(App::with_thread(place), LEFT);
    stage.run_for(700);
    let right = stage.takes(App::with_thread(place), RIGHT);
    let area = stage.area;
    let (news, sees) = std::sync::mpsc::channel();
    let mut bad = Vec::new();
    for round in 0..2 {
        let line = left.rect().right();
        let begun = Instant::now();
        let hovers = |at: (i32, i32)| (at.0 - line).abs() < 24 && area.y < at.1;
        while !cursor_position().is_some_and(hovers) {
            assert!(begun.elapsed() < Duration::from_secs(20), "nobody drags it");
            stage.run_for(20);
        }
        let mut path: Vec<(f64, i32)> = Vec::new();
        let mut hand_over = Vec::new();
        let mut plain_pointer = Vec::new();
        let mut shots = stage.film(700, |s| {
            let begun = Instant::now();
            let apps = [&left, &right];
            let mut seen = apps.map(|app| (app.follows_mouse(), app.rect()));
            loop {
                let ms = begun.elapsed().as_secs_f64() * 1000.0;
                let mouse = edges::Mouse::now().unwrap();
                if mouse.is_down {
                    path.push((ms, mouse.at.0));
                } else if !path.is_empty() && s.session.edge_drag.is_none() {
                    break;
                }
                assert!(ms < 5_000.0, "nobody drags it");
                // No hook reports windows of the same process.
                for (app, seen) in apps.iter().zip(&mut seen) {
                    let hwnd = app.id();
                    let now = (app.follows_mouse(), app.rect());
                    if now.0 != seen.0 {
                        hand_over.push(ms - path.first().map_or(ms, |p| p.0));
                        news.send(if now.0 {
                            SystemEvent::MoveSizeStart { hwnd }
                        } else {
                            SystemEvent::MoveSizeEnd { hwnd }
                        })
                        .unwrap();
                    }
                    if now.1 != seen.1 {
                        news.send(SystemEvent::LocationChanged { hwnd }).unwrap();
                    }
                    *seen = now;
                }
                let now = s.session.now();
                s.session.system_events(&sees, now);
                s.session.follow_edge(Some(mouse));
                s.turn();
                if mouse.is_down && !path.is_empty() && !has_arrows() {
                    plain_pointer.push(ms);
                }
            }
        });
        // The picture has the pointer too. The row above it looks the same without one.
        let width = area.width as usize;
        let row = (area.height / 2) as usize * width;
        for (_, px) in &mut shots {
            let (above, pointer) = px[row - 40 * width..].split_at_mut(width);
            for line in pointer[..80 * width].chunks_mut(width) {
                line.copy_from_slice(above);
            }
        }
        let (start, from) = path[0];
        let let_go = path[path.len() - 1].0;
        let hand = |ms: f64| {
            let i = path.partition_point(|p| p.0 <= ms).max(1) - 1;
            f64::from(path[i].1 - from)
        };
        let name = format!("drag {round}");
        println!("{name}: pressed at {start:.0} ms, Windows drags from and to {hand_over:.0?} ms");
        if hand_over.len() != 2 || hand_over[1] > 100.0 {
            bad.push(format!("{name}: Windows does not let go"));
        }
        if !plain_pointer.is_empty() {
            bad.push(format!("{name}: a plain pointer at {plain_pointer:.0?} ms"));
        }
        bad.extend(check_drag(&name, &shots, (area, line), let_go, hand));
    }
    drop((left, right));
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The next command can come at any moment, also while the overlay of the last one fades out.
/// The tiles are there in every picture.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about a minute"]
fn no_tile_vanishes_when_the_next_command_comes() {
    let mut stage = Stage::new();
    let left = stage.open(LEFT);
    stage.run_for(700);
    let right = stage.open(RIGHT);
    stage.run_for(1200);
    let area = stage.area;
    let swap = |direction| ManagerCommand::SwapDirection { direction };
    let wider = |delta_percent| ManagerCommand::Resize {
        axis: ResizeAxis::Width,
        delta_percent,
    };
    let rows = [
        ("swap", [swap(Direction::Left), swap(Direction::Right)]),
        ("resize", [wider(12), wider(-12)]),
        ("resize a bit", [wider(12), wider(1)]),
    ];
    let only = std::env::var("MOTIONWM_FILM_ROW").ok();
    let rows = rows
        .into_iter()
        .filter(|r| only.as_deref().is_none_or(|only| r.0 == only));
    let mut bad = Vec::new();
    for (name, [first, second]) in rows {
        let waits = std::env::var("MOTIONWM_FILM_WAITS").unwrap_or("120,400,20".into());
        let waits: Vec<u64> = waits.split(',').map(|n| n.parse().unwrap()).collect();
        for wait in (waits[0]..waits[1]).step_by(waits[2] as usize) {
            let shots = stage.film(420, |s| {
                s.does(first);
                s.run_for(wait);
                s.does(second);
            });
            let pages = |px: &[u32]| {
                let shows = |p: &&u32| is_color(**p, LEFT) || is_color(**p, RIGHT);
                px.iter().step_by(37).filter(shows).count()
            };
            let seen = each(&shots, |s| (pages(&s.1), s));
            let most = seen.iter().map(|s| s.0).max().unwrap();
            let (amount, least) = seen.iter().min_by_key(|s| s.0).unwrap();
            // One tile can lie above the other one for a moment.
            if amount * 100 < most * 45 {
                let at = least.0 - wait as f64;
                let share = amount * 100 / most;
                bad.push(format!("{name} after {wait} ms: {share} % at {at:.0} ms"));
                save(&format!("{name}-{wait}"), &least.1, area);
            }
            if name == "resize a bit" {
                stage.does(wider(-13));
                stage.run_for(300);
            }
        }
    }
    drop((left, right));
    assert!(bad.is_empty(), "{bad:#?}");
}

/// An app whose page is a dark glass, like a terminal with a transparent background. The page
/// is there as long as the second part lives.
fn dark_glass(rect: Rect) -> (App, (IDCompositionDesktopDevice, IDCompositionTarget)) {
    let app = App::see_through(rect);
    let gpu = D3d11Context::new().unwrap();
    let shown = unsafe {
        let dcomp: IDCompositionDesktopDevice =
            DCompositionCreateDevice3(gpu.dxgi_device()).unwrap();
        let target = dcomp
            .CreateTargetForHwnd(HWND(app.id() as *mut _), true)
            .unwrap();
        let (format, alpha) = (DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED);
        let color = dcomp.CreateSurface(1, 1, format, alpha).unwrap();
        let mut at = POINT::default();
        let texture: ID3D11Texture2D = color.BeginDraw(None, &mut at).unwrap();
        let (left, top) = (at.x as u32, at.y as u32);
        let pixel = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + 1,
            bottom: top + 1,
            back: 1,
        };
        let bgra = [0x33u8, 0x20, 0x19, 0xcc];
        gpu.immediate_context().UpdateSubresource(
            &texture,
            0,
            Some(&pixel),
            bgra.as_ptr().cast(),
            4,
            4,
        );
        color.EndDraw().unwrap();
        // Larger than any tile, so the app is never late.
        let (page, scale) = (
            dcomp.CreateVisual().unwrap(),
            dcomp.CreateScaleTransform().unwrap(),
        );
        scale.SetScaleX2(4_000.0).unwrap();
        scale.SetScaleY2(4_000.0).unwrap();
        page.SetContent(&color).unwrap();
        page.SetTransform(&scale).unwrap();
        target.SetRoot(&page).unwrap();
        dcomp.Commit().unwrap();
        (dcomp, target)
    };
    (app, shown)
}

/// Two pictures of such a page look darker if they lie on top of each other, and so do pieces
/// of one that overlap.
#[test]
#[ignore = "shows windows on the screen for seconds"]
fn one_sees_as_much_through_a_window_while_it_changes() {
    const DESK: u32 = 0xe0e0e0;
    let mut stage = Stage::new();
    stage._desktop.paint(DESK);
    let (app, _page) = dark_glass(stage.place());
    let app = stage.takes(app, 0);
    stage.run_for(900);
    let area = stage.area;
    let place = app.rect();
    let (left, top) = (place.x - area.x, place.y - area.y);
    let title = app.title_px();
    // The faint line inside the border and the shadow of a neighbor belong there.
    let rows = top + title + 3..top + place.height - EDGE;
    let parts = |px: u32| [16, 8, 0].map(|shift| (px >> shift & 255) as i32);
    let middle = rows.start.midpoint(rows.end) as usize * area.width as usize;
    let rest = Camera::still(area)[middle + left as usize + 100];
    // Neither the desktop nor the neighbor is blue.
    let is_page = |px: u32| parts(px)[2] > parts(px)[1] + 8;
    assert!(is_page(rest), "{rest:06x}");
    let wrong = |px: &[u32]| {
        let row = &px[middle..][..area.width as usize];
        let end = (left + EDGE..area.width).find(|&x| !is_page(row[x as usize]));
        let differs = |px: u32| (0..3).any(|i| parts(px)[i].abs_diff(parts(rest)[i]) > 8);
        rows.clone()
            .flat_map(|y| (left + EDGE..end.unwrap_or(0) - EDGE).map(move |x| (x, y)))
            .filter(|&(x, y)| differs(px[(y * area.width + x) as usize]))
            .count()
    };
    let mut faults = Vec::new();
    let mut check = |name: &str, shots: &[(f64, Vec<u32>)]| {
        for ((at, px), wrong) in shots.iter().zip(each(shots, |(_, px)| wrong(px))) {
            if wrong > 40 {
                save(&format!("glass {name} {at:.0}"), px, area);
                faults.push(format!("{name} {at:.0} ms: {wrong} pixels"));
            }
        }
    };
    let other = stage.open(RIGHT);
    stage.run_for(1_200);
    for (name, delta_percent) in [("wider", 12), ("narrower", -12), ("again", 12)] {
        let axis = ResizeAxis::Width;
        let resize = ManagerCommand::Resize {
            axis,
            delta_percent,
        };
        check(name, &stage.film(700, |s| s.does(resize)));
        stage.run_for(500);
    }
    let gone = other.id();
    let shots = stage.film(800, |s| {
        drop(other);
        let now = s.session.now();
        s.session.unmanage_window(gone, false, now);
    });
    check("alone", &shots);
    assert!(faults.is_empty(), "{faults:#?}");
}

/// Windows needs a refresh for new tiles. If the key that announces a command goes down first,
/// that is over by then, and the motion begins with one of the next frames. Its first step is
/// the same each time.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about a minute"]
fn motions_begin_sooner_after_the_command_key() {
    let mut stage = Stage::new();
    let switch = |workspace| ManagerCommand::SwitchWorkspace {
        monitor: None,
        workspace,
    };
    let swap = |direction| ManagerCommand::SwapDirection { direction };
    let wider = |delta_percent| ManagerCommand::Resize {
        axis: ResizeAxis::Width,
        delta_percent,
    };
    stage.does(switch(2));
    let new = stage.open(NEW);
    stage.run_for(900);
    stage.does(switch(1));
    stage.run_for(700);
    let left = stage.open(LEFT);
    stage.run_for(700);
    let right = stage.open(RIGHT);
    stage.run_for(1200);
    let area = stage.area;
    let hz = film_display().refresh_hz.unwrap_or(60);
    let refresh_ms = 1000.0 / f64::from(hz);
    // Between the last tile of one workspace and the first one of the next.
    let gap = area.right() - right.rect().right() + left.rect().x - area.x;
    let is_whole = |name: &str, px: &[u32]| {
        if name != "workspace" {
            // In the middle of a swap, one of them covers the other.
            let is_there = |color| name == "swap" || columns(px, area, color).is_some();
            return columns(px, area, RIGHT).is_some()
                && [LEFT, RIGHT]
                    .iter()
                    .all(|&c| is_there(c) && holes(px, area, c) == 0);
        }
        // Both workspaces move as one picture.
        match (columns(px, area, RIGHT), columns(px, area, NEW)) {
            (Some(old), Some(new)) => (new.0 - old.1 - gap).abs() <= 9,
            (Some(old), None) => area.width - old.1 <= gap + 2 * EDGE,
            (None, Some(new)) => new.0 <= gap + 2 * EDGE,
            (None, None) => false,
        }
    };
    let mut bad = Vec::new();
    for (name, commands) in [
        ("swap", [swap(Direction::Left), swap(Direction::Right)]),
        ("resize", [wider(12), wider(-12)]),
        ("workspace", [switch(2), switch(1)]),
    ] {
        // Without and with the key.
        let mut starts = [Vec::new(), Vec::new()];
        let mut steps = [Vec::<f64>::new(), Vec::new()];
        for step in 0..4 {
            for with_key in [false, true] {
                for command in commands {
                    if with_key {
                        stage.presses_command_key();
                    }
                    let mut begun = 0.0;
                    let shots = stage.film(420, |s| {
                        // Every start comes at another moment of a refresh.
                        let wait = Instant::now();
                        let ms = || wait.elapsed().as_secs_f64() * 1000.0;
                        while ms() < f64::from(step) * refresh_ms / 4.0 {
                            std::hint::spin_loop();
                        }
                        begun = ms();
                        s.does_now(command);
                    });
                    let seen = each(&shots, |(at, px)| {
                        let edges = [LEFT, RIGHT, NEW].map(|color| columns(px, area, color));
                        (*at - begun, edges, is_whole(name, px))
                    });
                    let rest = seen[0].1;
                    let first = seen.iter().find(|s| s.1 != rest).unwrap();
                    starts[usize::from(with_key)].push(first.0);
                    if name != "workspace" {
                        // The right side of the tile that has a way to go in both cases.
                        let tile = usize::from(name == "swap");
                        let at = |s: &[Option<(i32, i32)>; 3]| f64::from(s[tile].unwrap().1);
                        let (from, to) = (at(&rest), at(&seen[seen.len() - 1].1));
                        let part = (at(&first.1) - from) / (to - from);
                        steps[usize::from(with_key)].push(part * 100.0);
                    }
                    for ((at, _, is_whole), (_, px)) in seen.iter().zip(&shots) {
                        if !is_whole {
                            bad.push(format!("{name} {step} {with_key}: a hole at {at:.0} ms"));
                            save(&format!("{name}-{step}-{with_key}-{at:.0}"), px, area);
                        }
                    }
                    stage.run_for(450);
                }
            }
        }
        println!("{name}: first steps {steps:.0?} %");
        // The curves begin with the first frame that shows them, however late that is.
        let all = || steps.iter().flatten().copied();
        let (least, most) = (all().fold(100.0, f64::min), all().fold(0.0, f64::max));
        if name != "workspace" && most - least > 5.0 {
            bad.push(format!("{name}: its first steps are not alike"));
        }
        let [without, with] = starts.map(|s| {
            println!("{name}: {s:.0?}");
            s.iter().sum::<f64>() / s.len() as f64
        });
        println!("{name}: first picture after {without:.0} ms, with the key after {with:.0} ms");
        // On a calm PC, both are quick.
        if with > refresh_ms && without - with < refresh_ms / 2.0 {
            bad.push(format!(
                "{name}: {without:.0} ms, with the key {with:.0} ms"
            ));
        }
    }
    drop((left, right, new));
    assert!(bad.is_empty(), "{bad:#?}");
}

mod hand;
mod overview;
mod strips;
