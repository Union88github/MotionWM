//! The overlay gets ready before anything moves. Its tiles show the resting windows as they are.
//!
//! - **Before a command.** The key that starts one goes down some time ahead. New tiles take a
//!   refresh until DWM has them, and these have that behind them. So the motion begins with the
//!   next frame.
//! - **Before a new window shows up.** Windows shows it at the place where its app has put it,
//!   for a frame or two, until its tile covers it. So the overlay comes first, and the window
//!   opens behind it.

use super::others::{Looks, Surroundings, show_live};
use super::*;
use crate::win32::order::WindowOrder;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

/// How long an overlay that nobody needed keeps its tiles.
const KEEP_NS: u64 = 10_000_000_000;
/// Windows shows a new window after about 50 ms, and has zoomed it in 245 ms later.
const ZOOM_NS: u64 = 320_000_000;

/// The state of an overlay that waits for something to move.
#[derive(Clone, Eq, PartialEq, Debug)]
pub(super) enum StandBy {
    /// Its tiles are ready, and it is hidden. They look like the display as long as that is
    /// like this.
    Ready(Scene),
    /// It lies above the windows, at the latest until then.
    Shown { until_ns: u64 },
}

/// What one sees on a display.
#[derive(Clone, Eq, PartialEq, Debug)]
pub(super) struct Scene {
    /// From front to back.
    windows: Vec<(isize, Rect)>,
    /// The one of them that the user works in.
    active: Option<isize>,
}

/// A window that has not shown up yet.
#[derive(Copy, Clone)]
pub(super) struct Made {
    at_ns: u64,
    zooms: bool,
}

impl MonitorStage {
    pub(super) fn stands_by(&self) -> bool {
        matches!(self.stand_by, Some(StandBy::Shown { .. }))
    }

    /// The windows that the overlay hides.
    fn scene(&self, order: &WindowOrder) -> Scene {
        let below = order.below(self.surface.raw_handle()).iter().copied();
        let seen = below
            .filter(|&h| Win32Backend::draws_on(h, self.place) && !Win32Backend::is_cloaked(h));
        let windows: Vec<_> = seen
            .filter_map(|h| Some((h, Win32Backend::raw_window_rect(h)?)))
            .collect();
        let active = unsafe { GetForegroundWindow() }.0 as isize;
        Scene {
            active: windows.iter().map(|w| w.0).find(|&h| h == active),
            windows,
        }
    }

    /// Adds a tile that shows its window as it is, with this place and this frame.
    fn attach_resting(
        &mut self,
        dev: &SharedCompositorDevice,
        looks: Looks<'_>,
        (window, hwnd): (WindowId, isize),
        [place, frame]: [Rect; 2],
        is_focused: bool,
    ) -> Option<()> {
        let pid = Win32Backend::current_pid(hwnd)?;
        let look = super::prepare::frame_look(
            looks.known,
            looks.config,
            (self.scale, self.area),
            (window, Some(hwnd), [frame; 2]),
            is_focused,
        );
        let node = match self.nodes.entry(window) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(WindowNode::new(window, &dev.gpu, &dev.dcomp).ok()?)
            }
        };
        node.hwnd = hwnd;
        node.pid = pid;
        let around = Surroundings {
            overlay: self.surface.raw_handle(),
            layer: &self.tiles_layer,
            area: self.area,
            dpi: self.scale.dpi_x,
        };
        let rest = Pose::opaque(place);
        let looks = (looks.skins, look);
        show_live(dev, &around, node, looks, (rest, rest), frame).ok()
    }

    /// Whether the tiles of this hidden stage look like the display does now.
    pub(super) fn is_ready(&self, order: &WindowOrder) -> bool {
        matches!(&self.stand_by, Some(StandBy::Ready(then)) if *then == self.scene(order))
    }
}

impl HybridCompositor {
    /// Whether tiles are on screen that do not look like their windows.
    pub(super) fn is_busy(&self) -> bool {
        self.stages.iter().any(|s| s.visible && !s.stands_by())
    }

