//! Films strips next to another display. Their windows must not show up there, and one sees
//! the part of a column that is cut off at the edge between the two. At their other end,
//! windows hang over the edge. So no real display may be there, or Windows would give them
//! another scale.

use super::*;
use crate::model::ColumnChange;

const COLORS: [u32; 4] = [LEFT, RIGHT, FLOAT, NEW];
/// So many pixels may differ after a motion, for example at the round corners.
const FEW: usize = 60;

pub(super) fn niri(more: &str) -> MotionConfig {
    let text = format!("[layout]\nstyle = \"niri\"\n{more}");
    MotionConfig::clone(&MotionConfig::from_toml_str(&text).unwrap())
}

/// The part of a picture that shows one display.
pub(super) fn crop(px: &[u32], area: Rect, part: Rect) -> Vec<u32> {
    let rows = part.y - area.y..part.bottom() - area.y;
    let from = (part.x - area.x) as usize;
    let row = |y: i32| &px[(y * area.width) as usize + from..][..part.width as usize];
    rows.flat_map(row).copied().collect()
}

/// How many pixels of two pictures do not look the same.
pub(super) fn differ(a: &[u32], b: &[u32]) -> usize {
    let far =
        |a: u32, b: u32| (0..3).any(|i| (a >> (8 * i) & 255).abs_diff(b >> (8 * i) & 255) > 12);
    a.iter().zip(b).filter(|&(&a, &b)| far(a, b)).count()
}

/// What one has to see of a strip.
struct Look {
    area: Rect,
    /// The display without windows, and the one with the strip.
    other: Rect,
    home: Rect,
    goes_down: bool,
    bar: i32,
    gap: i32,
    /// The colors of the columns, one after the other.
    order: Vec<u32>,
}

struct Strip {
    stage: Stage,
    look: Look,
    bad: Vec<String>,
}

impl Strip {
    fn new(goes_down: bool, bar: i32) -> Self {
        let (places, direction) = if goes_down {
            let [above, below] = [Rect::new(0, 0, 640, 300), Rect::new(0, 300, 640, 760)];
            ([below, above], "down")
        } else {
            let [left, right] = [Rect::new(0, 0, 650, 600), Rect::new(650, 0, 290, 600)];
            ([left, right], "right")
        };
        let config = niri(&format!("scrolling_direction = \"{direction}\""));
        let stage = Stage::of(config, &places, bar);
        let model = stage.session.controller.model();
        // One sees the windows below the bars, too.
        let display = |i| model.monitor_spec(i).unwrap().monitor_rect;
        let look = Look {
            area: stage.area,
            home: display(0),
            other: display(1),
            gap: model.tile_gap(0),
            goes_down,
            bar,
            order: Vec::new(),
        };
        let bad = Vec::new();
        Self { stage, look, bad }
    }

    /// Films a command, and checks every picture.
    fn film(&mut self, name: &str, ms: u64, action: impl FnOnce(&mut Stage)) {
        let area = self.stage.area;
        let mut took = 0.0;
        let shots = self.stage.film(ms, |stage| {
            let begun = Instant::now();
            action(stage);
            took = begun.elapsed().as_secs_f64() * 1000.0;
        });
        let look = &self.look;
        let wrong = each(&shots, |(at, px)| look.wrong(*at, px));
        let last = &shots[shots.len() - 1].1;
        let late = |s: &&(f64, Vec<u32>)| s.0 > took + ms as f64 * 0.6;
        let after: Vec<_> = shots.iter().filter(late).collect();
        let changes = each(&after, |s| differ(&s.1, last));
        let most = changes.iter().copied().max().unwrap_or(0);
        println!(
            "{name}: {} pictures, {most} pixels change after it",
            shots.len()
        );
        let mut faults: Vec<_> = wrong.into_iter().flatten().collect();
        if let Some(i) = changes.iter().position(|&n| n > FEW) {
            faults.push(format!(
                "{:.0} ms: {} pixels change",
                after[i].0, changes[i]
            ));
        }
        let all = std::env::var_os("MOTIONWM_FILM_ALL").is_some();
        for (at, px) in shots.iter().filter(|_| all || !faults.is_empty()) {
            save(&format!("{name}-{at:04.0}"), px, area);
        }
        faults.truncate(6);
        self.bad
            .extend(faults.iter().map(|fault| format!("{name}: {fault}")));
        self.stage.run_for(300);
    }
}

