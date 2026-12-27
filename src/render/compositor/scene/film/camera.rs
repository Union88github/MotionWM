//! Films a part of a display.
//!
//! Windows hands out every frame that it composes. A loop that reads the screen misses some,
//! because each read waits for the compositor, and a missed frame looks like a jump.

use super::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION,
    DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1,
    IDXGIFactory1, IDXGIOutput6, IDXGIOutputDuplication,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::Interface;

/// Nothing has changed for so long, so the last picture counts once more.
const STILL: Duration = Duration::from_millis(16);

#[derive(Clone)]
pub(crate) struct Shot {
    pub(crate) at: Instant,
    pub(crate) px: Vec<u32>,
}

/// The frames of a display.
struct Frames {
    context: ID3D11DeviceContext,
    output: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    /// Where the area lies in the display's own picture.
    part: D3D11_BOX,
    turn: Turn,
}

/// The picture of a rotated display lies on its side.
#[derive(Clone, Copy)]
struct Turn {
    by: DXGI_MODE_ROTATION,
    /// Of the area, as the user sees it.
    size: (i32, i32),
}

impl Turn {
    fn is_on_its_side(self) -> bool {
        [DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE270].contains(&self.by)
    }

    /// Where a place of a `size` large picture lies in the picture before the turn.
    fn before(self, (x, y): (i32, i32), (w, h): (i32, i32)) -> (i32, i32) {
        match self.by {
            DXGI_MODE_ROTATION_ROTATE90 => (y, w - 1 - x),
            DXGI_MODE_ROTATION_ROTATE180 => (w - 1 - x, h - 1 - y),
            DXGI_MODE_ROTATION_ROTATE270 => (h - 1 - y, x),
            _ => (x, y),
        }
    }

    fn upright(self, px: Vec<u32>) -> Vec<u32> {
        let (w, h) = self.size;
        let first = self.before((0, 0), self.size);
        if first == (0, 0) && !self.is_on_its_side() {
            return px;
        }
        let row = if self.is_on_its_side() { h } else { w };
        let at = |place: (i32, i32)| place.1 * row + place.0;
        let step = |to: (i32, i32)| at(self.before(to, self.size)) - at(first);
        let (right, down) = (step((1, 0)), step((0, 1)));
        let mut out = Vec::with_capacity(px.len());
        for y in 0..h {
            let mut from = at(first) + y * down;
            for _ in 0..w {
                out.push(px[from as usize]);
                from += right;
            }
        }
        out
    }
}

impl Frames {
    fn of(area: Rect) -> windows::core::Result<Self> {
        let (adapter, output) = Self::display_of(area)?;
        let shown = unsafe { output.GetDesc1()? };
        // Colors of an HDR display would come out differently.
        if shown.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 {
            return Err(E_FAIL.into());
        }
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let (device, context) = (device.ok_or(E_FAIL)?, context.ok_or(E_FAIL)?);
        let output = unsafe { output.DuplicateOutput(&device)? };
        let picture = unsafe { output.GetDesc() };
        if picture.ModeDesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(E_FAIL.into());
        }
        let turn = Turn {
            by: picture.Rotation,
            size: (area.width, area.height),
        };
        let display = shown.DesktopCoordinates;
        let whole = (display.right - display.left, display.bottom - display.top);
        let (x, y) = (area.x - display.left, area.y - display.top);
        let ends = [(x, y), (x + area.width - 1, y + area.height - 1)];
        let [a, b] = ends.map(|end| turn.before(end, whole));
        let part = D3D11_BOX {
            left: a.0.min(b.0) as u32,
            top: a.1.min(b.1) as u32,
            front: 0,
            right: a.0.max(b.0) as u32 + 1,
            bottom: a.1.max(b.1) as u32 + 1,
            back: 1,
        };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: part.right - part.left,
            Height: part.bottom - part.top,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging))? };
        Ok(Self {
            context,
            output,
            staging: staging.ok_or(E_FAIL)?,
            part,
            turn,
        })
    }

    fn display_of(area: Rect) -> windows::core::Result<(IDXGIAdapter1, IDXGIOutput6)> {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        for a in 0.. {
            let adapter = unsafe { factory.EnumAdapters1(a)? };
            for o in 0.. {
                let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else {
                    break;
                };
                let at = unsafe { output.GetDesc()? }.DesktopCoordinates;
                let across = at.left <= area.x && area.right() <= at.right;
                if across && at.top <= area.y && area.bottom() <= at.bottom {
                    return Ok((adapter, output.cast()?));
                }
            }
        }
        Err(E_FAIL.into())
    }

    /// The next frame, or nothing if none comes soon. Its rows are still those of the display.
    fn next(&self) -> windows::core::Result<Option<Shot>> {
        let until = Instant::now() + STILL;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let next = unsafe {
                let left = left.as_millis() as u32;
                self.output.AcquireNextFrame(left, &mut info, &mut resource)
            };
            match next {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                other => other?,
            }
            // Otherwise only the mouse has moved, or nothing has been shown yet.
            let is_new = info.LastPresentTime != 0;
            let resource = resource.ok_or_else(|| E_FAIL.into());
            let shot = is_new.then(|| {
                resource.and_then(|picture| self.read(picture.cast()?, info.LastPresentTime))
            });
            unsafe { self.output.ReleaseFrame()? };
            if let Some(shot) = shot {
                return shot.map(Some);
            }
        }
    }

    fn read(&self, picture: ID3D11Texture2D, composed: i64) -> windows::core::Result<Shot> {
        let part = Some(&raw const self.part);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            let context = &self.context;
            context.CopySubresourceRegion(&self.staging, 0, 0, 0, 0, &picture, 0, part);
            context.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        let (width, height) = (
            (self.part.right - self.part.left) as usize,
            (self.part.bottom - self.part.top) as usize,
        );
        let mut px = Vec::with_capacity(width * height);
        for row in 0..height {
            let line = unsafe {
                let line = mapped.pData.cast::<u8>();
                let line = line.add(row * mapped.RowPitch as usize);
                std::slice::from_raw_parts(line.cast::<u32>(), width)
            };
            px.extend_from_slice(line);
        }
        unsafe { self.context.Unmap(&self.staging, 0) };
        Ok(Shot {
            at: time_of(composed),
            px,
        })
    }
}

