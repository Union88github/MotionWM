//! Windows that are no tiles, like dialogs.
//!
//! The overlay lies below everything that is always on top. So a bar, a menu or a video in
//! the corner stays as it is. The overlay hides the rest, and a dialog would vanish while
//! tiles move. That is why it shows a live picture of the dialog at the same place. The same
//! goes for what lies behind the tiles, like a clock on the desktop.

use super::prepare::frame_look;
use super::stage::live_thumbnail;
use super::*;
use crate::win32::order::WindowOrder;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow, GetWindowLongW, WS_CAPTION, WS_EX_TOOLWINDOW,
    WS_THICKFRAME,
};

/// Some apps draw their shadow with thin windows, which do not come along with the tile.
pub(super) const LEAST_LOGICAL_PX: i32 = 24;
/// An outline or a shadow reaches so far beyond its window at most.
const OUTLINE_LOGICAL_PX: i32 = 32;
/// Nobody looks for these windows, so they share an id.
pub(super) const NO_TILE: WindowId = WindowId(u32::MAX);
/// Windows draws this border around windows that did not ask for a color.
const DEFAULT_BORDER_BGRA: [u8; 4] = [0x75, 0x75, 0x75, 0x66];

pub(super) struct Other {
    pub(super) node: WindowNode,
    /// Where the app has put the window.
    at: Rect,
    /// It lies below all tiles.
    pub(super) is_behind: bool,
    /// The tile of its app, if that one comes or goes with a workspace that slides.
    leader: Option<WindowId>,
}

/// What a tile needs to look like its window.
pub(super) struct Looks<'a> {
    pub known: &'a mut EdgeFills,
    pub skins: &'a mut FrameSkins,
    pub config: &'a HybridCompositorConfig,
}

impl Looks<'_> {
    pub(super) fn reborrow(&mut self) -> Looks<'_> {
        Looks {
            known: self.known,
            skins: self.skins,
            config: self.config,
        }
    }
}

/// The overlay that a tile belongs to.
pub(super) struct Surroundings<'a> {
    pub overlay: isize,
    pub layer: &'a IDCompositionVisual2,
    pub area: Rect,
    pub dpi: u32,
}

/// Adds a tile that shows its window itself. The window has this `frame` now, and it keeps
/// its size on the way.
pub(super) fn show_live(
    dev: &SharedCompositorDevice,
    around: &Surroundings<'_>,
    node: &mut WindowNode,
    (skins, look): (&mut FrameSkins, FrameLook),
    (start, end): (Pose, Pose),
    frame: Rect,
) -> Result<()> {
    let opacity = f32::from(Win32Backend::opacity(node.hwnd)) / 255.0;
    node.shape = TileTransitionShape::ConstantSize;
    node.local_path = None;
    node.see_through = (opacity, opacity);
    node.was_uncloaked = true;
    node.source_dpi = around.dpi;
    node.end_pose = end;
    // A new live picture is empty at first, so the last one stays below it. If one can see
    // through the window, both show.
    let size = |r: Rect| (r.width, r.height);
    let is_same = size(node.source_frame) == size(frame);
    let live = match node.live.take() {
        Some(last) if is_same && last.hwnd == node.hwnd => last,
        last => {
            node.live = last;
            live_thumbnail(dev, HWND(around.overlay as *mut _), node).ok_or(E_FAIL)?
        }
    };
    node.set_frame(&dev.gpu, &dev.dcomp, skins, look)?;
    node.configure_layers(
        &dev.gpu,
        &dev.dcomp,
        AuthoritativeContent::LiveWindow,
        None,
        (frame.width, frame.height),
        around.dpi,
        around.dpi,
        false,
        Some(live),
        None,
        None,
        around.area,
        start,
        end,
        frame,
    )?;
    unsafe { around.layer.AddVisual(&node.group, false, None)? };
    node.attached_to_scene = true;
    Ok(())
}