impl Look {
    /// Where a column begins and ends on the display.
    fn place(&self, px: &[u32], color: u32) -> Option<(i32, i32)> {
        if self.goes_down {
            rows(px, self.home, color)
        } else {
            columns(px, self.home, color)
        }
    }

    /// What is wrong with one picture.
    fn wrong(&self, at: f64, px: &[u32]) -> Option<String> {
        let other = crop(px, self.area, self.other);
        let foreign = other.iter().filter(|&&p| COLORS.contains(&(p & 0xff_ffff)));
        if foreign.count() > 0 {
            return Some(format!("{at:.0} ms: something is on the other display"));
        }
        let px = crop(px, self.area, self.home);
        // The strip goes on below the bar at its free end, but not at the other one.
        let (from, until) = if self.goes_down {
            (self.bar, self.home.height)
        } else {
            (0, self.home.width - self.bar)
        };
        // The page has a frame, and a title bar above it.
        let title = if self.goes_down { 44 } else { 0 };
        // One that comes or goes begins or ends its way outside of the whole display.
        let gaps = self.gap - 1..=self.gap + title + 6 + self.bar;
        // One does not see less than that of a column.
        let most = gaps.end() + 4 + self.bar;
        let mut last: Option<(i32, usize)> = None;
        for (i, &color) in self.order.iter().enumerate() {
            let Some((start, end)) = self.place(&px, color) else {
                continue;
            };
            let holes = holes(&px, self.home, color);
            if holes > 0 {
                return Some(format!("{at:.0} ms: {holes} holes in column {i}"));
            }
            let fits = match last {
                Some((before, j)) => j + 1 == i && gaps.contains(&(start - before)),
                None => i == 0 || start - from <= most,
            };
            if !fits {
                return Some(format!("{at:.0} ms: {i} begins at {start} after {last:?}"));
            }
            last = Some((end, i));
        }
        let Some((end, i)) = last else {
            return Some(format!("{at:.0} ms: nothing is there"));
        };
        let has_more = i + 1 < self.order.len() && until - end > most;
        has_more.then(|| format!("{at:.0} ms: nothing comes after {i}, which ends at {end}"))
    }
}