    /// Builds the tiles of windows that rest on a display. The overlay stays hidden until
    /// [`Self::raise_stand_by`]. Those that are `away` on other workspaces, or further along a
    /// strip, wait beside the display. One that is cut off at an edge has its place there.
    /// Returns false if the overlay cannot look like the display does now.
    pub fn stand_by(
        &mut self,
        area: Rect,
        windows: &[(WindowId, isize, Rect)],
        away: &[(WindowId, isize, Option<Rect>)],
        focused: Option<WindowId>,
        now_ns: u64,
    ) -> bool {
        let edges = self.edge_windows();
        let mut stages = self.stages.iter_mut();
        let Some(stage) = stages.find(|s| s.area == area && !s.visible) else {
            return false;
        };
        let mut order = WindowOrder::now();
        if stage.is_ready(&order) {
            stage.empty_at_ns = Some(now_ns.saturating_add(KEEP_NS));
            return true;
        }
        // A game that fills the display would run through the overlay. A floating window can
        // lie in front of it.
        let mut tiles: Vec<_> = windows.iter().map(|w| w.1).collect();
        tiles.retain(|&hwnd| !Win32Backend::is_topmost(hwnd));
        if order.hides(&tiles, stage.screen) {
            return false;
        }
        stage.renew_wallpaper(&self.dev);
        // Without a wallpaper, the overlay would not hide anything between the tiles.
        if stage.wallpaper.is_none() {
            return false;
        }
        stage.clear_tiles();
        let backend = Win32Backend::new();
        let mut looks = Looks {
            known: &mut self.edge_fills,
            skins: &mut self.frame_skins,
            config: &self.config,
        };
        let mut built = windows.iter().all(|&(window, hwnd, rect)| {
            backend.extended_frame_bounds(hwnd) == Some(rect)
                && backend.is_uncloaked(hwnd)
                && stage
                    .attach_resting(
                        &self.dev,
                        looks.reborrow(),
                        (window, hwnd),
                        [rect; 2],
                        focused == Some(window),
                    )
                    .is_some()
        });
        if built {
            let expected = &self.expected;
            // Without a dialog that lies above the tiles, the overlay would show.
            built = stage.attach_others(&self.dev, looks.reborrow(), &mut order, |hwnd| {
                windows.iter().any(|w| w.1 == hwnd)
                    || expected.contains_key(&hwnd)
                    || edges.contains(&hwnd)
            });
            // A new live picture is empty in its first frame. Those that are missing here only
            // cost the time that it takes.
            for &(window, hwnd, place) in away {
                let frame = backend.extended_frame_bounds(hwnd);
                let mut is_there = false;
                if let Some(frame) = frame.filter(|&r| stage.area.overlaps(r))
                    && Win32Backend::is_shown(hwnd)
                {
                    // Not even its shadow lies on the display there.
                    let x = stage.area.right() + shadow_reach(stage.scale.dpi_x);
                    let at = [place.unwrap_or(Rect { x, ..frame }), frame];
                    let tile = (window, hwnd);
                    let tile = stage.attach_resting(&self.dev, looks.reborrow(), tile, at, false);
                    is_there = tile.is_some();
                }
                built &= is_there || place.is_none();
            }
            // All of them rest, so they lie in their own order. A floating window can lie above
            // the focused one.
            stage.finish_attachment(&self.dev, &order, None, now_ns);
        }
        if built {
            stage.stand_by = Some(StandBy::Ready(stage.scene(&order)));
        }
        stage.empty_at_ns = Some(now_ns.saturating_add(if built { KEEP_NS } else { 0 }));
        let _ = unsafe { self.dev.dcomp.Commit() };
        self.stood_by_at_ns = self.origin.elapsed().as_nanos() as u64;
        built
    }

