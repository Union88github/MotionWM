//! Window pictures that nobody needs any more give their memory back. This counts what the
//! whole process uses, so it is the only test in its program.

#![cfg(windows)]

use std::time::Duration;

use motionwm::layout::{Rect, WindowId};
use motionwm::render::compositor::texture_pool::{
    GpuTexturePool, SnapshotScale, TexturePoolConfig, Upload,
};
use motionwm::render::d3d11::{D3d11Context, DriverBackend};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice3, IDCompositionDesktopDevice,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
    DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3,
};
use windows::core::Interface;

const WIDTH: u32 = 2048;
const HEIGHT: u32 = 1024;
/// How much one picture takes.
const PICTURE_MB: i64 = 8;
/// What a driver may keep. This is less than the two pictures that an Intel Arc wants.
const LATE_MB: i64 = PICTURE_MB + 1;

fn capture(gpu: &D3d11Context) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: WIDTH,
        Height: HEIGHT,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe {
        gpu.device()
            .CreateTexture2D(&desc, None, Some(&mut texture))
    }
    .unwrap();
    texture.unwrap()
}

struct Desk {
    gpu: D3d11Context,
    dcomp: IDCompositionDesktopDevice,
    source: ID3D11Texture2D,
    pool: GpuTexturePool,
}

impl Desk {
    fn paint(&mut self, window: u32, height: u32) {
        let rect = Rect::new(0, 0, WIDTH as i32, height as i32);
        let scale = SnapshotScale {
            dpi_x: 96,
            hdr_white_level: None,
        };
        let upload = Upload {
            texture: &self.source,
            size: (WIDTH, height),
            is_opaque: true,
        };
        self.pool
            .upload_validated(
                &self.gpu,
                &self.dcomp,
                WindowId(window),
                1,
                100,
                0,
                scale,
                rect,
                rect,
                upload,
                100,
                1,
                None,
                None,
                None,
                None,
                0,
                0,
            )
            .unwrap();
        unsafe { self.dcomp.Commit() }.unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }

    /// The graphics memory in use in MB, after the rounds that the engine makes at rest.
    fn used(&self) -> i64 {
        self.pool.free_memory();
        for round in 0..6 {
            unsafe { self.dcomp.Commit() }.unwrap();
            self.gpu.trim_gpu_memory(round == 1);
            std::thread::sleep(Duration::from_millis(50));
        }
        let adapter = unsafe { self.gpu.dxgi_device().GetAdapter() }.unwrap();
        let adapter: IDXGIAdapter3 = adapter.cast().unwrap();
        let groups = [
            DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
            DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
        ];
        let bytes = groups.map(|group| {
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            unsafe { adapter.QueryVideoMemoryInfo(0, group, &mut info) }.unwrap();
            info.CurrentUsage
        });
        (bytes.iter().sum::<u64>() / (1024 * 1024)) as i64
    }
}

#[test]
fn a_picture_that_nobody_needs_gives_its_memory_back() {
    let gpu = D3d11Context::new().unwrap();
    if gpu.backend() == DriverBackend::Warp {
        return;
    }
    let dcomp = unsafe { DCompositionCreateDevice3(gpu.dxgi_device()) }.unwrap();
    let mut desk = Desk {
        source: capture(&gpu),
        pool: GpuTexturePool::new(TexturePoolConfig::default()),
        gpu,
        dcomp,
    };
    let start = desk.used();
    let pictures = 6;
    for window in 0..pictures {
        desk.paint(window, HEIGHT);
    }
    let full = desk.used() - start;
    let expected = i64::from(pictures) * PICTURE_MB;
    assert!(
        (expected..=expected + PICTURE_MB).contains(&full),
        "{full} MB"
    );

    // A newer picture takes the place of the old one, not more.
    for window in 0..pictures {
        desk.paint(window, HEIGHT);
    }
    let again = desk.used() - start;
    assert!(again <= full + LATE_MB, "{again} MB after {full} MB");

    // Neither do pictures of other sizes stay after they had to go.
    for step in 0..24 {
        desk.paint(step % pictures, HEIGHT - 8 * step);
    }
    for window in 0..pictures {
        assert!(desk.pool.remove_window(WindowId(window)) > 0);
    }
    let left = desk.used() - start;
    assert!(left <= LATE_MB, "{left} MB are left");
}
