//! Motion on displays that scroll.
//!
//! Columns come in from outside of the display and leave it, together with those that one
//! sees. So a motion has to know the places of all tiles of a strip. Some of these lie over
//! another display, which must not show them, so each tile knows the display it belongs to.

use std::collections::HashMap;

use super::Controller;
use crate::layout::{Rect, SplitAxis, TilePlacement, WindowId};
use crate::model::{ModelTransition, Strips};
use crate::timeline::{MotionTimeline, Pose, TrackTarget, TransitionKind};
use crate::win32::PlatformBackend;

/// What a motion has to know about the strips that it moves.
#[derive(Default)]
pub(super) struct StripMotion {
    /// The area of the only display that shows a tile.
    homes: HashMap<WindowId, Rect>,
    /// Tiles that come into a motion that runs already. Each one keeps its distance to a
    /// neighbor.
    followers: Vec<(WindowId, WindowId)>,
}

impl StripMotion {
    pub fn has(&self, window: WindowId) -> bool {
        self.homes.contains_key(&window)
    }

    pub fn apply(&self, timeline: &mut MotionTimeline) {
        timeline.set_homes(|window| self.homes.get(&window).copied());
        for &(window, leader) in &self.followers {
            timeline.follow(window, leader);
        }
    }
}

/// The place of one workspace next to another one, along an axis.
pub(super) fn offset(axis: SplitAxis, px: i32) -> (i32, i32) {
    match axis {
        SplitAxis::Horizontal => (px, 0),
        SplitAxis::Vertical => (0, px),
    }
}

/// How far the workspaces of a display move when one takes the place of another. A strip can
/// reach out of the display, and the two must not lie on each other. The new one comes from the
/// end of the axis if `direction` is positive.
pub(super) fn slide_offset(
    transition: &ModelTransition,
    monitor: usize,
    area: Rect,
    (direction, axis): (i32, SplitAxis),
) -> (i32, i32) {
    let (start, end) = area.span(axis);
    let reach = |tiles: &[TilePlacement], strips: &Strips, at_end: bool| {
        let on_strip = |p: &&TilePlacement| strips.on(monitor).any(|t| t.window == p.window);
        let over = tiles.iter().filter(on_strip).map(|p| {
            let (from, to) = p.rect.span(axis);
            if at_end { to - end } else { start - from }
        });
        over.max().unwrap_or(0).max(0)
    };
    let leaving = reach(&transition.before, &transition.strips_before, direction > 0);
    let coming = reach(&transition.after, &transition.strips_after, direction < 0);
    offset(axis, direction * (end - start + leaving + coming))
}

fn moved(track: &TrackTarget) -> (i32, i32) {
    let (from, to) = (track.start.rect, track.end.rect);
    (from.x - to.x, from.y - to.y)
}

impl<B: PlatformBackend> Controller<B> {
    /// The transition with everything that moves on strips: all tiles of one that scrolls, and
    /// the pictures of windows at the edge of a display.
    pub(super) fn with_strips(
        &self,
        transition: &ModelTransition,
        kind: TransitionKind,
    ) -> (ModelTransition, StripMotion) {
        let mut seen = transition.clone();
        let mut motion = StripMotion::default();
        let (before, after) = (&transition.strips_before, &transition.strips_after);
        for monitor in 0..self.model.monitor_count() {
            let Some(area) = self.model.monitor_spec(monitor).map(|m| m.work_rect) else {
                continue;
            };
            let scrolls = shows_the_same(before, after, monitor);
            for (strips, tiles) in [(before, &mut seen.before), (after, &mut seen.after)] {
                let more: Vec<_> = strips
                    .on(monitor)
                    .filter(|t| scrolls || strips.is_picture(t.window))
                    .filter(|_| scrolls || kind != TransitionKind::MonitorTransfer)
                    .filter(|t| !tiles.iter().any(|p| p.window == t.window))
                    .copied()
                    .collect();
                tiles.extend(more);
            }
            let is_away = |tiles: &[TilePlacement], strips: &Strips, window| {
                let tile = tiles.iter().find(|p| p.window == window);
                tile.is_some_and(|p| {
                    p.monitor != monitor || !strips.on(monitor).any(|t| t.window == window)
                })
            };
            for tile in before.on(monitor).chain(after.on(monitor)) {
                let window = tile.window;
                let is_picture = before.is_picture(window) || after.is_picture(window);
                if (scrolls || is_picture)
                    && !is_away(&seen.before, before, window)
                    && !is_away(&seen.after, after, window)
                {
                    motion.homes.insert(window, area);
                }
            }
        }
        (seen, motion)
    }

