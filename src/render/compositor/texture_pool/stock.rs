//! The memory of window pictures.
//!
//! DirectComposition keeps the memory of a surface that is gone for another one, as long as
//! the factory lives that made it. The device is a factory as well, and it lives forever, so
//! it would keep a picture of every size that a window ever had. That is why every picture
//! has a factory of its own here.
//!
//! It takes 0.6 ms to make a factory, and 1 to 2 ms to give one back with its memory. Both
//! happen while nothing waits: a few factories are made ahead of time, and one whose picture
//! is gone stays for a moment, in case that the next picture has the same size.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDesktopDevice, IDCompositionSurface, IDCompositionSurfaceFactory,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE, DXGI_FORMAT};
use windows::core::Result;

use super::bytes_per_pixel;
use crate::render::d3d11::D3d11Context;

/// Enough for a motion of two windows.
const FRESH: usize = 4;
/// DirectComposition puts surfaces with fewer pixels next to each other into one texture of
/// 4 MB. From different factories, each of them would take that much.
const LEAST_OWN_PIXELS: u32 = 512 * 512;
/// Windows shows a picture for up to two more frames after it is gone.
const STILL_SHOWN: Duration = Duration::from_millis(40);
const KEEP_USED: Duration = Duration::from_secs(3);
const MOST_USED_BYTES: usize = 32 * 1024 * 1024;

#[derive(Copy, Clone, Eq, PartialEq)]
struct Shape {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
}

struct Used {
    factory: IDCompositionSurfaceFactory,
    shape: Shape,
    since: Instant,
}

impl Used {
    fn bytes(&self) -> usize {
        let pixels = self.shape.width as usize * self.shape.height as usize;
        pixels * bytes_per_pixel(self.shape.format).unwrap_or(8)
    }
}

#[derive(Default)]
pub(super) struct Stock {
    fresh: RefCell<Vec<IDCompositionSurfaceFactory>>,
    /// The oldest comes first.
    used: RefCell<Vec<Used>>,
}

/// Held by a picture. The memory goes back into the stock with it.
pub struct Memory {
    factory: IDCompositionSurfaceFactory,
    shape: Shape,
    stock: Weak<Stock>,
}

impl Drop for Memory {
    fn drop(&mut self) {
        if let Some(stock) = self.stock.upgrade() {
            stock.used.borrow_mut().push(Used {
                factory: self.factory.clone(),
                shape: self.shape,
                since: Instant::now(),
            });
        }
    }
}

fn new_factory(
    gpu: &D3d11Context,
    dcomp: &IDCompositionDesktopDevice,
) -> Result<IDCompositionSurfaceFactory> {
    unsafe { dcomp.CreateSurfaceFactory(gpu.dxgi_device()) }
}

impl Stock {
    pub fn surface(
        self: &Rc<Self>,
        gpu: &D3d11Context,
        dcomp: &IDCompositionDesktopDevice,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
        alpha_mode: DXGI_ALPHA_MODE,
    ) -> Result<(IDCompositionSurface, Option<Memory>)> {
        if width.saturating_mul(height) < LEAST_OWN_PIXELS {
            let surface = unsafe { dcomp.CreateSurface(width, height, format, alpha_mode)? };
            return Ok((surface, None));
        }
        let shape = Shape {
            width,
            height,
            format,
        };
        let factory = match self.take(shape) {
            Some(factory) => factory,
            None => new_factory(gpu, dcomp)?,
        };
        let surface = unsafe { factory.CreateSurface(width, height, format, alpha_mode)? };
        let memory = Memory {
            factory,
            shape,
            stock: Rc::downgrade(self),
        };
        Ok((surface, Some(memory)))
    }

    fn take(&self, shape: Shape) -> Option<IDCompositionSurfaceFactory> {
        let mut used = self.used.borrow_mut();
        let fits = |u: &Used| u.shape == shape && u.since.elapsed() >= STILL_SHOWN;
        match used.iter().position(fits) {
            Some(i) => Some(used.remove(i).factory),
            None => self.fresh.borrow_mut().pop(),
        }
    }

    /// Gets ready for one more picture.
    pub fn prepare(&self, gpu: &D3d11Context, dcomp: &IDCompositionDesktopDevice) -> Result<()> {
        if self.fresh.borrow().len() < FRESH {
            let factory = new_factory(gpu, dcomp)?;
            self.fresh.borrow_mut().push(factory);
        }
        Ok(())
    }

    /// Gives the memory of one picture back, if it is too old or if there is too much.
    pub fn tidy(&self) {
        let mut used = self.used.borrow_mut();
        let bytes: usize = used.iter().map(Used::bytes).sum();
        let must_go = |u: &Used| bytes > MOST_USED_BYTES || u.since.elapsed() > KEEP_USED;
        if used.first().is_some_and(must_go) {
            used.remove(0);
        }
    }

    pub fn clear(&self) {
        self.used.borrow_mut().clear();
    }
}
