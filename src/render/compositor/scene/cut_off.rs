//! Columns that their strip cuts off at an edge next to another display.
//!
//! A window that hangs over such an edge would show up on the other display as well, with
//! another scale. So it stays hidden, and one sees a live picture of the part that belongs
//! here. It looks like the tile that the overlay has during a motion, because the same code
//! draws both. It lies below the tiles, and a click on it brings the column in.

use super::others::{Surroundings, show_live};
use super::prepare::frame_look;
use super::*;
use crate::lab::DisposableSurface;
use crate::win32::edge_window::EdgeWindow;
use crate::win32::order::WindowOrder;

/// A window that one only sees a part of.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct CutOff {
    pub window: WindowId,
    pub hwnd: isize,
    /// The room for windows on the display that it belongs to.
    pub area: Rect,
    /// Its tile, which also lies on the next display.
    pub tile: Rect,
    /// A click on it brings the column in. During a pause, clicks go to what lies below.
    pub hears: bool,
}

/// Carries the pictures of a display. It never moves: Windows can show a window at its new place
/// with its old size for a frame, and then it would reach over the edge.
pub(super) struct Carrier {
    area: Rect,
    layer: IDCompositionVisual2,
    target: IDCompositionTarget,
    surface: DisposableSurface,
}

impl Carrier {
    fn new(dev: &SharedCompositorDevice, area: Rect) -> Result<Self> {
        let surface = DisposableSurface::create_dcomp(area).map_err(|_| E_FAIL)?;
        let hwnd = HWND(surface.raw_handle() as *mut _);
        let target = unsafe { dev.dcomp.CreateTargetForHwnd(hwnd, true)? };
        let layer = unsafe { dev.dcomp.CreateVisual()? };
        unsafe { target.SetRoot(&layer)? };
        Ok(Self {
            area,
            layer,
            target,
            surface,
        })
    }
}

impl Drop for Carrier {
    fn drop(&mut self) {
        let _ = unsafe { self.target.SetRoot(None) };
    }
}

/// The picture of such a window.
pub(super) struct Piece {
    shows: CutOff,
    /// Where the window itself was at that time.
    frame: Rect,
    node: WindowNode,
    /// It lies above the picture and is empty.
    hears: EdgeWindow,
}

impl Piece {
    fn new(dev: &SharedCompositorDevice, shows: CutOff) -> Result<Self> {
        Ok(Self {
            shows,
            frame: Rect::default(),
            node: WindowNode::new(shows.window, &dev.gpu, &dev.dcomp)?,
            hears: EdgeWindow::new()?,
        })
    }

    /// Whether it still looks like the window that it stands for.
    fn is_right(&self, wanted: &CutOff) -> bool {
        let frame = || Win32Backend::new().extended_frame_bounds(wanted.hwnd);
        self.shows == *wanted && frame() == Some(self.frame)
    }
}

impl HybridCompositor {
    /// Shows these windows at the edges of the displays, and no others.
    pub fn show_cut_offs(&mut self, wanted: &[CutOff], tiles: &[isize]) {
        let is_same = self.cut_offs.len() == wanted.len();
        if is_same && self.cut_offs.iter().zip(wanted).all(|(p, w)| p.is_right(w)) {
            return;
        }
        let order = WindowOrder::now();
        let normal = |h: &&isize| tiles.contains(h) && !Win32Backend::is_topmost(**h);
        let lowest = order.all().iter().rev().find(normal).copied();
        let is_needed = |c: &Carrier| wanted.iter().any(|w| w.area == c.area);
        self.carriers.retain(is_needed);
        for carrier in &self.carriers {
            let _ = unsafe { carrier.layer.RemoveAllVisuals() };
        }
        let mut before = std::mem::take(&mut self.cut_offs);
        for cut in wanted {
            // The live picture of a new one would be empty for a moment.
            let is_own = |p: &Piece| (p.shows.window, p.shows.area) == (cut.window, cut.area);
            let piece = match before.iter().position(is_own) {
                Some(i) => Ok(before.swap_remove(i)),
                None => Piece::new(&self.dev, *cut),
            };
            if let Ok(mut piece) = piece
                && self.draw(&mut piece, *cut, lowest).is_some()
            {
                self.cut_offs.push(piece);
            }
        }
        let _ = unsafe { self.dev.dcomp.Commit() };
        for carrier in &self.carriers {
            carrier.surface.show_below(lowest);
        }
    }

    fn draw(&mut self, piece: &mut Piece, cut: CutOff, above: Option<isize>) -> Option<()> {
        let stage = self.stages.iter().find(|s| s.area == cut.area)?;
        let frame = Win32Backend::new().extended_frame_bounds(cut.hwnd)?;
        let seen = intersect_rect(cut.tile, cut.area)?;
        if !self.carriers.iter().any(|c| c.area == cut.area) {
            self.carriers.push(Carrier::new(&self.dev, cut.area).ok()?);
        }
        let carrier = self.carriers.iter().find(|c| c.area == cut.area)?;
        let look = frame_look(
            &mut self.edge_fills,
            &self.config,
            (stage.scale, stage.area),
            (cut.window, Some(cut.hwnd), [cut.tile; 2]),
            false,
        );
        piece.node.window = cut.window;
        piece.node.hwnd = cut.hwnd;
        piece.node.pid = Win32Backend::current_pid(cut.hwnd)?;
        let around = Surroundings {
            overlay: carrier.surface.raw_handle(),
            layer: &carrier.layer,
            area: carrier.area,
            dpi: stage.scale.dpi_x,
        };
        let rest = Pose::opaque(cut.tile);
        let looks = (&mut self.frame_skins, look);
        show_live(
            &self.dev,
            &around,
            &mut piece.node,
            looks,
            (rest, rest),
            frame,
        )
        .ok()?;
        piece.node.show_frame_around(&self.dev.dcomp, 0).ok()?;
        if cut.hears {
            piece.hears.show(cut.window, seen, above);
        } else {
            piece.hears.hide();
        }
        (piece.shows, piece.frame) = (cut, frame);
        Some(())
    }

    /// The windows of these pictures. They are nobody's.
    pub(super) fn edge_windows(&self) -> Vec<isize> {
        let pieces = self.cut_offs.iter().map(|p| p.hears.raw_handle());
        let carriers = self.carriers.iter().map(|c| c.surface.raw_handle());
        pieces.chain(carriers).collect()
    }
}
