//! D3D11 dispatch, readback slots and ticket lifecycle.

use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_UNORDERED_ACCESS, D3D11_BOX,
    D3D11_BUFFER_DESC, D3D11_BUFFER_UAV, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
    D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE,
    D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC,
    D3D11_UAV_DIMENSION_BUFFER, D3D11_UNORDERED_ACCESS_VIEW_DESC,
    D3D11_UNORDERED_ACCESS_VIEW_DESC_0, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    D3D11_USAGE_STAGING, ID3D11Buffer, ID3D11ComputeShader, ID3D11Device, ID3D11DeviceContext,
    ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11UnorderedAccessView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;

use super::page::{MAX_PAGE_CELLS, PageGrid, PageMap, STEP, Shape};
use super::sampling::{scrgb_to_bgra, summarize_2x2_to_cell};
use super::zones::{Before, LEAST_GROWTH_PX, Zone, zones};
use super::{
    EDGE_STRIPS, GRID_CELLS, GRID_DIM, PART_STRIPS, RESIZE_GRID_CELLS, ResizeGridResult,
    STRIP_CELLS, STRIPS, TileCell,
};
use crate::render::d3d11::D3d11Context;

const INITIAL_COMPUTE_SLOTS: usize = 4;
const INITIAL_FALLBACK_SLOTS: usize = 2;
const MAX_READBACK_SLOTS: usize = 16;
/// Samples in a row and in a column of a cell.
const SIDE: u32 = 6;

const GRID_SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/grid.cso"));
const PAGE_FROM_TOP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/page_from_top.cso"));
const PAGE_FROM_BELOW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/page_from_below.cso"));

/// The numbers for `grid.hlsl`.
#[repr(C)]
#[derive(Copy, Clone)]
struct GridParams {
    zones: [Zone; 1 + STRIPS],
    scrgb_scale: f32,
    side: u32,
    pad: [u32; 2],
}

/// The numbers for `page.hlsl`.
#[repr(C)]
#[derive(Copy, Clone)]
struct PageParams {
    grid: PageGrid,
    scrgb_scale: f32,
    top: u32,
    base: u32,
    step: i32,
    four: u32,
}

const GRID_BYTES: usize = std::mem::size_of::<TileCell>() * RESIZE_GRID_CELLS;
const PAGE_BYTES: usize = std::mem::size_of::<u32>() * MAX_PAGE_CELLS;

/// A second pass over the frame that writes a [`PageMap`].
struct PagePass {
    from_top: ID3D11ComputeShader,
    from_below: ID3D11ComputeShader,
    cbuffer: ID3D11Buffer,
    cells: ID3D11Buffer,
    view: ID3D11UnorderedAccessView,
}

struct ComputeReadbackSlot {
    buffer: ID3D11Buffer,
    /// The page cells behind the grid, and the window that they are made from.
    page: Option<(PageGrid, Shape)>,
    hdr: bool,
    in_use: bool,
    version: u64,
    growth: Growth,
}

/// How large a window was before, and how large its picture is.
#[derive(Copy, Clone, Default)]
struct Growth {
    old: (u32, u32),
    new: (u32, u32),
    /// Which strips there are: right, bottom, right seam and bottom seam.
    strips: [bool; 4],
}

impl Growth {
    /// How many whole cells of the grid were there before, or all if it was less than one.
    fn old_cells(&self) -> (usize, usize) {
        let cells = |old: u32, new: u32| match old as usize * GRID_DIM / new.max(1) as usize {
            0 => GRID_DIM,
            cells => cells.min(GRID_DIM),
        };
        (cells(self.old.0, self.new.0), cells(self.old.1, self.new.1))
    }
}

struct FallbackReadbackSlot {
    texture: ID3D11Texture2D,
    format: DXGI_FORMAT,
    scrgb_scale: f32,
    in_use: bool,
    version: u64,
    growth: Growth,
}

/// Exclusively-owned, versioned asynchronous D3D11 compute-shader grid analyzer.
///
/// Each pending request reserves its own staging readback slot until it is
/// either read back or explicitly discarded via [`Self::discard_ticket`],
/// guaranteeing concurrent windows can never overwrite each other's results.
///
/// Falls back cleanly to per-slot batched staging readback textures if the graphics card
/// has no compute shaders or an incoming WGC texture lacks SRV bind.
pub struct GpuGridValidator {
    d3d11: D3d11Context,
    shader: Option<ID3D11ComputeShader>,
    cbuffer: Option<ID3D11Buffer>,
    uav_buf: Option<ID3D11Buffer>,
    uav: Option<ID3D11UnorderedAccessView>,
    page_pass: Option<PagePass>,
    compute_slots: Vec<ComputeReadbackSlot>,
    fallback_slots: Vec<FallbackReadbackSlot>,
    next_version: u64,
}