fn goes_its_way(goes_down: bool, bar: i32) {
    let mut strip = Strip::new(goes_down, bar);
    let mut apps = Vec::new();
    for color in COLORS {
        // A new window fades in, so its color comes last.
        apps.push(strip.stage.open(color));
        strip.stage.run_for(900);
        strip.look.order.push(color);
    }
    let focus = |forward| ManagerCommand::FocusDirection {
        direction: match (goes_down, forward) {
            (false, false) => Direction::Left,
            (false, true) => Direction::Right,
            (true, false) => Direction::Up,
            (true, true) => Direction::Down,
        },
    };
    let width = |change| ManagerCommand::Column(change);
    let scroll = |steps| ManagerCommand::ScrollStrip { monitor: 0, steps };
    for (name, command) in [
        ("01 wider", width(ColumnChange::NextWidth)),
        ("02 back", focus(false)),
        ("03 back", focus(false)),
        ("04 back", focus(false)),
        ("05 wider", width(ColumnChange::NextWidth)),
        ("06 on", focus(true)),
        ("07 on", focus(true)),
        ("08 center", width(ColumnChange::Center)),
        ("09 on", focus(true)),
        ("10 to the start", scroll(-9)),
        ("11 to the end", scroll(9)),
        ("12 fills", width(ColumnChange::Fill)),
        ("13 back", focus(false)),
        ("14 on", focus(true)),
        ("15 fits", width(ColumnChange::Fill)),
    ] {
        strip.film(name, 420, |s| s.does(command));
    }
    // The mouse takes the end of the first column back and forth. The next one is cut off at
    // the edge of the display.
    strip.film("16 to the start", 420, |s| s.does(scroll(-9)));
    let side = if goes_down {
        Direction::Down
    } else {
        Direction::Right
    };
    for (name, px) in [("17 line back", -110), ("18 line on", 150)] {
        let (window, hwnd) = (WindowId(1), apps[0].id());
        let (edge, area) = (apps[0].rect().edge(side), strip.stage.area);
        let at = move |moved: i32| {
            if goes_down {
                (area.x + 300, edge + moved)
            } else {
                (edge + moved, area.y + 300)
            }
        };
        strip.film(name, 420, |s| {
            let sides = if goes_down {
                [None, Some(side)]
            } else {
                [Some(side), None]
            };
            assert!(s.session.begin_edge_drag(window, hwnd, sides, at(0)));
            let begun = Instant::now();
            let mut is_down = true;
            while is_down {
                let part = begun.elapsed().as_secs_f64() / 0.6;
                is_down = part < 1.0;
                let at = at((part.min(1.0) * f64::from(px)) as i32);
                s.session.follow_edge(Some(edges::Mouse { at, is_down }));
                s.turn();
            }
        });
        let moved = apps[0].rect().edge(side) - edge;
        println!("the line went {moved} px of {px}");
        if moved.abs_diff(px) > 4 {
            strip.bad.push(format!("{name}: the line went {moved} px"));
        }
    }
    drop(apps);
    assert!(strip.bad.is_empty(), "{:#?}", strip.bad);
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about 20 seconds"]
fn a_strip_moves_as_one_piece_beside_another_display() {
    goes_its_way(false, 0);
}

/// At the free end, one can see windows below the bar if it lets something through. They move
/// there as well.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about 20 seconds"]
fn a_strip_moves_as_one_piece_below_the_bars() {
    goes_its_way(false, 16);
}

#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about 20 seconds"]
fn a_strip_moves_as_one_piece_below_another_display() {
    goes_its_way(true, 0);
}

/// The user saves the other style in Settings while windows are open, and goes back again.
#[test]
#[ignore = "films small nonactivating windows on a Windows 11 x64 desktop for about ten seconds"]
fn windows_glide_when_the_style_changes() {
    let mut strip = Strip::new(false, 0);
    let saves = |stage: &mut Stage, config: MotionConfig| {
        let session = &mut stage.session;
        let motion = session.config.motion;
        let config = Arc::new(MotionConfig { motion, ..config });
        let before = std::mem::replace(&mut session.config, config);
        session.stop_motion();
        let now = session.now();
        session.follow_layout(&before.layout, now).unwrap();
    };
    let niri = MotionConfig::clone(&strip.stage.session.config);
    saves(&mut strip.stage, MotionConfig::default());
    let mut apps = Vec::new();
    for color in COLORS {
        apps.push(strip.stage.open(color));
        strip.stage.run_for(900);
        strip.look.order.push(color);
    }
    let area = strip.stage.area;
    let mut bad = Vec::new();
    for (name, config) in [
        ("1 columns", niri.clone()),
        ("2 tiles", MotionConfig::default()),
        ("3 columns", niri),
    ] {
        let is_strip = config.layout.style == crate::config::LayoutStyle::Niri;
        let shots = strip.stage.film(700, |stage| saves(stage, config));
        strip.stage.run_for(300);
        let mut faults = Vec::new();
        for (i, &color) in COLORS.iter().enumerate() {
            // How much of a window one sees.
            let sizes = amounts(&shots, color);
            let (from, to) = (sizes[0].1, sizes[sizes.len() - 1].1);
            let what = format!("{name}, {i}");
            println!("{what}: {from} to {to} pixels");
            if from.min(to) > 0 {
                let sizes: Vec<_> = sizes
                    .iter()
                    .map(|&(ms, n)| (ms, Some(n as i32 / 500)))
                    .collect();
                faults.extend(check_way(&what, &sizes));
            } else if let Some(pair) = sizes.windows(2).find(|pair| {
                // One that leaves the display fades. It must not come back, or vanish again.
                let (before, now) = (pair[0].1, pair[1].1);
                let (less, more) = if to > from {
                    (before, now)
                } else {
                    (now, before)
                };
                less > more + 900
            }) {
                faults.push(format!("{what}: turns around at {:.0} ms", pair[1].0));
            }
        }
        let (at, last) = &shots[shots.len() - 1];
        if is_strip {
            faults.extend(strip.look.wrong(*at, last));
        }
        let other = |px: &[u32]| crop(px, area, strip.look.other);
        let page = |&&p: &&u32| COLORS.contains(&(p & 0xff_ffff));
        let foreign = each(&shots, |s| other(&s.1).iter().filter(page).count());
        if let Some(i) = foreign.iter().position(|&n| n > 0) {
            faults.push(format!("{:.0} ms: something is next door", shots[i].0));
        }
        let all = std::env::var_os("MOTIONWM_FILM_ALL").is_some();
        for (at, px) in shots.iter().filter(|_| all || !faults.is_empty()) {
            save(&format!("{name}-{at:04.0}"), px, area);
        }
        bad.extend(faults);
    }
    drop(apps);
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The displays of this PC have a frame around them, different scales, and one has HDR. So this
/// only reads a line of pixels that crosses both of them.
#[test]
#[ignore = "covers both displays for about fifteen seconds"]
fn a_strip_fits_the_displays_of_this_pc() {
    let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let config = niri("[motion]\nrenderer = \"hybrid\"");
    let displays = inspect_displays(config.gap_config()).unwrap().displays;
    let Some(main) = displays.iter().position(|d| d.is_primary) else {
        return;
    };
    let screens: Vec<_> = displays.iter().map(|d| d.monitor_rect).collect();
    let area = displays[main].work_rect;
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
        area,
        home: area,
        _desktop: App::backdrop(Rect::new(0, 0, 1, 1)),
    };
    let left = screens.iter().map(|r| r.x).min().unwrap();
    let right = screens.iter().map(|r| r.right()).max().unwrap();
    let line = Rect::new(left, area.y + area.height / 2, right - left, 1);
    let read = move || Camera::still(line);
    // What a color looks like there.
    let look = |at: i32, px: &[u32]| px[(at - left) as usize] & 0xff_ffff;
    let mut apps = Vec::new();
    let mut looks = Vec::new();
    for color in COLORS {
        apps.push(stage.open(color));
        stage.run_for(900);
        let rect = apps[apps.len() - 1].rect();
        looks.push(look(rect.x + rect.width / 2, &read()));
    }
    let ids: Vec<_> = (1..=apps.len() as u32).map(WindowId).collect();
    let mut bad = Vec::new();
    let focus = |direction| ManagerCommand::FocusDirection { direction };
    let scroll = |steps| ManagerCommand::ScrollStrip {
        monitor: main,
        steps,
    };
    for (name, command) in [
        ("01 wider", ManagerCommand::Column(ColumnChange::NextWidth)),
        ("02 back", focus(Direction::Left)),
        ("03 back", focus(Direction::Left)),
        ("04 wider", ManagerCommand::Column(ColumnChange::NextWidth)),
        ("05 back", focus(Direction::Left)),
        ("06 to the end", scroll(9)),
        ("07 to the start", scroll(-9)),
        ("08 on", focus(Direction::Right)),
    ] {
        stage.does(command);
        let begun = Instant::now();
        let mut reads = 0;
        while begun.elapsed() < Duration::from_millis(500) {
            stage.turn();
            let px = read();
            reads += 1;
            let elsewhere = screens.iter().filter(|&&s| s != screens[main]);
            for screen in elsewhere {
                let seen = (screen.x..screen.right()).find(|&x| looks.contains(&look(x, &px)));
                if let Some(x) = seen {
                    bad.push(format!(
                        "{name}: something is at {x} after {:?}",
                        begun.elapsed()
                    ));
                }
            }
        }
        stage.run_for(300);
        let px = read();
        let strips = stage.session.controller.model().strips();
        let mut seen = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let tile = strips.tiles.iter().find(|t| t.window == *id).unwrap().rect;
            let from = tile.x.max(area.x) + EDGE;
            let until = tile.right().min(area.right()) - EDGE;
            if from >= until {
                continue;
            }
            // The focused window throws a shadow on its neighbors.
            let is_page = |&x: &i32| is_color(look(x, &px), looks[i]);
            let wrong = (from..until).filter(|x| !is_page(x)).count();
            seen.push((i, from - EDGE, until + EDGE, wrong));
            if wrong > 0 {
                bad.push(format!("{name}: {wrong} pixels of {i} are wrong"));
            }
        }
        println!("{name}: {reads} looks, columns {seen:?}");
    }
    drop(apps);
    drop(backdrops);
    bad.truncate(12);
    assert!(bad.is_empty(), "{bad:#?}");
}
