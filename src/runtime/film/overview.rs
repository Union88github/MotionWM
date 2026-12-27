//! Films the overview: all workspaces at once. It begins and ends as the display itself, and
//! on the way there everything goes in one direction.

use super::strips::{crop, differ, niri};
use super::*;
use crate::win32::overview_window::{Press, Touch};

const COLORS: [(u32, &str); 4] = [
    (LEFT, "the first"),
    (RIGHT, "the second"),
    (FLOAT, "the third"),
    (NEW, "the one below"),
];
type Film = Vec<(f64, Vec<u32>)>;

const fn switch(workspace: u8) -> ManagerCommand {
    ManagerCommand::SwitchWorkspace {
        monitor: Some(0),
        workspace,
    }
}

fn toggle(stage: &mut Stage) {
    let now = stage.session.now();
    stage.session.toggle_overview(now);
}

/// Where the amount of a color goes up instead of down or the other way round, and how much
/// there is of it.
fn turns_of(seen: &[(f64, i64)]) -> Vec<(f64, i64)> {
    let most = seen.iter().map(|s| s.1).max().unwrap_or(0);
    // Pixels at the edges may shiver.
    let few = most / 50 + 300;
    let mut turns = Vec::new();
    let (mut far, mut goes_up) = (seen[0], None);
    for &(at, now) in &seen[1..] {
        let step = now - far.1;
        match goes_up {
            Some(up) if step == 0 || (step > 0) == up => far = (at, now),
            None if step.abs() <= few => {}
            Some(_) if step.abs() <= few => {}
            _ => {
                turns.extend(goes_up.map(|_| far));
                goes_up = Some(step > 0);
                far = (at, now);
            }
        }
    }
    turns
}

/// Checks that one sees more and more of a window, or less and less. One that comes from
/// beside the display, or leaves for there, may turn around once: it changes its size as well.
/// If a picture lacks it for a moment, that takes two turns.
fn check_amount(name: &str, shots: &Film, color: u32) -> Vec<String> {
    let seen: Vec<_> = amounts(shots, color)
        .into_iter()
        .map(|(at, n)| (at, n as i64))
        .collect();
    let (from, to) = (seen[0].1, seen[seen.len() - 1].1);
    let most = seen.iter().map(|s| s.1).max().unwrap_or(0);
    let turns = turns_of(&seen);
    let moving = seen.windows(2).filter(|p| p[0].1 != p[1].1).count();
    println!("{name}: {from} to {to}, {moving} pictures on the way, turns {turns:?}");
    let leaves = from.min(to) < most / 20;
    let mut bad = Vec::new();
    if turns.len() > usize::from(leaves) {
        bad.push(format!("{name}: turns around at {turns:.0?}"));
    }
    for pair in seen.windows(2) {
        let step = (pair[1].1 - pair[0].1).abs();
        if most > 4_000 && step * 100 > most * 80 {
            bad.push(format!("{name}: jumps by {step} at {:.0} ms", pair[1].0));
        }
    }
    bad
}

/// Checks that nothing changes any more once the motion is over.
fn check_end(name: &str, shots: &Film, after_ms: f64) -> Vec<String> {
    let last = &shots[shots.len() - 1].1;
    let rest: Vec<_> = shots.iter().filter(|s| s.0 >= after_ms).collect();
    let far = each(&rest, |shot| (shot.0, differ(&shot.1, last)));
    let most = far.iter().map(|f| f.1).max().unwrap_or(0);
    println!("{name}: up to {most} pixels differ after {after_ms:.0} ms");
    let is_bad = |f: &&(f64, usize)| f.1 > 1_500;
    let tell = |f: &(f64, usize)| format!("{name}: {} pixels still change at {:.0} ms", f.1, f.0);
    far.iter().filter(is_bad).map(tell).collect()
}