/// Whether nothing of `place` is left beside all the `covers`.
pub(super) fn is_covered_by(place: Rect, covers: impl Iterator<Item = Rect>) -> bool {
    let mut open = vec![place];
    for cover in covers {
        let beside = |part: Rect| {
            let Some(hidden) = intersect_rect(part, cover) else {
                return vec![part];
            };
            let (left, top, right, bottom) = (part.left(), part.top(), part.right(), part.bottom());
            let around = [
                Rect::from_ltrb(left, top, right, hidden.top()),
                Rect::from_ltrb(left, hidden.bottom(), right, bottom),
                Rect::from_ltrb(left, hidden.top(), hidden.left(), hidden.bottom()),
                Rect::from_ltrb(hidden.right(), hidden.top(), right, hidden.bottom()),
            ];
            around.into_iter().filter(|r| !r.is_empty()).collect()
        };
        open = open.into_iter().flat_map(beside).collect();
    }
    open.is_empty()
}

/// DWM draws a border and a shadow around these.
fn has_frame(hwnd: isize) -> bool {
    let style = unsafe { GetWindowLongW(HWND(hwnd as *mut _), GWL_STYLE) } as u32;
    style & WS_CAPTION.0 == WS_CAPTION.0 || style & WS_THICKFRAME.0 != 0
}

fn is_tool_window(hwnd: isize) -> bool {
    let style = unsafe { GetWindowLongW(HWND(hwnd as *mut _), GWL_EXSTYLE) } as u32;
    style & WS_EX_TOOLWINDOW.0 != 0
}

/// How Windows draws a window that MotionWM does not arrange.
pub(super) fn look_of_other(
    known: &mut EdgeFills,
    config: &HybridCompositorConfig,
    at: (SnapshotScale, Rect),
    hwnd: isize,
    rects: [Rect; 2],
    is_active: bool,
) -> FrameLook {
    let look = frame_look(known, config, at, (NO_TILE, Some(hwnd), rects), is_active);
    let framed = look.framed && has_frame(hwnd);
    FrameLook {
        framed,
        rounded: framed,
        small: is_tool_window(hwnd),
        border_bgra: DEFAULT_BORDER_BGRA,
        ..look
    }
}

impl MonitorStage {
    pub(super) fn handles_of_tiles(&self) -> Vec<isize> {
        let tiles = self.nodes.values().filter(|n| n.attached_to_scene);
        let tiles = tiles.map(|n| n.hwnd);
        #[cfg(test)]
        let tiles = tiles.chain(self.backdrop);
        tiles.collect()
    }

    /// Puts the overlay on screen, at the place that [`Self::attach_others`] has found.
    pub(super) fn show(&mut self) {
        self.visible = true;
        self.surface.show_in_place();
    }

    /// The tile of the app that owns this window, if it comes or goes with its workspace.
    fn leader_of(&self, hwnd: isize) -> Option<&WindowNode> {
        let owner = Win32Backend::root_owner(hwnd);
        let mut tiles = self.nodes.values().filter(|n| n.attached_to_scene);
        let node = tiles.find(|n| n.hwnd == owner)?;
        let [start, end] = [node.start_pose, node.end_pose];
        let slides = if self.is_workspace_slide {
            start != end
        } else {
            // A tile with a path of its own goes to another display.
            node.local_path.is_none()
                && self.area.overlaps(start.rect) != self.area.overlaps(end.rect)
        };
        slides.then_some(node)
    }

    /// Whether the user sees a part of this place behind the tiles and the `others`, before or
    /// after the motion. In between, nobody misses it.
    fn is_open(&self, place: Rect, others: &[Rect]) -> bool {
        let Some(place) = intersect_rect(place, self.place) else {
            return false;
        };
        let tiles = || {
            let tiles = self.nodes.values().filter(|n| n.attached_to_scene);
            tiles.map(|n| (n.passing(), n.see_through))
        };
        let before = tiles().filter(|(way, _)| !way.appears);
        let before = before.map(|(way, (window, _))| (way.start, way.fade.0 * window));
        let after = tiles().filter(|(way, _)| !way.leaves);
        let after = after.map(|(way, (_, window))| (way.end, way.fade.1 * window));
        let opaque = |(rect, opacity): (Rect, f32)| (opacity >= 1.0).then_some(rect);
        let others = others.iter().copied();
        !is_covered_by(place, others.clone().chain(before.filter_map(opaque)))
            || !is_covered_by(place, others.chain(after.filter_map(opaque)))
    }

