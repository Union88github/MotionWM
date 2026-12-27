//! The parts of a picture that are cut into cells: all of it, and strips where a window grows.

use super::{EDGE_STRIPS, PART_STRIPS, STRIP_CELLS, STRIPS};

/// Samples keep away from the border of a window.
const MARGIN_PX: u32 = 4;
/// A window that grows by less has no strip. Only the last line of its page tells whether the
/// app has drawn that much.
pub(super) const LEAST_GROWTH_PX: u32 = 3;
/// How far that line is from another one that shows how the page looks beside it.
const BESIDE_PX: u32 = 3;
/// In a window that grows by more, the strip lies at the new edge, and there is a second one
/// at the old edge.
const WIDE_GROWTH_PX: u32 = 300;
/// What Windows or an app without a browser's bars draws above its page, in logical pixels.
const TITLE_LOGICAL_PX: u32 = 48;
/// The corners of a window are round.
const ROUND_LOGICAL_PX: u32 = 10;
/// Beside such a corner is a status bar or a side bar, if there is one.
const BAR_LOGICAL_PX: u32 = 8;

/// Start, length, and the first and the last pixel for a sample, all on one axis.
type Axis = [u32; 4];

/// `grid.hlsl` has the same struct.
#[repr(C)]
#[derive(Copy, Clone, Eq, PartialEq, Default, Debug)]
pub(super) struct Zone {
    /// Left, top, width and height. A zone that is not there has no size.
    area: [u32; 4],
    /// The first and the last column and row that a sample can have.
    within: [u32; 4],
}

impl Zone {
    fn new(x: Axis, y: Axis) -> Self {
        Self {
            area: [x[0], y[0], x[1], y[1]],
            within: [x[2], x[3], y[2], y[3]],
        }
    }

    pub fn exists(&self) -> bool {
        self.area[2] > 0
    }

    /// One of two by two samples in a cell of this strip. The cells of a strip at the right
    /// lie below each other.
    pub fn strip_sample(&self, is_right: bool, cell: u32, (dx, dy): (u32, u32)) -> (u32, u32) {
        let place = |axis: usize, is_long: bool, i: u32| {
            let (start, length) = (self.area[axis], self.area[axis + 2]);
            let edge = |cell: u32| start + cell * length / STRIP_CELLS as u32;
            let (from, to) = if is_long {
                (edge(cell), edge(cell + 1))
            } else {
                (start, start + length)
            };
            let [least, most] = [self.within[axis * 2], self.within[axis * 2 + 1]];
            (from + (i * 2 + 1) * (to - from) / 4).max(least).min(most)
        };
        (place(0, !is_right, dx), place(1, is_right, dy))
    }
}

/// The whole picture, and the strips for a window that grows from `old` to `new`, one at the
/// right and one at the bottom of every kind. A picture has at least one pixel, and no size
/// from `before` is larger. The last pixels at both edges belong to the `frame` of the window.
/// The last kinds are only there if the page of the window is followed, which has this scale.
pub(super) fn zones(
    before: Before,
    (w, h): (u32, u32),
    frame: (u32, u32),
    page_dpi: Option<u32>,
) -> [Zone; 1 + STRIPS] {
    let old = before.painted;
    let mut zones = [Zone::default(); 1 + STRIPS];
    zones[0] = Zone::new(whole(w), whole(h));
    let kinds = strips(old.0, w, frame.0).into_iter();
    for (pair, (x, y)) in zones[1..]
        .chunks_mut(2)
        .zip(kinds.zip(strips(old.1, h, frame.1)))
    {
        let both = [
            x.map(|x| Zone::new(x, along(h))),
            y.map(|y| Zone::new(along(w), y)),
        ];
        pair.copy_from_slice(&both.map(Option::unwrap_or_default));
    }
    if let Some(dpi) = page_dpi {
        let px = |logical: u32| logical * dpi.max(96) / 96;
        let (title, round) = (px(TITLE_LOGICAL_PX), px(ROUND_LOGICAL_PX));
        let (rows, columns) = (between(title, h, round), between(round, w, round));
        let bar = px(BAR_LOGICAL_PX);
        let parts = |of: fn((u32, u32)) -> u32| {
            let [painted, last, now, frame] = [old, before.last, (w, h), frame].map(of);
            let after_last = new_part(last, now, frame).filter(|_| last != painted);
            [new_part(painted, now, frame), after_last]
        };
        let (right, bottom) = (parts(|size| size.0), parts(|size| size.1));
        let sizes = zones[1 + EDGE_STRIPS..].chunks_mut(PART_STRIPS);
        for (zones, (x, y)) in sizes.zip(right.into_iter().zip(bottom)) {
            if let (Some([part, page, across]), Some(rows)) = (x, rows) {
                let low = band(h - round - bar, h - round);
                (zones[0], zones[2]) = (Zone::new(part, rows), Zone::new(page, rows));
                zones[5] = Zone::new(across, low);
            }
            if let (Some([part, page, across]), Some(columns)) = (y, columns) {
                let left = band(round, round + bar);
                (zones[1], zones[3]) = (Zone::new(columns, part), Zone::new(columns, page));
                zones[4] = Zone::new(left, across);
            }
        }
    }
    zones
}