/// Pending non-blocking readback ticket from [`GpuGridValidator::dispatch`]
/// or [`GpuGridValidator::dispatch_for_resize`].
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct PendingGridTicket {
    pub slot: usize,
    pub version: u64,
    pub is_compute: bool,
}

/// Whether nothing shows through these columns and rows of a window, other than at its round
/// corners. This looks at samples, about 30 pixels apart in a maximized window.
fn is_opaque(cells: &[TileCell; GRID_CELLS], (cols, rows): (usize, usize)) -> bool {
    let at_edge = |i: usize| i == 0 || i == GRID_DIM - 1;
    let is_corner = |i: usize| at_edge(i % GRID_DIM) && at_edge(i / GRID_DIM);
    let is_there = |i: usize| i % GRID_DIM < cols && i / GRID_DIM < rows;
    let mut cells = cells.iter().enumerate().filter(|(i, _)| is_there(*i));
    cells.all(|(i, c)| is_corner(i) || c.avg_bgra()[3] == 255)
}

/// The alpha of most cells. A title bar and the text on a transparent page have more.
fn page_alpha(cells: &[TileCell; GRID_CELLS]) -> u8 {
    let mut alphas = cells.map(|cell| cell.avg_bgra()[3]);
    *alphas.select_nth_unstable(GRID_CELLS / 2).1
}

/// Whether the app has not drawn the last line of its page yet. Then that shows what lies
/// below the page: the frame of the window, which has the color of its border, or nothing.
/// `lines` holds this line, the border and the page beside it, always first at the right and
/// then at the bottom. A window that something shines through tells nothing.
fn has_open_edge(cells: &[TileCell; GRID_CELLS], lines: &[TileCell], growth: &Growth) -> bool {
    let is_open = |axis: usize, by: u32| {
        let kind = |kind: usize| &lines[(kind * 2 + axis) * STRIP_CELLS..][..STRIP_CELLS];
        let [line, border, page] = [0, 1, 2].map(kind);
        // A border has one color from end to end.
        let has_border = border.iter().all(|c| c.is_flat() && near(*c, border[0], 4));
        let is_bare = |i: usize| {
            let is_frame = has_border && line[i].is_flat() && near(line[i], border[i], 4);
            // Nothing else can tell about so little. Some apps never draw that line, though,
            // and larger steps should not have to wait for them.
            let is_tiny = by < LEAST_GROWTH_PX;
            let is_black = line[i].non_black_count() == 0;
            is_tiny && line[i].avg_bgra()[3] < 255
                || (is_frame || is_tiny && is_black) && !near(line[i], page[i], 8)
        };
        by > 0 && (0..STRIP_CELLS).filter(|&i| is_bare(i)).count() * 2 > STRIP_CELLS
    };
    let by = |old: u32, new: u32| new.saturating_sub(old);
    is_opaque(cells, growth.old_cells())
        && (is_open(0, by(growth.old.0, growth.new.0))
            || is_open(1, by(growth.old.1, growth.new.1)))
}

/// Whether the app has not drawn a small part by which its window has grown. Chromium can be
/// done with the layout before that, and fills the part with one color. For every size that
/// the window had, `parts` holds the new part, the page before it and the lines across the old
/// edge, each at the right and at the bottom. The lines across the right edge lie below, so
/// they come last.
fn has_bare_part(cells: &[TileCell; GRID_CELLS], parts: &[TileCell], growth: &Growth) -> bool {
    let has_bare = |kinds: &[TileCell]| {
        let kind = |i: usize| &kinds[i * STRIP_CELLS..][..STRIP_CELLS];
        [0, 1]
            .iter()
            .any(|i| is_bare(kind(*i), kind(i + 2), kind(5 - i)))
    };
    let (sizes, _) = parts.as_chunks::<{ STRIP_CELLS * PART_STRIPS }>();
    is_opaque(cells, growth.old_cells()) && sizes.iter().any(|size| has_bare(size))
}