    /// Lets the tiles of each strip move as one piece, also if some of them come in only now,
    /// and leaves out those that nobody sees on their way.
    pub(super) fn keep_strips_together(
        &self,
        tracks: &mut Vec<TrackTarget>,
        transition: &ModelTransition,
        motion: &mut StripMotion,
        now_ns: u64,
    ) {
        let (before, after) = (&transition.strips_before, &transition.strips_after);
        for monitor in 0..self.model.monitor_count() {
            if !shows_the_same(before, after, monitor) {
                continue;
            }
            // How far each tile still has to go in the motion that runs.
            let place = |window| before.on(monitor).position(|t| t.window == window);
            let slots = [(0, false), (monitor + 1, true)];
            let mut running: Vec<(usize, WindowId, Pose, bool)> = Vec::new();
            for (slot, slides) in slots {
                for (window, pose, _) in self.previews[slot].timeline.unfinished(now_ns) {
                    let known = running.iter().any(|r| r.1 == window);
                    if let Some(at) = place(window).filter(|_| !known) {
                        running.push((at, window, pose, slides));
                    }
                }
            }
            let old: Vec<_> = before.on(monitor).collect();
            for track in tracks.iter_mut() {
                let window = track.window;
                let Some(at) = place(window).filter(|_| motion.has(window)) else {
                    continue;
                };
                if let Some(&(_, _, pose, _)) = running.iter().find(|r| r.1 == window) {
                    if pose.alpha == 255 {
                        track.start = pose;
                    }
                    continue;
                }
                let next = running.iter().min_by_key(|r| r.0.abs_diff(at));
                if let Some(&(there, leader, pose, slides)) = next {
                    let rest = old[there].rect;
                    let (dx, dy) = (pose.rect.x - rest.x, pose.rect.y - rest.y);
                    track.start = track.start.shifted(dx, dy);
                    if !slides {
                        motion.followers.push((window, leader));
                    }
                }
            }
            // A new column comes along with the one before it.
            let new: Vec<_> = after.on(monitor).map(|t| t.window).collect();
            for (i, &window) in new.iter().enumerate() {
                if place(window).is_some() {
                    continue;
                }
                let is_old = |w: &&WindowId| place(**w).is_some();
                let neighbor = new[..i].iter().rev().find(is_old);
                let neighbor = neighbor.or_else(|| new[i + 1..].iter().find(is_old));
                let shift = neighbor
                    .and_then(|w| tracks.iter().find(|t| t.window == *w))
                    .map(moved);
                if let Some((dx, dy)) = shift
                    && let Some(track) = tracks.iter_mut().find(|t| t.window == window)
                    && track.start.alpha == 0
                {
                    track.start = track.start.shifted(dx, dy);
                }
            }
            let area = self.model.monitor_spec(monitor).map(|m| m.work_rect);
            let here = |t: &TrackTarget| motion.homes.get(&t.window).copied() == area;
            let other_active_here = |t: &TrackTarget| {
                !here(t)
                    && area.is_some()
                    && is_seen(t, area)
                    && (t.start != t.end || !transition.before.iter().any(|b| b.window == t.window))
            };
            let is_still = !tracks
                .iter()
                .any(|t| (here(t) && is_seen(t, area) && t.start != t.end) || other_active_here(t));
            tracks.retain(|t| !here(t) || (!is_still && is_seen(t, area)));
        }
    }

    /// Tiles of another display that go on keep the display that they belong to.
    pub(super) fn keep_homes(&self, tracks: &[TrackTarget], motion: &mut StripMotion) {
        let timeline = &self.previews[0].timeline;
        for track in tracks {
            if let Some(home) = timeline.strip_of(track.window) {
                motion.homes.entry(track.window).or_insert(home);
            }
        }
    }
}

/// Whether a display shows the same strip before and after.
fn shows_the_same(before: &Strips, after: &Strips, monitor: usize) -> bool {
    let workspace = |strips: &Strips| strips.on(monitor).next().map(|t| t.workspace);
    workspace(before).is_some() && workspace(before) == workspace(after)
}

/// Whether a tile passes the display on its way.
fn is_seen(track: &TrackTarget, area: Option<Rect>) -> bool {
    let (a, b) = (track.start.rect, track.end.rect);
    let way = Rect::from_ltrb(
        a.left().min(b.left()),
        a.top().min(b.top()),
        a.right().max(b.right()),
        a.bottom().max(b.bottom()),
    );
    area.is_none_or(|area| area.overlaps(way))
}