/// The sizes that a window had before.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Before {
    /// The app has painted this one last. Everything beyond that can still be empty.
    pub painted: (u32, u32),
    /// The one right before. The app can have painted that without anybody seeing it.
    pub last: (u32, u32),
}

impl From<(u32, u32)> for Before {
    fn from(size: (u32, u32)) -> Self {
        Self {
            painted: size,
            last: size,
        }
    }
}

/// All of the part by which a window has grown, the line where its page ended before, and a
/// few pixels on both sides of the old edge, one for each cell.
fn new_part(old: u32, new: u32, frame: u32) -> Option<[Axis; 3]> {
    let half = STRIP_CELLS as u32 / 2;
    let (page, by) = (new.saturating_sub(frame), new.saturating_sub(old));
    let is_there = (LEAST_GROWTH_PX..=WIDE_GROWTH_PX).contains(&by) && page > old && old > half;
    is_there.then(|| {
        let ended = old - (frame + BESIDE_PX).min(half);
        let across = [old - half, half * 2, old - half, page - 1];
        [band(old, page), band(ended, ended + 1), across]
    })
}

/// The long side of a strip without so much at both ends. A small window has none.
fn between(from: u32, size: u32, end: u32) -> Option<Axis> {
    let to = size.saturating_sub(end);
    (to >= from + STRIP_CELLS as u32).then(|| band(from, to))
}

/// The new part and its beginning, and then three lines: the last one of the page, the
/// outermost one of the frame, and one of the page beside the first.
fn strips(old: u32, new: u32, frame: u32) -> [Option<Axis>; EDGE_STRIPS / 2] {
    let page = new.saturating_sub(frame);
    let lines = [
        page.wrapping_sub(1),
        new - 1,
        page.wrapping_sub(1 + BESIDE_PX),
    ];
    let [last, outermost, beside] = lines.map(|at| {
        let is_there = new > old && page > BESIDE_PX;
        is_there.then(|| band(at, at + 1))
    });
    [outer(old, new), seam(old, new), last, outermost, beside]
}

fn whole(size: u32) -> Axis {
    let last = size - 1;
    let most = if last > MARGIN_PX {
        last - MARGIN_PX
    } else {
        last
    };
    [0, size, MARGIN_PX.min(last), most]
}

/// The long side of a strip, without its ends.
fn along(size: u32) -> Axis {
    let pad = if size >= 64 {
        size / 16
    } else {
        MARGIN_PX.min(size / 4)
    };
    [pad, size - pad * 2, pad, size - 1 - pad]
}

fn band(from: u32, to: u32) -> Axis {
    [from, to - from, from, to - 1]
}

/// What is new, or the outer end of it.
fn outer(old: u32, new: u32) -> Option<Axis> {
    let by = new - old;
    if by < LEAST_GROWTH_PX {
        return None;
    }
    let inset = match by {
        0..=180 => MARGIN_PX.min(by / 4),
        181..=WIDE_GROWTH_PX => MARGIN_PX.max(by / 16).min(16),
        _ => 8,
    };
    let to = new - inset;
    let from = if by > WIDE_GROWTH_PX {
        old.max(to.saturating_sub((by / 5).min(160)))
    } else {
        old
    };
    Some(band(from, to))
}