fn is_bare(part: &[TileCell], page: &[TileCell], across: &[TileCell]) -> bool {
    let fill = part[0];
    let has_color = |c: &TileCell| c.is_flat() && near(*c, fill, 4);
    // A scroll bar shows where the page is.
    if fill.avg_bgra()[3] < 255 || !part.iter().all(has_color) {
        return false;
    }
    // The page has another color everywhere, unlike beside a margin. What is behind a text is
    // the darkest or the lightest part of it.
    let luma = fill.luma_range()[0];
    let differs = |c: &&TileCell| c.luma_range().iter().all(|l| l.abs_diff(luma) > 4);
    let is_other =
        !page.iter().any(has_color) && page.iter().filter(differs).count() * 4 >= STRIP_CELLS * 3;
    // Or a status bar or a side bar does not go on to the new corner. The page can have ended
    // up to two pixels before the old edge.
    let (bar, behind) = (&across[..STRIP_CELLS / 2 - 2], &across[STRIP_CELLS / 2..]);
    let is_bar = |c: &TileCell| c.is_flat() && near(*c, bar[0], 4);
    let ends = bar.iter().all(is_bar) && !near(bar[0], fill, 4) && behind.iter().all(has_color);
    is_other || ends
}

fn near(a: TileCell, b: TileCell, by: u8) -> bool {
    let (a, b) = (a.avg_bgra(), b.avg_bgra());
    (0..3).all(|i| a[i].abs_diff(b[i]) <= by)
}

/// Whether an 8-bit picture has every color of a window. A highlight between the samples
/// can slip through and is as bright as white until the motion is over.
fn fits_sdr(cells: &[TileCell; GRID_CELLS]) -> bool {
    cells.iter().all(|c| c.beyond_sdr_count() == 0)
}

fn constant_buffer(dev: &ID3D11Device, bytes: usize) -> Option<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: bytes as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut buffer = None;
    unsafe { dev.CreateBuffer(&desc, None, Some(&mut buffer)) }.ok()?;
    buffer
}

/// A buffer that a shader fills with `count` cells.
fn cells_buffer(
    dev: &ID3D11Device,
    stride: u32,
    count: u32,
) -> Option<(ID3D11Buffer, ID3D11UnorderedAccessView)> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: stride * count,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
        StructureByteStride: stride,
    };
    let mut buffer = None;
    unsafe { dev.CreateBuffer(&desc, None, Some(&mut buffer)) }.ok()?;
    let buffer = buffer?;
    let view_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_UNKNOWN,
        ViewDimension: D3D11_UAV_DIMENSION_BUFFER,
        Anonymous: D3D11_UNORDERED_ACCESS_VIEW_DESC_0 {
            Buffer: D3D11_BUFFER_UAV {
                FirstElement: 0,
                NumElements: count,
                Flags: 0,
            },
        },
    };
    let mut view = None;
    unsafe { dev.CreateUnorderedAccessView(&buffer, Some(&view_desc), Some(&mut view)) }.ok()?;
    Some((buffer, view?))
}

/// The caller holds the context lock.
unsafe fn write_params<T: Copy>(
    ctx: &ID3D11DeviceContext,
    buffer: &ID3D11Buffer,
    value: &T,
) -> bool {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        if ctx
            .Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
            .is_err()
        {
            return false;
        }
        mapped.pData.cast::<T>().write_unaligned(*value);
        ctx.Unmap(buffer, 0);
    }
    true
}

/// The caller holds the context lock.
unsafe fn copy_bytes(
    ctx: &ID3D11DeviceContext,
    from: &ID3D11Buffer,
    bytes: usize,
    to: &ID3D11Buffer,
    at: usize,
) {
    let range = D3D11_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: bytes as u32,
        bottom: 1,
        back: 1,
    };
    unsafe { ctx.CopySubresourceRegion(to, 0, at as u32, 0, 0, from, 0, Some(&range)) };
}

impl GpuGridValidator {
    pub fn new(d3d11: D3d11Context) -> Self {
        let mut validator = Self {
            d3d11: d3d11.clone(),
            shader: None,
            cbuffer: None,
            uav_buf: None,
            uav: None,
            page_pass: None,
            compute_slots: Vec::with_capacity(INITIAL_COMPUTE_SLOTS),
            fallback_slots: Vec::with_capacity(INITIAL_FALLBACK_SLOTS),
            next_version: 1,
        };
        validator.init_compute();
        validator.init_fallback_staging();
        validator
    }