/// Three windows on the first workspace and one on the second. The overview opens, goes to the
/// second one, and closes there.
fn film_the_overview(config: MotionConfig, places: &[Rect]) {
    let mut stage = Stage::of(config, places, 0);
    let mut apps = Vec::new();
    for color in [LEFT, RIGHT, FLOAT] {
        apps.push(stage.open(color));
        stage.run_for(800);
    }
    stage.does(switch(2));
    stage.run_for(700);
    apps.push(stage.open(NEW));
    stage.run_for(800);
    stage.does(switch(1));
    stage.run_for(1000);
    let whole = stage.area;
    let home = stage.home;
    let part = |shots: Film| -> Film {
        let cut = each(&shots, |s| crop(&s.1, whole, home));
        shots.iter().map(|s| s.0).zip(cut).collect()
    };
    let opens = part(stage.film(600, toggle));
    let steps = part(stage.film(450, |s| s.does(switch(2))));
    let back = part(stage.film(450, |s| s.does(switch(1))));
    let closes = part(stage.film(700, toggle));
    let mut bad = Vec::new();
    for (name, shots, end_ms) in [
        ("1 opens", &opens, 330.0),
        ("2 steps", &steps, 270.0),
        ("3 back", &back, 270.0),
        ("4 closes", &closes, 330.0),
    ] {
        for (color, which) in COLORS {
            bad.extend(check_amount(&format!("{name}, {which}"), shots, color));
        }
        bad.extend(check_end(name, shots, end_ms));
        for (at, px) in shots {
            save(&format!("{name}-{at:04.0}"), px, home);
        }
    }
    let (before, after) = (&opens[0].1, &closes[closes.len() - 1].1);
    let left = differ(before, after);
    println!("the desktop before and after it: {left} pixels differ");
    if left > 200 {
        bad.push(format!("{left} pixels are not like before"));
    }
    drop(apps);
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn the_overview_shows_strips_above_each_other() {
    let places = [Rect::new(0, 0, 650, 600), Rect::new(650, 0, 290, 600)];
    film_the_overview(niri("scrolling_direction = \"right\""), &places);
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn the_overview_shows_strips_that_go_down_side_by_side() {
    let places = [Rect::new(0, 0, 650, 900), Rect::new(650, 0, 290, 900)];
    film_the_overview(niri("scrolling_direction = \"down\""), &places);
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn the_overview_shows_workspaces_of_tiles() {
    let places = [Rect::new(0, 0, 900, 560)];
    film_the_overview(MotionConfig::default(), &places);
}

/// Two displays with a strip each, and the overview of both.
struct Boards {
    stage: Stage,
    apps: Vec<(App, u32)>,
    bad: Vec<String>,
}

impl Boards {
    fn new(config: MotionConfig, places: &[Rect]) -> Self {
        let mut stage = Stage::of(config, places, 0);
        let mut apps = Vec::new();
        for color in [LEFT, RIGHT, FLOAT] {
            apps.push((stage.open(color), color));
            stage.run_for(800);
        }
        toggle(&mut stage);
        stage.run_for(500);
        Self {
            stage,
            apps,
            bad: Vec::new(),
        }
    }

    fn window(&self, color: u32) -> WindowId {
        let app = self.apps.iter().find(|app| app.1 == color).unwrap();
        self.stage.session.windows.by_hwnd[&app.0.id()].window_id
    }

    /// Where a window is: its display, its workspace, and its place there.
    fn home_of(&self, color: u32) -> (usize, usize, Rect) {
        let window = self.window(color);
        let boards = self.stage.session.boards();
        let all = boards.iter().enumerate().flat_map(|(m, board)| {
            let panes = board.workspaces.iter().enumerate();
            panes.flat_map(move |(w, panes)| panes.iter().map(move |pane| (m, w, *pane)))
        });
        let mut all = all.filter(|(_, _, pane)| pane.window == window);
        let (monitor, workspace, pane) = all.next().expect("a window that is somewhere");
        (monitor, workspace, pane.place)
    }

    /// Where one sees this part of a window, in percent of its size.
    fn point_of(&self, color: u32, (across, down): (i32, i32)) -> (i32, i32) {
        let (monitor, workspace, place) = self.home_of(color);
        let x = place.x + place.width * across / 100;
        let y = place.y + place.height * down / 100;
        self.stage.session.boards()[monitor].seen_at(workspace, (x, y))
    }

    fn touch(&mut self, press: Press, at: (i32, i32)) {
        let now = self.stage.session.now();
        let session = &mut self.stage.session;
        session.touch_overview(Touch { at, press }, now);
    }

    /// Takes a window with the mouse from one point to another, and checks that one sees it on
    /// the whole way.
    fn takes(&mut self, name: &str, color: u32, to: (i32, i32)) {
        const STEPS: i32 = 30;
        let from = self.point_of(color, (50, 40));
        let area = self.stage.area;
        let camera = Camera::roll(area);
        self.stage.run_for(60);
        let start = Instant::now();
        self.touch(Press::Down, from);
        for i in 1..=STEPS {
            let at = |from: i32, to: i32| from + (to - from) * i / STEPS;
            self.touch(Press::Held, (at(from.0, to.0), at(from.1, to.1)));
            self.stage.run_for(8);
        }
        // One sees it where the pointer is.
        self.stage.run_for(100);
        let dropped = Instant::now();
        self.touch(Press::Up, to);
        self.stage.run_for(500);
        let ms = |at: Instant| at.saturating_duration_since(start).as_secs_f64() * 1000.0;
        let shots = camera.cut().into_iter().map(|s| (ms(s.at), s.px));
        let shots: Film = shots.collect();
        let seen = amounts(&shots, color);
        let least = seen.iter().map(|s| s.1).min().unwrap_or(0);
        println!(
            "{name}: {} pictures, at least {least} pixels of it",
            shots.len()
        );
        let few = seen[0].1 / 5;
        // On its way, there is only one of it.
        let many = seen[0].1 + seen[0].1 / 10;
        for (at, n) in seen.iter().filter(|s| s.1 > many) {
            self.bad.push(format!("{name}: {n} pixels at {at:.0} ms"));
        }
        for (at, n) in seen.iter().filter(|s| s.1 < few) {
            self.bad
                .push(format!("{name}: only {n} pixels at {at:.0} ms"));
        }
        let held = shots.iter().rfind(|s| s.0 < ms(dropped));
        let ends = held.map(|(_, px)| (columns(px, area, color), rows(px, area, color)));
        if let Some((Some(across), Some(down))) = ends {
            let near = |ends: (i32, i32), at: i32| (ends.0..=ends.1).contains(&at);
            if !near(across, to.0 - area.x) || !near(down, to.1 - area.y) {
                self.bad
                    .push(format!("{name}: it is not where the pointer is"));
            }
        }
        for (at, px) in &shots {
            save(&format!("{name}-{at:04.0}"), px, area);
        }
    }

    /// Every window that one sees has to be at its place.
    fn check_places(&mut self, name: &str) {
        let model = self.stage.session.controller.model();
        let mut seen = Vec::new();
        model.collect_visible_placements(&mut seen);
        for (app, color) in &self.apps {
            let window = self.window(*color);
            let place = seen.iter().find(|p| p.window == window).map(|p| p.rect);
            println!(
                "{name}: {color:06x} is at {:?}, its place is {place:?}",
                app.rect()
            );
            if place.is_some_and(|place| place != app.rect()) {
                self.bad
                    .push(format!("{name}: {color:06x} is not at its place"));
            }
        }
    }

    fn expect(&mut self, name: &str, color: u32, home: (usize, usize)) {
        self.check_places(name);
        let (monitor, workspace, _) = self.home_of(color);
        if (monitor, workspace) != home {
            let is = (monitor, workspace);
            self.bad
                .push(format!("{name}: it is on {is:?} instead of {home:?}"));
        }
        if !self.stage.session.overview.is_open() {
            self.bad.push(format!("{name}: the overview is closed"));
        }
    }
}

/// A window goes to the next workspace, back between two others, and to the other display.
/// If one drops it beside everything, it goes back to its place.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about fifteen seconds"]
fn the_mouse_takes_a_window_to_another_workspace() {
    let places = [Rect::new(0, 0, 470, 700), Rect::new(470, 0, 470, 700)];
    let mut desk = Boards::new(niri("scrolling_direction = \"right\""), &places);
    let board = |desk: &Boards, i: usize| desk.stage.session.boards()[i].clone();
    // One only sees the upper part of it.
    let (x, y) = middle_of(&board(&desk, 0));
    let below = board(&desk, 0).seen_at(1, (x, y - 250));
    desk.takes("1 down", FLOAT, below);
    desk.expect("1 down", FLOAT, (0, 1));
    // The first workspace lies above it now, and one only sees the lower part.
    let between = desk.point_of(RIGHT, (10, 85));
    desk.takes("2 up", FLOAT, between);
    desk.expect("2 up", FLOAT, (0, 0));
    let order = [LEFT, FLOAT, RIGHT].map(|color| desk.home_of(color).2.x);
    if !order.is_sorted() {
        desk.bad.push(format!("2 up: the columns lie at {order:?}"));
    }
    let other = board(&desk, 1).seen_at(0, middle_of(&board(&desk, 1)));
    desk.takes("3 across", FLOAT, other);
    desk.expect("3 across", FLOAT, (1, 0));
    let area = board(&desk, 1).area;
    desk.takes("4 nowhere", FLOAT, (area.x + 8, area.y + 8));
    desk.expect("4 nowhere", FLOAT, (1, 0));
    toggle(&mut desk.stage);
    desk.stage.run_for(700);
    desk.check_places("5 closed");
    assert!(desk.bad.is_empty(), "{:#?}", desk.bad);
}

fn middle_of(board: &crate::render::compositor::scene::Board) -> (i32, i32) {
    let area = board.area;
    (area.x + area.width / 2, area.y + area.height / 2)
}

/// How the overview behaves when something else happens at the same time.
struct Moment {
    stage: Stage,
    apps: Vec<App>,
    bad: Vec<String>,
}

impl Moment {
    fn new(config: MotionConfig, windows: usize) -> Self {
        let mut stage = Stage::of(config, &[Rect::new(0, 0, 900, 560)], 0);
        let mut apps = Vec::new();
        for &color in [LEFT, RIGHT, FLOAT].iter().take(windows) {
            apps.push(stage.open(color));
            stage.run_for(800);
        }
        Self {
            stage,
            apps,
            bad: Vec::new(),
        }
    }

    /// Films it until everything rests. After that, one has to see the desktop itself, so
    /// nothing changes when the overview is taken away at once.
    fn film(&mut self, name: &str, ms: u64, action: impl FnOnce(&mut Self)) -> Film {
        let camera = Camera::roll(self.stage.area);
        self.stage.run_for(60);
        let start = Instant::now();
        action(self);
        self.stage.run_for(ms);
        let late = |at: Instant| at.saturating_duration_since(start).as_secs_f64() * 1000.0;
        let shots = camera.cut().into_iter().map(|s| (late(s.at), s.px));
        let shots: Film = shots.collect();
        for (at, px) in &shots {
            save(&format!("{name}-{at:04.0}"), px, self.stage.area);
        }
        shots
    }

    /// No picture may lack a window that is there before and after it.
    fn check_no_blink(&mut self, name: &str, shots: &Film, colors: &[u32]) {
        for &color in colors {
            let seen = amounts(shots, color);
            let least = seen.iter().map(|s| s.1).min().unwrap_or(0);
            let ends = seen[0].1.min(seen[seen.len() - 1].1);
            println!("{name}, {color:06x}: at least {least}, {ends} at the ends");
            // In half the size, it has a quarter of its pixels.
            if least * 5 < ends {
                self.bad
                    .push(format!("{name}: {color:06x} is gone for a moment"));
            }
        }
    }

    fn check_same(&mut self, name: &str, before: &[u32], after: &[u32]) {
        let left = differ(before, after);
        println!("{name}: {left} pixels differ from the desktop");
        if left > 200 {
            self.bad
                .push(format!("{name}: {left} pixels are not like before"));
        }
    }

    fn end(self) {
        drop(self.apps);
        assert!(self.bad.is_empty(), "{:#?}", self.bad);
    }
}

fn last(shots: &Film) -> &[u32] {
    &shots[shots.len() - 1].1
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn the_overview_can_turn_around_at_any_time() {
    let mut desk = Moment::new(MotionConfig::default(), 2);
    for (i, pauses) in [[90, 60, 130], [200, 150, 40], [250, 330, 380]]
        .into_iter()
        .enumerate()
    {
        let name = format!("turn {i}");
        let shots = desk.film(&name, 800, |desk| {
            toggle(&mut desk.stage);
            for ms in pauses {
                desk.stage.run_for(ms);
                toggle(&mut desk.stage);
            }
        });
        desk.check_no_blink(&name, &shots, &[LEFT, RIGHT]);
        desk.check_same(&name, &shots[0].1, last(&shots));
        assert!(!desk.stage.session.overview.is_shown());
    }
    desk.end();
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn the_overview_closes_for_a_new_window() {
    for (name, config) in [
        ("tiles", MotionConfig::default()),
        ("strip", niri("scrolling_direction = \"right\"")),
    ] {
        let mut desk = Moment::new(config, 1);
        toggle(&mut desk.stage);
        desk.stage.run_for(500);
        let shots = desk.film(name, 900, |desk| {
            let app = desk.stage.open(NEW);
            desk.apps.push(app);
        });
        desk.check_no_blink(name, &shots, &[LEFT]);
        // Among tiles, it gets half as wide while everything gets larger, and the new window
        // comes in above a part of it.
        let seen: Vec<_> = amounts(&shots, LEFT)
            .iter()
            .map(|s| (s.0, s.1 as i64))
            .collect();
        let (turns, may) = (turns_of(&seen), 2 * usize::from(name == "tiles"));
        let step = seen.windows(2).map(|p| (p[1].1 - p[0].1).abs()).max();
        println!("{name}: turns {turns:?}, the largest step {step:?}");
        if turns.len() > may || step.is_some_and(|step| step > 55_000) {
            desk.bad
                .push(format!("{name}: turns {turns:?}, a step of {step:?}"));
        }
        // Only the ring around the new one has this color, and never its whole page.
        let ring = &desk.stage.session.config.appearance.focused_border_hex;
        let ring = u32::from_str_radix(ring.trim_start_matches('#'), 16).unwrap();
        let most = amounts(&shots, ring).iter().map(|s| s.1).max().unwrap();
        println!("{name}: up to {most} pixels of the ring");
        if most > 9_000 {
            desk.bad.push(format!("{name}: {most} pixels of the ring"));
        }
        let new = amounts(&shots, NEW);
        let (at, most) = (new.iter().find(|s| s.1 > 0), new[new.len() - 1].1);
        println!("{name}: the new one is there after {at:?}, at the end {most}");
        // It comes and stays.
        let came = new.iter().skip_while(|s| s.1 == 0);
        let least = came.map(|s| s.1).min().unwrap_or(0);
        if least * 8 < most || most < 60_000 {
            desk.bad.push(format!(
                "{name}: the new window has {least} of {most} pixels"
            ));
        }
        if desk.stage.session.overview.is_shown() {
            desk.bad.push(format!("{name}: the overview stays"));
        }
        // It looks like after a pause without any overlay.
        let rests = desk.film(&format!("{name} at rest"), 300, |_| {});
        desk.check_same(name, last(&rests), last(&shots));
        desk.end();
    }
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn the_overview_also_shows_apps_that_fill_the_display() {
    let mut desk = Moment::new(niri("scrolling_direction = \"right\""), 3);
    // By a shortcut, and like a video does it by itself.
    desk.stage.does(ManagerCommand::ToggleFullscreen);
    desk.stage.run_for(600);
    let shown = desk.film("shortcut", 700, |desk| toggle(&mut desk.stage));
    desk.check_no_blink("shortcut", &shown, &[FLOAT]);
    let gone = desk.film("shortcut back", 700, |desk| toggle(&mut desk.stage));
    desk.check_no_blink("shortcut back", &gone, &[FLOAT]);
    desk.check_same("shortcut", &shown[0].1, last(&gone));
    desk.stage.does(ManagerCommand::ToggleFullscreen);
    desk.stage.run_for(600);
    desk.end();
}

/// A window that floats is always on top, and Windows puts it in front when it gets the focus.
/// It must not come in front of the overview.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn windows_that_float_stay_below_the_overview() {
    let mut desk = Moment::new(MotionConfig::default(), 3);
    desk.stage.does(ManagerCommand::ToggleFloating);
    desk.stage.run_for(700);
    let whole = desk.film("0 desktop", 200, |_| {});
    let on_top: Vec<_> = desk
        .apps
        .iter()
        .map(|a| Win32Backend::is_topmost(a.id()))
        .collect();
    println!("0 desktop: always on top {on_top:?}");
    let full = |color| amounts(&whole, color)[0].1;
    let sizes = [LEFT, RIGHT, FLOAT].map(|color| (color, full(color)));
    toggle(&mut desk.stage);
    desk.stage.run_for(500);
    let focus = |i: usize| {
        let window = desk.stage.session.windows.by_hwnd[&desk.apps[i].id()].window_id;
        ManagerCommand::FocusWindow { window }
    };
    for (name, command) in [
        ("1 to a tile", focus(1)),
        ("2 back to it", focus(2)),
        ("3 away", switch(2)),
        ("4 and back", switch(1)),
        ("5 a tile", focus(1)),
        ("6 it floats", ManagerCommand::ToggleFloating),
    ] {
        let shots = desk.film(name, 450, |desk| desk.stage.does(command));
        let on_top: Vec<_> = desk
            .apps
            .iter()
            .map(|a| Win32Backend::is_topmost(a.id()))
            .collect();
        println!("{name}: always on top {on_top:?}");
        for (color, size) in sizes {
            let most = amounts(&shots, color).iter().map(|s| s.1).max().unwrap();
            println!("{name}, {color:06x}: up to {most} pixels, {size} on the desktop");
            // A part of it can lie below the float there, and nothing covers it here.
            if most * 2 > size.max(90_000) {
                desk.bad.push(format!("{name}: {color:06x} is in front"));
            }
        }
    }
    let shots = desk.film("7 closes", 700, |desk| toggle(&mut desk.stage));
    let rests = desk.film("8 at rest", 200, |_| {});
    desk.check_same("7 closes", last(&rests), last(&shots));
    // They are always on top again, and above the tile that the user works in.
    for (app, floats) in desk.apps.iter().zip([false, true, true]) {
        if Win32Backend::is_topmost(app.id()) != floats {
            desk.bad
                .push(format!("on top: {} instead of {floats}", !floats));
        }
    }
    let shots = desk.film("9 opens and ends", 300, |desk| {
        toggle(&mut desk.stage);
        desk.stage.run_for(400);
        desk.stage.session.end_overview();
    });
    desk.check_same("9 opens and ends", last(&rests), last(&shots));
    let on_top = desk
        .apps
        .iter()
        .filter(|a| Win32Backend::is_topmost(a.id()));
    assert_eq!(on_top.count(), 2);
    desk.end();
}

/// The displays of this PC have a frame around them, different scales, and one has HDR.
#[test]
#[ignore = "covers both displays for about fifteen seconds"]
fn the_overview_fits_the_displays_of_this_pc() {
    let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let config = niri("[motion]\nrenderer = \"hybrid\"");
    let displays = inspect_displays(config.gap_config()).unwrap().displays;
    let Some(main) = displays.iter().position(|d| d.is_primary) else {
        return;
    };
    let screens: Vec<_> = displays.iter().map(|d| d.monitor_rect).collect();
    let homes: Vec<_> = displays.iter().map(|d| d.work_rect).collect();
    let session = bare(displays, config, rules("tile"));
    let backdrops: Vec<_> = screens.iter().map(|&r| App::backdrop(r)).collect();
    for backdrop in &backdrops {
        backdrop.paint(0x20_2020);
        backdrop.show();
        backdrop.come_to_front();
    }
    let (tick, ticks) = std::sync::mpsc::sync_channel(1);
    let mut stage = Stage {
        session,
        tick,
        ticks,
        area: homes[main],
        home: homes[main],
        _desktop: App::backdrop(Rect::new(0, 0, 1, 1)),
    };
    let to = |monitor, workspace| ManagerCommand::SwitchWorkspace {
        monitor: Some(monitor),
        workspace,
    };
    let mut apps = Vec::new();
    for (monitor, workspace, color) in [
        (main, 1, LEFT),
        (main, 1, RIGHT),
        (main, 1, FLOAT),
        (main, 2, NEW),
        (1 - main, 1, RIGHT),
        (1 - main, 1, NEW),
        (1 - main, 2, FLOAT),
    ] {
        stage.home = homes[monitor];
        stage.does(to(monitor, workspace));
        stage.run_for(300);
        apps.push((stage.open(color), monitor, color));
        stage.run_for(700);
    }
    for monitor in [1 - main, main] {
        stage.does(to(monitor, 1));
        stage.run_for(700);
    }
    let read = |name: &str| -> Vec<Vec<u32>> {
        let look = |(i, &screen): (usize, &Rect)| {
            let px = Camera::still(screen);
            save(&format!("{name} {i}"), &px, screen);
            px
        };
        screens.iter().enumerate().map(look).collect()
    };
    let mut bad = Vec::new();
    let before = read("1 desktop");
    let times = |stage: &mut Stage, name: &str| {
        let begun = Instant::now();
        toggle(stage);
        println!("{name} takes {:?} until it moves", begun.elapsed());
    };
    times(&mut stage, "opening");
    stage.run_for(700);
    let begun = Instant::now();
    for _ in 0..20 {
        stage.session.follow_overview();
    }
    println!("a look for changes takes {:?}", begun.elapsed() / 20);
    let open = read("2 overview");
    // Every window that lies on the display is where the mouse would find it.
    let boards = stage.session.boards();
    for (app, monitor, color) in &apps {
        let (board, screen) = (&boards[*monitor], screens[*monitor]);
        let mut panes = board.workspaces.iter().enumerate();
        let find = |(i, panes): (usize, &Vec<crate::render::compositor::scene::Pane>)| {
            let pane = panes.iter().find(|p| p.hwnd == app.id())?;
            Some((i, pane.place))
        };
        let (workspace, place) = panes.find_map(find).unwrap();
        let (x, y) = board.seen_at(workspace, middle(place));
        if !screen.contains((x, y)) {
            continue;
        }
        let px = open[*monitor][((y - screen.y) * screen.width + x - screen.x) as usize];
        let (seen, wanted) = (px & 0xff_ffff, *color);
        let far = (0..3).any(|i| (seen >> (8 * i) & 255).abs_diff(wanted >> (8 * i) & 255) > 70);
        println!(
            "display {monitor}, workspace {workspace}: {seen:06x} for {wanted:06x} at {x}, {y}"
        );
        if far {
            bad.push(format!("{wanted:06x} is not at {x}, {y}, but {seen:06x}"));
        }
    }
    times(&mut stage, "closing");
    stage.run_for(700);
    let after = read("3 desktop");
    for (i, (before, after)) in before.iter().zip(&after).enumerate() {
        // The clock of the bar may go on.
        let left = differ(before, after);
        println!("display {i}: {left} pixels differ after it");
        if left > 3_000 {
            bad.push(format!("display {i}: {left} pixels are not like before"));
        }
    }
    drop(apps);
    drop(backdrops);
    assert!(bad.is_empty(), "{bad:#?}");
}

fn middle(r: Rect) -> (i32, i32) {
    (r.x + r.width / 2, r.y + r.height / 2)
}