    /// Whether this is the place of an outline or a shadow that another program draws around
    /// a tile. It would stay behind while the tile moves.
    fn surrounds_tile(&self, place: Rect) -> bool {
        let most = 2 * OUTLINE_LOGICAL_PX * self.scale.dpi_x as i32 / 96;
        let surrounds = |tile: Rect| {
            intersect_rect(place, tile) == Some(tile)
                && place.width - tile.width <= most
                && place.height - tile.height <= most
        };
        let mut tiles = self.nodes.values().filter(|n| n.attached_to_scene);
        tiles.any(|n| surrounds(n.start_pose.rect) || surrounds(n.end_pose.rect))
    }

    /// Finds the right place for the overlay, and brings the windows that it hides although
    /// the user sees them. Leaves out those that `is_known`. Returns false if one of them will
    /// be missing.
    pub(super) fn attach_others(
        &mut self,
        dev: &SharedCompositorDevice,
        looks: Looks<'_>,
        order: &mut WindowOrder,
        is_known: impl Fn(isize) -> bool,
    ) -> bool {
        let Looks {
            known,
            skins,
            config,
        } = looks;
        let tiles = self.handles_of_tiles();
        let overlay = self.surface.raw_handle();
        order.put_above(&tiles, overlay, self.place);
        let foreground = unsafe { GetForegroundWindow() }.0 as isize;
        let backend = Win32Backend::new();
        let mut before = std::mem::take(&mut self.others);
        let mut complete = true;
        let below = order.below(overlay);
        // Nothing of the user gets into a test.
        #[cfg(test)]
        let below = {
            let end = below.iter().position(|&h| Some(h) == self.backdrop);
            &below[..end.unwrap_or(below.len())]
        };
        let lowest = below.iter().rposition(|h| tiles.contains(h));
        // Those behind the tiles that nobody can see through.
        let mut covers = Vec::new();
        for (i, &hwnd) in below.iter().enumerate() {
            if tiles.contains(&hwnd) || is_known(hwnd) || !Win32Backend::draws_on(hwnd, self.place)
            {
                continue;
            }
            let is_behind = lowest.is_none_or(|lowest| lowest < i);
            let is_decoration = Win32Backend::is_decoration(hwnd);
            if is_decoration && !is_behind {
                continue;
            }
            let leader = self.leader_of(hwnd);
            let arrives = leader.is_some_and(|n| self.area.overlaps(n.end_pose.rect));
            if !arrives && Win32Backend::is_cloaked(hwnd) {
                continue;
            }
            let (Some(at), Some(frame), Some(pid)) = (
                Win32Backend::raw_window_rect(hwnd),
                backend.extended_frame_bounds(hwnd),
                Win32Backend::current_pid(hwnd),
            ) else {
                continue;
            };
            let least = LEAST_LOGICAL_PX * self.scale.dpi_x as i32 / 96;
            if frame.width.min(frame.height) < least {
                continue;
            }
            if is_behind {
                let is_outline = is_decoration && self.surrounds_tile(frame);
                if is_outline || !self.is_open(frame, &covers) {
                    continue;
                }
                if Win32Backend::is_opaque(hwnd) {
                    covers.push(frame);
                }
            }
            // A dialog keeps its place next to the window of its app.
            let rest = Pose::opaque(frame);
            let (start, end) = leader.map_or((rest, rest), |n| {
                let (from, to) = (n.start_pose, n.end_pose);
                let way = (to.rect.x - from.rect.x, to.rect.y - from.rect.y);
                let gone = (
                    from.rect.x - n.source_frame.x,
                    from.rect.y - n.source_frame.y,
                );
                let start = if arrives {
                    rest.shifted(-way.0, -way.1)
                } else {
                    rest.shifted(gone.0, gone.1)
                };
                let end = start.shifted(way.0, way.1);
                (
                    Pose::new(start.rect, from.alpha),
                    Pose::new(end.rect, to.alpha),
                )
            });
            let leader = leader.map(|n| n.window);
            let is_same = |o: &Other| (o.node.hwnd, o.node.pid) == (hwnd, pid);
            let node = match before.iter().position(is_same) {
                Some(i) => Ok(before.swap_remove(i).node),
                None => WindowNode::new(NO_TILE, &dev.gpu, &dev.dcomp),
            };
            let Ok(mut node) = node else {
                complete = false;
                continue;
            };
            let rects = [start.rect, end.rect];
            let at_scale = (self.scale, self.area);
            let look = look_of_other(known, config, at_scale, hwnd, rects, hwnd == foreground);
            node.hwnd = hwnd;
            node.pid = pid;
            let around = Surroundings {
                overlay,
                layer: &self.tiles_layer,
                area: self.area,
                dpi: self.scale.dpi_x,
            };
            let looks = (&mut *skins, look);
            if show_live(dev, &around, &mut node, looks, (start, end), frame).is_err() {
                complete = false;
                continue;
            }
            self.others.push(Other {
                node,
                at,
                is_behind,
                leader,
            });
        }
        complete
    }