    pub fn uses_compute_shader(&self) -> bool {
        self.shader.is_some()
    }

    pub fn in_use_count(&self) -> usize {
        self.compute_slots.iter().filter(|s| s.in_use).count()
            + self.fallback_slots.iter().filter(|s| s.in_use).count()
    }

    #[cfg(test)]
    pub(crate) fn disable_compute_for_test(&mut self) {
        self.shader = None;
    }

    fn next_ticket_version(&mut self) -> u64 {
        let v = self.next_version;
        self.next_version = self.next_version.wrapping_add(1).max(1);
        v
    }

    fn create_compute_staging_buffer(&self) -> Option<ID3D11Buffer> {
        let total_bytes = (GRID_BYTES + PAGE_BYTES) as u32;
        let stg_desc = D3D11_BUFFER_DESC {
            ByteWidth: total_bytes,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut buf = None;
        unsafe {
            self.d3d11
                .device()
                .CreateBuffer(&stg_desc, None, Some(&mut buf))
                .ok()?;
        }
        buf
    }

    fn create_fallback_staging_texture(&self, format: DXGI_FORMAT) -> Option<ID3D11Texture2D> {
        // 32x32 full grid + 4 x (32x2) strip bands (right, bottom, right seam, bottom seam).
        let desc = D3D11_TEXTURE2D_DESC {
            Width: (GRID_DIM * 2) as u32,
            Height: (GRID_DIM * 2 + 8) as u32,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut tex = None;
        unsafe {
            self.d3d11
                .device()
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .ok()?;
        }
        tex
    }

    fn init_compute(&mut self) {
        let dev = self.d3d11.device();
        let mut cs = None;
        if unsafe { dev.CreateComputeShader(GRID_SHADER, None, Some(&mut cs)) }.is_err() {
            return;
        }
        let Some(cs) = cs else {
            return;
        };

        let cb = constant_buffer(dev, std::mem::size_of::<GridParams>());
        let Some((uav_buf, uav)) = cells_buffer(
            dev,
            std::mem::size_of::<TileCell>() as u32,
            RESIZE_GRID_CELLS as u32,
        ) else {
            return;
        };

        let mut slots = Vec::with_capacity(INITIAL_COMPUTE_SLOTS);
        for _ in 0..INITIAL_COMPUTE_SLOTS {
            let Some(buffer) = self.create_compute_staging_buffer() else {
                return;
            };
            slots.push(ComputeReadbackSlot {
                buffer,
                page: None,
                hdr: false,
                in_use: false,
                version: 0,
                growth: Growth::default(),
            });
        }

        self.shader = Some(cs);
        self.cbuffer = cb;
        self.uav_buf = Some(uav_buf);
        self.uav = Some(uav);
        self.page_pass = self.create_page_pass();
        self.compute_slots = slots;
    }

    fn create_page_pass(&self) -> Option<PagePass> {
        let dev = self.d3d11.device();
        let shader = |code: &[u8]| {
            let mut shader = None;
            unsafe { dev.CreateComputeShader(code, None, Some(&mut shader)) }.ok()?;
            shader
        };
        let (cells, view) = cells_buffer(dev, 4, MAX_PAGE_CELLS as u32)?;
        Some(PagePass {
            from_top: shader(PAGE_FROM_TOP)?,
            from_below: shader(PAGE_FROM_BELOW)?,
            cbuffer: constant_buffer(dev, std::mem::size_of::<PageParams>())?,
            cells,
            view,
        })
    }

    fn init_fallback_staging(&mut self) {
        let format = DXGI_FORMAT_B8G8R8A8_UNORM;
        for _ in 0..INITIAL_FALLBACK_SLOTS {
            if let Some(texture) = self.create_fallback_staging_texture(format) {
                self.fallback_slots.push(FallbackReadbackSlot {
                    texture,
                    format,
                    scrgb_scale: 0.0,
                    in_use: false,
                    version: 0,
                    growth: Growth::default(),
                });
            }
        }
    }

    fn acquire_compute_slot(&mut self, growth: Growth) -> Option<(usize, u64)> {
        let idx = if let Some(free) = self.compute_slots.iter().position(|s| !s.in_use) {
            free
        } else if self.compute_slots.len() < MAX_READBACK_SLOTS {
            let buffer = self.create_compute_staging_buffer()?;
            let idx = self.compute_slots.len();
            self.compute_slots.push(ComputeReadbackSlot {
                buffer,
                page: None,
                hdr: false,
                in_use: false,
                version: 0,
                growth: Growth::default(),
            });
            idx
        } else {
            return None;
        };
        let version = self.next_ticket_version();
        let slot = &mut self.compute_slots[idx];
        slot.in_use = true;
        slot.version = version;
        slot.growth = growth;
        Some((idx, version))
    }

    fn acquire_fallback_slot(
        &mut self,
        format: DXGI_FORMAT,
        scrgb_scale: f32,
        growth: Growth,
    ) -> Option<(usize, u64)> {
        let idx = if let Some(free) = self
            .fallback_slots
            .iter()
            .position(|slot| !slot.in_use && slot.format == format)
        {
            free
        } else if self.fallback_slots.len() < MAX_READBACK_SLOTS {
            let texture = self.create_fallback_staging_texture(format)?;
            let idx = self.fallback_slots.len();
            self.fallback_slots.push(FallbackReadbackSlot {
                texture,
                format,
                scrgb_scale,
                in_use: false,
                version: 0,
                growth: Growth::default(),
            });
            idx
        } else {
            let free = self.fallback_slots.iter().position(|slot| !slot.in_use)?;
            self.fallback_slots[free].texture = self.create_fallback_staging_texture(format)?;
            self.fallback_slots[free].format = format;
            free
        };
        let version = self.next_ticket_version();
        let slot = &mut self.fallback_slots[idx];
        slot.in_use = true;
        slot.version = version;
        slot.scrgb_scale = scrgb_scale;
        slot.growth = growth;
        Some((idx, version))
    }

    /// Releases a previously issued ticket when its owner cancels, retargets,
    /// or observes a newer invalidating frame before readback completes.
    pub fn discard_ticket(&mut self, ticket: PendingGridTicket) {
        if ticket.is_compute {
            if let Some(slot) = self.compute_slots.get_mut(ticket.slot)
                && slot.in_use
                && slot.version == ticket.version
            {
                slot.in_use = false;
            }
        } else if let Some(slot) = self.fallback_slots.get_mut(ticket.slot)
            && slot.in_use
            && slot.version == ticket.version
        {
            slot.in_use = false;
        }
    }

    /// Submits GPU compute analysis (non-blocking) for `texture` and returns an
    /// exclusively-owned ticket whose result can be polled with [`Self::try_read_grid`].
    pub fn dispatch(
        &mut self,
        texture: &ID3D11Texture2D,
        valid_w: u32,
        valid_h: u32,
    ) -> Option<PendingGridTicket> {
        self.dispatch_for_resize(texture, valid_w, valid_h, valid_w, valid_h)
    }

    /// Submits GPU analysis (non-blocking) for a resize from `(old_w, old_h)` to
    /// `(valid_w, valid_h)`, sampling both the 16x16 grid and any newly exposed
    /// right/bottom strips in a single GPU dispatch.
    pub fn dispatch_for_resize(
        &mut self,
        texture: &ID3D11Texture2D,
        old_w: u32,
        old_h: u32,
        valid_w: u32,
        valid_h: u32,
    ) -> Option<PendingGridTicket> {
        let (old, new) = ((old_w, old_h), (valid_w, valid_h));
        self.dispatch_frame(texture, old, new, 1000, (1, 1), None)
    }

    /// So many pixels at the right and the bottom edge belong to the `frame` of the window.
    /// With a `page_dpi`, the result also holds a [`PageMap`].
    pub(crate) fn dispatch_frame(
        &mut self,
        texture: &ID3D11Texture2D,
        before: impl Into<Before>,
        (valid_w, valid_h): (u32, u32),
        sdr_white_level: u32,
        frame: (u32, u32),
        page_dpi: Option<u32>,
    ) -> Option<PendingGridTicket> {
        if valid_w == 0 || valid_h == 0 {
            return None;
        }
        let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut tex_desc) };
        let scrgb_scale = match tex_desc.Format {
            DXGI_FORMAT_B8G8R8A8_UNORM => 0.0,
            DXGI_FORMAT_R16G16B16A16_FLOAT => 1000.0 / sdr_white_level.max(1000) as f32,
            _ => return None,
        };
        let vw = valid_w.min(tex_desc.Width);
        let vh = valid_h.min(tex_desc.Height);
        if vw == 0 || vh == 0 {
            return None;
        }
        let (before, new) = (before.into(), (vw, vh));
        let inside = |(w, h): (u32, u32)| (w.min(vw), h.min(vh));
        let before = Before {
            painted: inside(before.painted),
            last: inside(before.last),
        };
        let old = before.painted;
        let zones = zones(before, new, frame, page_dpi);
        let growth = Growth {
            old,
            new,
            strips: [1, 2, 3, 4].map(|i| zones[i].exists()),
        };
        let can_bind_srv = (tex_desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32) != 0;

        if can_bind_srv
            && self.shader.is_some()
            && self.cbuffer.is_some()
            && self.uav_buf.is_some()
            && self.uav.is_some()
        {
            let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: tex_desc.Format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut srv: Option<ID3D11ShaderResourceView> = None;
            if unsafe {
                self.d3d11.device().CreateShaderResourceView(
                    texture,
                    Some(&srv_desc),
                    Some(&mut srv),
                )
            }
            .is_ok()
                && let Some(srv) = srv
            {
                let (slot_idx, version) = self.acquire_compute_slot(growth)?;
                let params = GridParams {
                    zones,
                    scrgb_scale,
                    side: SIDE,
                    pad: [0; 2],
                };
                let cs = self.shader.as_ref().unwrap();
                let cb = self.cbuffer.as_ref().unwrap();
                let uav_buf = self.uav_buf.as_ref().unwrap();
                let uav = self.uav.as_ref().unwrap();
                let page = page_dpi
                    .zip(self.page_pass.as_ref())
                    .map(|(dpi, pass)| {
                        let size = (vw, vh);
                        let window = Shape { size, dpi, frame };
                        (PageGrid::new(&window), window, pass)
                    })
                    .filter(|(grid, _, _)| grid.len() > 0);
                self.compute_slots[slot_idx].hdr = scrgb_scale > 0.0;
                self.compute_slots[slot_idx].page =
                    page.as_ref().map(|&(grid, window, _)| (grid, window));
                let staging_buf = &self.compute_slots[slot_idx].buffer;
                let mapped_ok = {
                    let _guard = self.d3d11.lock_context();
                    let ctx = self.d3d11.immediate_context();
                    unsafe {
                        let mut written = write_params(ctx, cb, &params);
                        if written {
                            ctx.CSSetShader(cs, None);
                            ctx.CSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
                            ctx.CSSetShaderResources(0, Some(&[Some(srv)]));
                            ctx.CSSetUnorderedAccessViews(0, 1, Some(&Some(uav.clone())), None);
                            ctx.Dispatch(1, ((GRID_DIM + STRIPS) / 2) as u32, 1);
                        }
                        if written && let Some((grid, window, pass)) = page {
                            let from_top = PageParams {
                                grid,
                                scrgb_scale,
                                top: 0,
                                base: 0,
                                step: i32::from(STEP),
                                four: 4,
                            };
                            let from_below = PageParams {
                                top: grid.first_low(&window),
                                base: grid.len() as u32,
                                ..from_top
                            };
                            ctx.CSSetConstantBuffers(0, Some(&[Some(pass.cbuffer.clone())]));
                            let view = Some(pass.view.clone());
                            ctx.CSSetUnorderedAccessViews(0, 1, Some(&view), None);
                            let sets = [(&pass.from_top, from_top), (&pass.from_below, from_below)];
                            for (shader, params) in sets.iter().take(grid.sets()) {
                                written &= write_params(ctx, &pass.cbuffer, params);
                                ctx.CSSetShader(*shader, None);
                                ctx.Dispatch(grid.cols.div_ceil(8), grid.rows.div_ceil(8), 1);
                            }
                        }
                        // Unbind immediately so WGC / DComp never sees lingering SRV hazard.
                        ctx.CSSetShaderResources(0, Some(&[None]));
                        ctx.CSSetUnorderedAccessViews(0, 1, Some(&None), None);
                        if written {
                            copy_bytes(ctx, uav_buf, GRID_BYTES, staging_buf, 0);
                            if let Some((grid, _, pass)) = page {
                                copy_bytes(
                                    ctx,
                                    &pass.cells,
                                    grid.len() * grid.sets() * 4,
                                    staging_buf,
                                    GRID_BYTES,
                                );
                            }
                        }
                        written
                    }
                };
                if mapped_ok {
                    return Some(PendingGridTicket {
                        slot: slot_idx,
                        version,
                        is_compute: true,
                    });
                }
                self.compute_slots[slot_idx].in_use = false;
                return None;
            }
        }

        // Fallback: copy 32x32 subsampled full grid + optional 32x2 outer-edge and seam strips
        // into an exclusively reserved staging texture.
        let (slot_idx, version) =
            self.acquire_fallback_slot(tex_desc.Format, scrgb_scale, growth)?;
        let staging = &self.fallback_slots[slot_idx].texture;
        let max_x = vw.saturating_sub(1);
        let max_y = vh.saturating_sub(1);
        let _guard = self.d3d11.lock_context();
        let ctx = self.d3d11.immediate_context();
        let copy_px = |dst_x: u32, dst_y: u32, src_x: u32, src_y: u32| {
            let src_box = D3D11_BOX {
                left: src_x,
                top: src_y,
                front: 0,
                right: src_x + 1,
                bottom: src_y + 1,
                back: 1,
            };
            unsafe {
                ctx.CopySubresourceRegion(staging, 0, dst_x, dst_y, 0, texture, 0, Some(&src_box));
            }
        };
        // Use asymmetric (2/7, 5/7) sub-cell offsets inside each 16x16 cell so the
        // 2x2 fallback sampler avoids power-of-2 beat aliasing on periodic UI rows/grids.
        for ty in 0..GRID_DIM {
            let y0 = (u64::from(vh) * ty as u64) / GRID_DIM as u64;
            let y1 = (u64::from(vh) * (ty + 1) as u64) / GRID_DIM as u64;
            let y_span = y1.saturating_sub(y0);
            for dy in 0..2u32 {
                let num = if dy == 0 { 2u64 } else { 5u64 };
                let y = (y0 + (num * y_span) / 7) as u32;
                let y = y.min(max_y);
                for tx in 0..GRID_DIM {
                    let x0 = (u64::from(vw) * tx as u64) / GRID_DIM as u64;
                    let x1 = (u64::from(vw) * (tx + 1) as u64) / GRID_DIM as u64;
                    let x_span = x1.saturating_sub(x0);
                    for dx in 0..2u32 {
                        let num_x = if dx == 0 { 2u64 } else { 5u64 };
                        let x = (x0 + (num_x * x_span) / 7) as u32;
                        let x = x.min(max_x);
                        copy_px((tx as u32) * 2 + dx, (ty as u32) * 2 + dy, x, y);
                    }
                }
            }
        }
        for (i, zone) in zones[1..=4].iter().enumerate().filter(|(_, z)| z.exists()) {
            for cell in 0..STRIP_CELLS as u32 {
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let (x, y) = zone.strip_sample(i % 2 == 0, cell, (dx, dy));
                    copy_px(cell * 2 + dx, ((GRID_DIM + i) * 2) as u32 + dy, x, y);
                }
            }
        }
        Some(PendingGridTicket {
            slot: slot_idx,
            version,
            is_compute: false,
        })
    }

    /// Attempts to read back the 16x16 grid for `ticket`, releasing its slot on completion.
    ///
    /// When `non_blocking` is true, uses `D3D11_MAP_FLAG_DO_NOT_WAIT` so the GPU
    /// pipeline is never stalled; returns `Ok(false)` while GPU work is pending.
    #[allow(clippy::result_unit_err)]
    pub fn try_read_grid(
        &mut self,
        ticket: PendingGridTicket,
        non_blocking: bool,
        out: &mut [TileCell; GRID_CELLS],
    ) -> Result<bool, ()> {
        let mut full_res = ResizeGridResult::default();
        let ready = self.try_read_resize_grid(ticket, non_blocking, &mut full_res)?;
        if ready {
            out.copy_from_slice(&full_res.full);
        }
        Ok(ready)
    }

    /// Attempts to read back both the 16x16 grid and any newly-exposed resize strips
    /// for `ticket`, verifying exclusive slot ownership and releasing the slot on finish.
    #[allow(clippy::result_unit_err)]
    pub fn try_read_resize_grid(
        &mut self,
        ticket: PendingGridTicket,
        non_blocking: bool,
        out: &mut ResizeGridResult,
    ) -> Result<bool, ()> {
        let flags = if non_blocking {
            D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32
        } else {
            0
        };
        let _guard = self.d3d11.lock_context();
        let ctx = self.d3d11.immediate_context();
        if ticket.is_compute {
            let slot = self.compute_slots.get_mut(ticket.slot).ok_or(())?;
            if !slot.in_use || slot.version != ticket.version {
                return Err(());
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            match unsafe { ctx.Map(&slot.buffer, 0, D3D11_MAP_READ, flags, Some(&mut mapped)) } {
                Ok(()) => {
                    let slice = unsafe {
                        std::slice::from_raw_parts(
                            mapped.pData.cast::<TileCell>(),
                            RESIZE_GRID_CELLS,
                        )
                    };
                    let (full, strips) = slice.split_at(GRID_CELLS);
                    out.full.copy_from_slice(full);
                    let (areas, lines) = strips.split_at(STRIP_CELLS * 4);
                    let (lines, parts) = lines.split_at(STRIP_CELLS * (EDGE_STRIPS - 4));
                    let (areas, _) = areas.as_chunks::<STRIP_CELLS>();
                    for (to, from) in out.strips_mut().into_iter().zip(areas) {
                        to.copy_from_slice(from);
                    }
                    out.set_strips(slot.growth.strips);
                    out.page = slot.page.map(|(grid, window)| {
                        let first = unsafe { mapped.pData.cast::<u8>().add(GRID_BYTES) };
                        let count = grid.len() * grid.sets();
                        let cells =
                            unsafe { std::slice::from_raw_parts(first.cast::<u32>(), count) };
                        PageMap::new(grid, window, cells)
                    });
                    out.is_opaque = is_opaque(&out.full, (GRID_DIM, GRID_DIM));
                    out.page_alpha = page_alpha(&out.full);
                    out.fits_sdr = slot.hdr && out.is_opaque && fits_sdr(&out.full);
                    out.has_open_edge = has_open_edge(&out.full, lines, &slot.growth);
                    out.has_bare_part = has_bare_part(&out.full, parts, &slot.growth);
                    unsafe { ctx.Unmap(&slot.buffer, 0) };
                    slot.in_use = false;
                    Ok(true)
                }
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => Ok(false),
                Err(_) => {
                    slot.in_use = false;
                    Err(())
                }
            }
        } else {
            let slot = self.fallback_slots.get_mut(ticket.slot).ok_or(())?;
            if !slot.in_use || slot.version != ticket.version {
                return Err(());
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            match unsafe { ctx.Map(&slot.texture, 0, D3D11_MAP_READ, flags, Some(&mut mapped)) } {
                Ok(()) => {
                    let base = mapped.pData.cast::<u8>();
                    let pitch = mapped.RowPitch as usize;
                    let read_2x2 = |cell_x: usize, row_start: usize| -> TileCell {
                        let mut px = [[0u8; 4]; 4];
                        for dy in 0..2 {
                            let row = unsafe { base.add((row_start + dy) * pitch) };
                            for dx in 0..2 {
                                let column = cell_x * 2 + dx;
                                px[dy * 2 + dx] = if slot.format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                                    let rgba = unsafe {
                                        row.cast::<[u16; 4]>().add(column).read_unaligned()
                                    };
                                    scrgb_to_bgra(rgba, slot.scrgb_scale)
                                } else {
                                    unsafe { *row.cast::<[u8; 4]>().add(column) }
                                };
                            }
                        }
                        summarize_2x2_to_cell(px)
                    };
                    for ty in 0..GRID_DIM {
                        for tx in 0..GRID_DIM {
                            out.full[ty * GRID_DIM + tx] = read_2x2(tx, ty * 2);
                        }
                    }
                    for (i, strip) in out.strips_mut().into_iter().enumerate() {
                        for (cell, to) in strip.iter_mut().enumerate() {
                            *to = if slot.growth.strips[i] {
                                read_2x2(cell, (GRID_DIM + i) * 2)
                            } else {
                                TileCell::default()
                            };
                        }
                    }
                    out.set_strips(slot.growth.strips);
                    out.page = None;
                    (out.fits_sdr, out.is_opaque) = (false, false);
                    out.page_alpha = page_alpha(&out.full);
                    (out.has_open_edge, out.has_bare_part) = (false, false);
                    unsafe { ctx.Unmap(&slot.texture, 0) };
                    slot.in_use = false;
                    Ok(true)
                }
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => Ok(false),
                Err(_) => {
                    slot.in_use = false;
                    Err(())
                }
            }
        }
    }
}
