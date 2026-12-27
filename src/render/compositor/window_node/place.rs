//! Where a visual is and how far it is stretched.

use crate::render::compositor::scheduler::win_sched::{self, Begin};
use crate::timeline::SlideTiming;
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionAnimation, IDCompositionDesktopDevice, IDCompositionMatrixTransform,
    IDCompositionVisual2,
};
use windows::core::Result;

/// A value that follows a curve to its end, or stays there.
pub struct Glide {
    pub curve: Option<IDCompositionAnimation>,
    pub end: f32,
}

impl Glide {
    pub const fn rest(end: f32) -> Self {
        Self { curve: None, end }
    }

    /// `motion` is its timing and when it begins, or `None` for what rests at `to`.
    pub(crate) fn new(
        device: &IDCompositionDesktopDevice,
        motion: Option<(SlideTiming, Begin)>,
        (from, to): (f32, f32),
    ) -> Result<Self> {
        let curve = motion.filter(|_| from != to).map(|(timing, begin)| {
            win_sched::create_curve_animation(device, timing, begin, from, to)
        });
        Ok(Self {
            curve: curve.transpose()?,
            end: to,
        })
    }
}

#[derive(Clone, Copy)]
pub enum Axis {
    X,
    Y,
}

/// What moves a visual, in place of the visual's own offset.
///
/// Every motion needs a new one: Windows can lose a curve that comes in the moment in which
/// the last one on the same property ends. The visual would stay where the motion starts.
#[derive(Clone, PartialEq)]
pub struct Place(IDCompositionMatrixTransform);

impl Place {
    pub fn new(device: &IDCompositionDesktopDevice, visual: &IDCompositionVisual2) -> Result<Self> {
        unsafe {
            let matrix = device.CreateMatrixTransform()?;
            visual.SetTransform(&matrix)?;
            Ok(Self(matrix))
        }
    }

    pub fn set(&self, axis: Axis, offset: &Glide, scale: &Glide) -> Result<()> {
        let axis = axis as i32;
        for (row, value) in [(2, offset), (axis, scale)] {
            unsafe {
                match &value.curve {
                    Some(curve) => self.0.SetMatrixElement(row, axis, curve)?,
                    None => self.0.SetMatrixElement2(row, axis, value.end)?,
                }
            }
        }
        Ok(())
    }
}
