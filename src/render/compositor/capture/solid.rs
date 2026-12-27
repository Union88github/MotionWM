//! Turns the capture of an opaque window into a solid 8-bit picture.
//!
//! DWM draws a solid picture for a fraction of what one costs that something could shine
//! through: it leaves out all that is below. A capture is never solid, because the round
//! corners of the window are empty in it. They get the color of the page next to them, and so
//! does the border around them. The tile has round corners of its own, and where it grows past
//! the picture, the page goes on.
//!
//! On an HDR display a capture holds half floats, in which the white of ordinary windows
//! has the brightness from the Windows settings. Those windows only have 256 steps per
//! channel, though, and get every one of them back. The picture takes half the memory and
//! half the time to copy, and it looks right in recordings that read the screen as SDR,
//! where a half float surface comes out too bright.

use crate::render::d3d11::D3d11Context;
use std::num::NonZeroU32;
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT,
    ID3D11Buffer, ID3D11PixelShader, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::core::Result;

const VERTEX_SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/solid_vs.cso"));
const PIXEL_SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/solid_ps.cso"));

/// The numbers for `solid.hlsl`.
#[repr(C)]
struct Params {
    page: [f32; 3],
    scale: f32,
    size: [i32; 2],
    corner: i32,
    border: i32,
}

/// Room for the corner of a window that keeps the one it had on a display of another scale.
const CORNER_LOGICAL_PX: u32 = 12;

/// What the pass has to know about a capture.
#[derive(Copy, Clone)]
pub(super) struct Look {
    /// The part of the texture that holds the window.
    pub size: (u32, u32),
    pub dpi: u32,
    /// As thick as the frame of the window at its edges.
    pub border: i32,
    /// How bright white is in half floats. `None` for a capture with 8 bits.
    pub white_level: Option<NonZeroU32>,
    pub page_bgra: Option<[u8; 4]>,
}

impl Look {
    fn params(self) -> Params {
        let white = self.white_level.map(|w| w.get().max(1000) as f32 / 1000.0);
        let [b, g, r, _] = self.page_bgra.unwrap_or_default();
        let page = [r, g, b].map(|c| match (white, f32::from(c) / 255.0) {
            (None, c) => c,
            (Some(white), c) if c <= 0.04045 => c / 12.92 * white,
            (Some(white), c) => ((c + 0.055) / 1.055).powf(2.4) * white,
        });
        let size = [self.size.0 as i32, self.size.1 as i32];
        let corner = (CORNER_LOGICAL_PX * self.dpi.max(96) / 96) as i32;
        Params {
            page,
            scale: white.map_or(0.0, |white| 1.0 / white),
            size,
            corner: corner.min((size[0] - 1) / 2).max(0),
            border: self.border,
        }
    }
}

pub(super) struct SolidPass {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    params: ID3D11Buffer,
}

impl SolidPass {
    pub fn new(gpu: &D3d11Context) -> Result<Self> {
        let device = gpu.device();
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<Params>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let (mut vertex, mut pixel, mut params) = (None, None, None);
        unsafe {
            device.CreateVertexShader(VERTEX_SHADER, None, Some(&mut vertex))?;
            device.CreatePixelShader(PIXEL_SHADER, None, Some(&mut pixel))?;
            device.CreateBuffer(&desc, None, Some(&mut params))?;
        }
        Ok(Self {
            vertex: vertex.ok_or(E_FAIL)?,
            pixel: pixel.ok_or(E_FAIL)?,
            params: params.ok_or(E_FAIL)?,
        })
    }