    /// The dialogs of a workspace slide together with their apps.
    pub(super) fn move_others(&mut self, dcomp: &IDCompositionDesktopDevice) -> Result<()> {
        for other in &mut self.others {
            let leader = other.leader.and_then(|leader| self.nodes.get(&leader));
            if let Some(leader) = leader {
                other.node.move_with(leader, dcomp, self.area)?;
            }
        }
        Ok(())
    }

    /// The first frame of a motion tells when it has begun.
    pub(super) fn have_begun(&mut self, start_ns: u64, begin_qpc: i64) {
        let others = self.others.iter_mut().map(|other| &mut other.node);
        for node in self.nodes.values_mut().chain(others) {
            node.has_begun(start_ns, begin_qpc);
        }
    }

    /// A window can close or move while the overlay is there. Returns whether one did.
    pub(super) fn follow_others(&mut self, dcomp: &IDCompositionDesktopDevice) -> bool {
        let mut changed = false;
        let (area, layer) = (self.area, &self.tiles_layer);
        self.others.retain_mut(|other| {
            // Its app is hidden as soon as the workspace has begun to leave.
            if other.leader.is_some() {
                return true;
            }
            let hwnd = other.node.hwnd;
            let there = Win32Backend::is_shown(hwnd) && !Win32Backend::is_cloaked(hwnd);
            let now = Win32Backend::raw_window_rect(hwnd).filter(|_| there);
            if now == Some(other.at) {
                return true;
            }
            changed = true;
            let same_size = |r: &Rect| (r.width, r.height) == (other.at.width, other.at.height);
            if let Some(now) = now.filter(same_size) {
                let way = (now.x - other.at.x, now.y - other.at.y);
                let pose = other.node.end_pose.shifted(way.0, way.1);
                other.at = now;
                (other.node.start_pose, other.node.end_pose) = (pose, pose);
                if other.node.apply_static_pose(dcomp, area, pose).is_ok() {
                    return true;
                }
            }
            let _ = unsafe { layer.RemoveVisual(&other.node.group) };
            false
        });
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_covered_if_the_tiles_leave_nothing_of_it() {
        let place = Rect::new(100, 100, 400, 200);
        let covered = |tiles: &[Rect]| is_covered_by(place, tiles.iter().copied());
        assert!(!covered(&[]));
        assert!(covered(&[place]) && covered(&[Rect::new(0, 0, 900, 900)]));
        let [left, right] = [Rect::new(0, 0, 300, 900), Rect::new(300, 0, 600, 900)];
        assert!(!covered(&[left]) && !covered(&[right]));
        assert!(covered(&[left, right]) && covered(&[right, left, left]));
        // One sees a strip of it between them.
        assert!(!covered(&[left, Rect::new(301, 0, 600, 900)]));
        // A part in the middle, and then what is left around it.
        let middle = Rect::new(200, 150, 100, 50);
        let around = [
            Rect::new(100, 100, 400, 50),
            Rect::new(100, 200, 400, 100),
            Rect::new(100, 150, 100, 50),
            Rect::new(300, 150, 200, 50),
        ];
        assert!(!covered(&[middle]) && !covered(&around));
        assert!(covered(&[&[middle], &around[..]].concat()));
        assert!(!covered(&[&[middle], &around[1..]].concat()));
    }
}