/// The clock of Windows and ours are the same, only ours keeps its count to itself.
fn time_of(count: i64) -> Instant {
    let (mut now, mut per_second) = (0, 0);
    unsafe {
        QueryPerformanceCounter(&mut now).unwrap();
        QueryPerformanceFrequency(&mut per_second).unwrap();
    }
    let ago = (now - count).max(0) as f64 / per_second as f64;
    Instant::now() - Duration::from_secs_f64(ago)
}

pub(crate) struct Camera {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<Vec<Shot>>,
}

impl Camera {
    pub(crate) fn still(area: Rect) -> Vec<u32> {
        let screen = unsafe { GetDC(None) };
        let px = read_pixels(screen, area);
        unsafe { ReleaseDC(None, screen) };
        px
    }

    /// Films until the [`Self::cut`]. There is a picture of every frame, and more while
    /// nothing changes.
    pub(crate) fn roll(area: Rect) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&stop);
        let (tell, is_rolling) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut frames = Frames::of(area);
            let turn = frames.as_ref().ok().map(|f| f.turn);
            let first = Shot {
                px: Self::still(area),
                at: Instant::now(),
            };
            let _ = tell.send(());
            let mut shots = Vec::with_capacity(256);
            while !done.load(Ordering::Acquire) {
                let next = match &frames {
                    Ok(frames) => frames.next(),
                    Err(e) => Err(e.clone()),
                };
                match next {
                    Ok(Some(shot)) => shots.push(shot),
                    Ok(None) => shots.extend(shots.last().cloned().map(|last: Shot| Shot {
                        at: Instant::now(),
                        ..last
                    })),
                    // An HDR display, or a session that may not do this.
                    Err(_) if turn.is_none() => shots.push(Shot {
                        px: Self::still(area),
                        at: Instant::now(),
                    }),
                    Err(_) => frames = Frames::of(area),
                }
                if blind() {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            if let Some(turn) = turn {
                stand_upright(&mut shots, turn);
            }
            shots.insert(0, first);
            shots
        });
        let _ = is_rolling.recv_timeout(Duration::from_secs(2));
        Self { stop, thread }
    }

    pub(crate) fn cut(self) -> Vec<Shot> {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap()
    }
}

/// Turns the pictures of a rotated display, on several cores.
fn stand_upright(shots: &mut [Shot], turn: Turn) {
    let share = shots.len().div_ceil(6).max(1);
    std::thread::scope(|scope| {
        for shots in shots.chunks_mut(share) {
            scope.spawn(move || {
                for shot in shots {
                    shot.px = turn.upright(std::mem::take(&mut shot.px));
                }
            });
        }
    });
}

#[test]
fn pictures_of_rotated_displays_stand_upright() {
    let size = (4, 3);
    let seen: Vec<u32> = (0..12).collect();
    for by in [
        DXGI_MODE_ROTATION(1),
        DXGI_MODE_ROTATION_ROTATE90,
        DXGI_MODE_ROTATION_ROTATE180,
        DXGI_MODE_ROTATION_ROTATE270,
    ] {
        let turn = Turn { by, size };
        let row = if turn.is_on_its_side() { 3 } else { 4 };
        let mut on_display = vec![99; 12];
        for (i, &px) in seen.iter().enumerate() {
            let (x, y) = turn.before((i as i32 % 4, i as i32 / 4), size);
            on_display[(y * row + x) as usize] = px;
        }
        assert_eq!(turn.upright(on_display), seen, "{by:?}");
    }
}