/// The part next to the old edge, where a page that is too small ends.
fn seam(old: u32, new: u32) -> Option<Axis> {
    let by = new - old;
    (by > WIDE_GROWTH_PX).then(|| {
        let from = old + 8;
        band(from, (from + (by / 4).min(200)).min(new - 8))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sample_of_a_strip_is_new_and_inside() {
        for size in [4u32, 63, 64, 700, 1700] {
            for old in (0..=size).step_by(7) {
                let grown = [(old, size), (size, old)];
                for (old_w, old_h) in grown {
                    let before = (old_w, old_h).into();
                    let all = zones(before, (size, size), (1, 2), Some(120));
                    let is_new = |i: &usize| (1..5).contains(i) || (11..13).contains(i);
                    let areas = all.iter().enumerate().filter(|(i, _)| is_new(i));
                    for (i, zone) in areas.filter(|(_, zone)| zone.exists()) {
                        let is_right = i % 2 == 1;
                        for cell in 0..STRIP_CELLS as u32 {
                            for at in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                                let (x, y) = zone.strip_sample(is_right, cell, at);
                                assert!(x < size && y < size, "{zone:?}");
                                assert!(if is_right { x >= old_w } else { y >= old_h });
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn only_a_window_that_grows_has_strips() {
        let there = |old, new| {
            let all = zones(Before::from(old), new, (1, 1), None);
            let kinds: Vec<_> = all[1..].chunks(2).map(|z| [z[0], z[1]]).collect();
            [0, 1, 2, 3, 4].map(|kind| kinds[kind].map(|zone| zone.exists()))
        };
        let (none, right, both) = ([false; 2], [true, false], [true; 2]);
        assert_eq!(there((900, 700), (900, 700)), [none; 5]);
        assert_eq!(
            there((899, 698), (900, 700)),
            [none, none, both, both, both]
        );
        assert_eq!(
            there((897, 700), (900, 700)),
            [right, none, right, right, right]
        );
        assert_eq!(there((599, 397), (900, 700)), [both; 5]);
    }

    #[test]
    fn the_last_line_of_a_page_is_beside_the_frame() {
        for (frame, by) in [((1, 1), 1), ((1, 2), 2), ((2, 1), 40), ((3, 2), 600)] {
            let all = zones((900 - by, 700 - by).into(), (900, 700), frame, None);
            let [right, bottom] = [5, 6].map(|first| [0, 2, 4].map(|kind| all[first + kind]));
            for cell in 0..STRIP_CELLS as u32 {
                for at in [(0, 0), (1, 1)] {
                    let x = right.map(|line| line.strip_sample(true, cell, at).0);
                    assert_eq!(x, [899 - frame.0, 899, 896 - frame.0]);
                    let y = bottom.map(|line| line.strip_sample(false, cell, at).1);
                    assert_eq!(y, [699 - frame.1, 699, 696 - frame.1]);
                }
            }
        }
        for size in 1..12 {
            let is_there = zones((size - 1, 1).into(), (size, 1), (2, 2), None)[5].exists();
            assert_eq!(is_there, size > 5, "{size}");
        }
    }

    #[test]
    fn a_small_new_part_is_looked_at_from_the_title_bar_to_the_lower_edge() {
        let kinds = |old: (u32, u32), dpi| {
            let all = zones(old.into(), (900, 700), (2, 1), dpi);
            assert!(all[17..].iter().all(|zone| !zone.exists()));
            [11, 12, 13, 14].map(|i| all[i].exists().then_some(all[i].within))
        };
        assert_eq!(kinds((882, 660), None), [None; 4]);
        let [right, below, before, above] = kinds((882, 660), Some(120)).map(Option::unwrap);
        assert_eq!(right, [882, 897, 60, 687]);
        assert_eq!(before, [877, 877, 60, 687]);
        assert_eq!(below, [12, 887, 660, 698]);
        assert_eq!(above, [12, 887, 656, 656]);
        // The lines across the old edges, where a side bar and a status bar are.
        let all = zones((882, 660).into(), (900, 700), (2, 1), Some(120));
        assert_eq!(all[15].within, [12, 21, 652, 698]);
        assert_eq!(all[16].within, [874, 897, 678, 687]);
        let columns = [0, 7, 8, 15].map(|cell| all[16].strip_sample(false, cell, (0, 0)).0);
        assert_eq!(columns, [874, 881, 882, 889]);
        let small = zones((896, 700).into(), (900, 700), (2, 1), Some(120));
        let columns = [7, 8, 9, 10].map(|cell| small[16].strip_sample(false, cell, (0, 0)).0);
        assert_eq!(columns, [895, 896, 897, 897]);
        // Too little, too much, and nothing at all.
        assert_eq!(kinds((898, 399), Some(120)), [None; 4]);
        assert_eq!(kinds((900, 700), Some(120)), [None; 4]);
        // The window had another size in between, but only one axis has changed.
        let steps = Before {
            painted: (700, 700),
            last: (882, 700),
        };
        let all = zones(steps, (900, 700), (2, 1), Some(120));
        let left = [11, 13, 16, 17, 19, 22].map(|i| all[i].within[0]);
        assert_eq!(left, [700, 695, 692, 882, 877, 874]);
        assert!([12, 14, 15, 18, 20, 21].iter().all(|&i| !all[i].exists()));
        for size in 1..90 {
            let all = zones((size - 1, 1).into(), (size, size), (1, 1), Some(168));
            assert!(all[1..].iter().all(|zone| {
                let [left, right, top, low] = zone.within;
                left <= right && right < size && top <= low && low < size
            }));
        }
    }
}