    /// Draws the window in `from` into `to`.
    pub fn draw(
        &self,
        gpu: &D3d11Context,
        from: &ID3D11Texture2D,
        to: &ID3D11Texture2D,
        look: Look,
    ) -> Result<()> {
        let (mut source, mut target) = (None, None);
        unsafe {
            gpu.device()
                .CreateShaderResourceView(from, None, Some(&mut source))?;
            gpu.device()
                .CreateRenderTargetView(to, None, Some(&mut target))?;
        }
        let view = D3D11_VIEWPORT {
            Width: look.size.0 as f32,
            Height: look.size.1 as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        let params = look.params();
        let _guard = gpu.lock_context();
        let context = gpu.immediate_context();
        unsafe {
            context.UpdateSubresource(&self.params, 0, None, (&raw const params).cast(), 0, 0);
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.params.clone())]));
            context.PSSetShaderResources(0, Some(&[source]));
            context.RSSetViewports(Some(&[view]));
            context.RSSetState(None);
            context.OMSetBlendState(None, None, u32::MAX);
            context.OMSetDepthStencilState(None, 0);
            context.OMSetRenderTargets(Some(&[target]), None);
            context.Draw(3, 0);
            // The capture returns to its pool, and nobody else expects these.
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(Some(&[None]), None);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::compositor::validation::{GpuGridValidator, ResizeGridResult};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
        D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
    };

    const SIZE: u32 = 256;

    fn half(value: f32) -> u16 {
        if value == 0.0 {
            return 0;
        }
        let bits = value.to_bits() + (1 << 12);
        (((bits >> 23 & 255) - 112) << 10 | (bits >> 13 & 1023)) as u16
    }

    /// A step of an ordinary window as light, where 1 is as bright as white.
    fn light(code: u32) -> f32 {
        let c = code as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn capture<T: Copy>(
        gpu: &D3d11Context,
        format: DXGI_FORMAT,
        pixel: impl Fn(u32, u32) -> T,
    ) -> ID3D11Texture2D {
        let px: Vec<T> = (0..SIZE * SIZE)
            .map(|i| pixel(i % SIZE, i / SIZE))
            .collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: SIZE,
            Height: SIZE,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: px.as_ptr().cast(),
            SysMemPitch: SIZE * size_of::<T>() as u32,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe {
            gpu.device()
                .CreateTexture2D(&desc, Some(&data), Some(&mut texture))
        }
        .unwrap();
        texture.unwrap()
    }

    /// A window with every 8-bit step of all three channels, as an HDR capture shows it.
    fn all_steps(gpu: &D3d11Context, level: u32) -> ID3D11Texture2D {
        let light = |code: u32| half(light(code) * level as f32 / 1000.0);
        capture(gpu, DXGI_FORMAT_R16G16B16A16_FLOAT, |x, y| {
            [light(x), light(y), light((x + y) % 256), half(1.0)]
        })
    }

    fn look(level: Option<u32>) -> Look {
        Look {
            size: (SIZE, SIZE),
            dpi: 96,
            border: 1,
            white_level: level.and_then(NonZeroU32::new),
            page_bgra: None,
        }
    }

    /// What the pass makes of a capture.
    fn picture(gpu: &D3d11Context, from: &ID3D11Texture2D, look: Look) -> Vec<[u8; 4]> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { from.GetDesc(&mut desc) };
        desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
        desc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
        let (mut to, mut read) = (None, None);
        unsafe { gpu.device().CreateTexture2D(&desc, None, Some(&mut to)) }.unwrap();
        desc.BindFlags = 0;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        unsafe { gpu.device().CreateTexture2D(&desc, None, Some(&mut read)) }.unwrap();
        let (to, read) = (to.unwrap(), read.unwrap());
        let pass = SolidPass::new(gpu).unwrap();
        pass.draw(gpu, from, &to, look).unwrap();
        let _guard = gpu.lock_context();
        let context = gpu.immediate_context();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context.CopyResource(&read, &to);
            context
                .Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
        }
        let row = |y: u32| unsafe {
            let first = mapped
                .pData
                .cast::<u8>()
                .add((y * mapped.RowPitch) as usize);
            std::slice::from_raw_parts(first.cast::<[u8; 4]>(), SIZE as usize)
        };
        let px = (0..SIZE).flat_map(|y| row(y).to_vec()).collect();
        unsafe { context.Unmap(&read, 0) };
        px
    }

    fn examine(gpu: &D3d11Context, texture: &ID3D11Texture2D) -> ResizeGridResult {
        let mut validator = GpuGridValidator::new(gpu.clone());
        let size = (SIZE, SIZE);
        let ticket = validator
            .dispatch_frame(texture, size, size, 2500, (1, 1), None)
            .unwrap();
        let mut grid = ResizeGridResult::default();
        assert!(
            validator
                .try_read_resize_grid(ticket, false, &mut grid)
                .unwrap()
        );
        grid
    }

    #[test]
    fn every_step_of_an_ordinary_window_survives() {
        let gpu = D3d11Context::new().unwrap();
        for level in [1000, 2000, 2500, 4800] {
            let px = picture(&gpu, &all_steps(&gpu, level), look(Some(level)));
            for (i, px) in px.iter().enumerate() {
                let (r, g) = ((i % 256) as u8, (i / 256) as u8);
                assert_eq!(*px, [r.wrapping_add(g), g, r, 255], "{r} {g} at {level}");
            }
        }
    }

    /// How much of a pixel shows the page of a window, and how much its border.
    fn shares(x: u32, y: u32) -> (f32, f32) {
        const RADIUS: f32 = 8.0;
        let past = |at: u32| {
            let at = at.min(SIZE - 1 - at) as f32 + 0.5;
            (RADIUS - at).max(0.0)
        };
        let within = |edge: f32| (edge + 0.5 - past(x).hypot(past(y))).clamp(0.0, 1.0);
        let page = within(RADIUS - 1.0);
        (page, within(RADIUS) - page)
    }

    #[test]
    fn an_opaque_window_gets_a_picture_without_holes() {
        let gpu = D3d11Context::new().unwrap();
        // Every row has its own color, so a wrong one shows.
        let color = |y: u32| [40 + y / 2, 200 - y / 2, 90];
        let border = [248, 184, 206];
        let mix = |(x, y): (u32, u32), tone: &dyn Fn(u32) -> f32| {
            let (page, edge) = shares(x, y);
            let of = |i: usize| tone(color(y)[i]) * page + tone(border[i]) * edge;
            ([of(0), of(1), of(2)], page + edge)
        };
        let narrow = capture(&gpu, DXGI_FORMAT_B8G8R8A8_UNORM, |x, y| {
            let ([b, g, r], a) = mix((x, y), &|c| c as f32 / 255.0);
            [b, g, r, a].map(|c| (c * 255.0).round() as u8)
        });
        let wide = capture(&gpu, DXGI_FORMAT_R16G16B16A16_FLOAT, |x, y| {
            let ([b, g, r], a) = mix((x, y), &|c| light(c) * 2.5);
            [r, g, b, a].map(half)
        });
        for (capture, level) in [(narrow, None), (wide, Some(2500))] {
            let grid = examine(&gpu, &capture);
            assert!(grid.is_opaque && grid.fits_sdr == level.is_some());
            for (i, px) in picture(&gpu, &capture, look(level)).iter().enumerate() {
                let (x, y) = (i as u32 % SIZE, i as u32 / SIZE);
                let near = |(a, b): (&u8, u32)| u32::from(*a).abs_diff(b) <= 1;
                assert_eq!(px[3], 255);
                // The border stays where it is straight, because it rides on the edges.
                let is_edge = [x, y].iter().any(|&at| at == 0 || at == SIZE - 1);
                let is_page = px.iter().zip(color(y)).all(near);
                assert!(is_page || is_edge, "{px:?} at {x} {y}");
            }
        }
    }

    #[test]
    fn a_window_that_something_shines_through_is_not_opaque() {
        let gpu = D3d11Context::new().unwrap();
        let sidebar = capture(&gpu, DXGI_FORMAT_B8G8R8A8_UNORM, |x, _| {
            [30, 30, 30, if x < 64 { 200 } else { 255 }]
        });
        assert!(!examine(&gpu, &sidebar).is_opaque);
    }

    #[test]
    fn hdr_content_keeps_its_half_floats() {
        let gpu = D3d11Context::new().unwrap();
        assert!(examine(&gpu, &all_steps(&gpu, 2500)).fits_sdr);
        // Twice as bright as the white of an ordinary window.
        assert!(!examine(&gpu, &all_steps(&gpu, 5000)).fits_sdr);
    }
}