    /// Puts the overlay above the windows, if its tiles are ready and still right. The next
    /// motion on this display goes on from there. Without one, it leaves at `until_ns`.
    pub fn raise_stand_by(&mut self, area: Rect, until_ns: u64) -> bool {
        let Some(stage) = self.stages.iter_mut().find(|s| s.area == area) else {
            return false;
        };
        if let Some(StandBy::Shown { until_ns: before }) = &mut stage.stand_by {
            *before = until_ns.max(*before);
            return true;
        }
        if !stage.is_ready(&WindowOrder::now()) {
            return false;
        }
        // DWM needs a moment for new pictures. Without them, the overlay would be empty.
        let now_ns = self.origin.elapsed().as_nanos() as u64;
        if now_ns.saturating_sub(self.stood_by_at_ns) < 2 * MAX_LATCH_NS
            && unsafe { self.dev.dcomp.WaitForCommitCompletion() }.is_err()
        {
            return false;
        }
        stage.show();
        stage.empty_at_ns = None;
        stage.stand_by = Some(StandBy::Shown { until_ns });
        true
    }

    /// Shows the displays on which something is about to move, if their overlays are ready.
    /// They look like the windows, so nobody sees how long the motion still takes to begin.
    /// Whatever moves stays on its `home`, if there is one.
    pub(super) fn raise_ready(&mut self, home: Option<Rect>, targets: &[TrackTarget], now_ns: u64) {
        let is_affected = |area: Rect| {
            let mut ways = targets.iter().map(|t| [t.start.rect, t.end.rect]);
            home.map_or_else(
                || ways.any(|way| way.iter().any(|r| r.overlaps(area))),
                |home| home == area,
            )
        };
        let ready = self
            .stages
            .iter()
            .filter(|s| matches!(s.stand_by, Some(StandBy::Ready(_))) && is_affected(s.area));
        for area in ready.map(|s| s.area).collect::<Vec<_>>() {
            self.raise_stand_by(area, now_ns);
        }
    }

    /// Whether the tiles of this display could show up right now.
    #[cfg(test)]
    pub fn is_ready(&self, area: Rect) -> bool {
        let order = WindowOrder::now();
        let mut stages = self.stages.iter();
        stages.any(|s| s.area == area && !s.visible && s.is_ready(&order))
    }

    /// Where a window stands on the overlay of this display, if it is attached there.
    #[cfg(test)]
    pub(crate) fn attached_rect(&self, area: Rect, window: WindowId) -> Option<Rect> {
        let stage = self.stages.iter().find(|s| s.area == area)?;
        let node = stage.nodes.get(&window).filter(|n| n.attached_to_scene)?;
        Some(node.end_pose.rect)
    }

    /// Whether the overlay lies above this display.
    pub fn covers(&self, area: Rect) -> bool {
        self.stages.iter().any(|s| s.area == area && s.visible)
    }

    /// An app has made this window. Windows will zoom it in when it shows up, or not.
    pub fn expect_window(&mut self, hwnd: isize, zooms: bool, now_ns: u64) {
        self.expected
            .retain(|_, made| now_ns.saturating_sub(made.at_ns) < EXPECTED_NS);
        let at_ns = now_ns;
        self.expected
            .entry(hwnd)
            .and_modify(|made| made.zooms = zooms)
            .or_insert(Made { at_ns, zooms });
    }

    /// What is known about a window that has just shown up.
    pub(super) fn opening(&self, hwnd: isize, now_ns: u64) -> Opening {
        let made = self.expected.get(&hwnd);
        let age_ns = made.map(|made| now_ns.saturating_sub(made.at_ns));
        Opening {
            had_page: age_ns.is_none_or(|age| age > FIRST_PAGE_NS),
            zoomed_ns: if made.is_none_or(|made| made.zooms) {
                now_ns.saturating_add(ZOOM_NS)
            } else {
                0
            },
        }
    }
}

/// One refresh of a 60 Hz display.
const MAX_LATCH_NS: u64 = 16_700_000;
