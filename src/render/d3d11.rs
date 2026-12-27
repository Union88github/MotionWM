use std::fmt;
#[cfg(windows)]
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum DriverBackend {
    Hardware,
    Warp,
}

#[derive(Clone, Eq, PartialEq, Debug)]
pub enum D3d11Error {
    CreateDeviceFailed(String),
    DxgiCastFailed(String),
    DeviceRemoved(i32),
    UnsupportedPlatform,
}

impl fmt::Display for D3d11Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CreateDeviceFailed(msg) => write!(f, "D3D11CreateDevice failed: {msg}"),
            Self::DxgiCastFailed(msg) => write!(f, "IDXGIDevice cast failed: {msg}"),
            Self::DeviceRemoved(hr) => write!(f, "D3D11 device removed (HRESULT=0x{hr:08x})"),
            Self::UnsupportedPlatform => write!(f, "Direct3D 11 requires Windows"),
        }
    }
}

impl std::error::Error for D3d11Error {}

/// Reusable Direct3D 11 device & immediate context owned by MotionWM for DirectComposition
/// surfaces and shared with Windows Graphics Capture for zero-copy GPU texture caching.
#[cfg(windows)]
#[derive(Clone)]
pub struct D3d11Context {
    device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    dxgi_device: windows::Win32::Graphics::Dxgi::IDXGIDevice,
    backend: DriverBackend,
    context_lock: Arc<Mutex<()>>,
}

#[cfg(windows)]
unsafe impl Send for D3d11Context {}
#[cfg(windows)]
unsafe impl Sync for D3d11Context {}

#[cfg(windows)]
impl D3d11Context {
    /// Creates a BGRA-capable D3D11 device (Hardware preferred, WARP fallback).
    pub fn new() -> Result<Self, D3d11Error> {
        use windows::Win32::Graphics::Direct3D::{
            D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_11_1,
        };
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS, D3D11_SDK_VERSION,
            D3D11CreateDevice, ID3D11Multithread,
        };
        use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIDevice1};
        use windows::core::Interface;

        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        // A driver starts a thread per core for its shader compiler, which is worth it for a
        // game. MotionWM has four small shaders, and those threads took 26 to 60 MB.
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT
            | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
        let mut device = None;
        let mut context = None;

        let backend = match unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        } {
            Ok(()) => DriverBackend::Hardware,
            Err(_) => {
                unsafe {
                    D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_WARP,
                        windows::Win32::Foundation::HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )
                }
                .map_err(|e| D3d11Error::CreateDeviceFailed(e.to_string()))?;
                DriverBackend::Warp
            }
        };

        let device = device.ok_or_else(|| {
            D3d11Error::CreateDeviceFailed("D3D11CreateDevice returned null device".to_owned())
        })?;
        let context = context.ok_or_else(|| {
            D3d11Error::CreateDeviceFailed("D3D11CreateDevice returned null context".to_owned())
        })?;
        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| D3d11Error::DxgiCastFailed(e.to_string()))?;

        // Enable driver-level multithread protection so DirectComposition (UI thread)
        // and WGC capture/probing (worker thread) can share one D3D11 GPU device.
        if let Ok(mt) = context.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        // Keep DXGI frame latency at 1 frame to minimize compositor queuing delay.
        if let Ok(dxgi1) = dxgi_device.cast::<IDXGIDevice1>() {
            unsafe {
                let _ = dxgi1.SetMaximumFrameLatency(1);
            }
        }

        Ok(Self {
            device,
            context,
            dxgi_device,
            backend,
            context_lock: Arc::new(Mutex::new(())),
        })
    }

    pub fn backend(&self) -> DriverBackend {
        self.backend
    }

    pub fn device(&self) -> &windows::Win32::Graphics::Direct3D11::ID3D11Device {
        &self.device
    }

    pub fn immediate_context(&self) -> &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext {
        &self.context
    }

    pub fn dxgi_device(&self) -> &windows::Win32::Graphics::Dxgi::IDXGIDevice {
        &self.dxgi_device
    }

    /// Acquires the immediate-context serialization guard for multi-call GPU
    /// sequences (`BeginDraw`/`CopySubresourceRegion`/`EndDraw` or `Map`/`Unmap`).
    pub fn lock_context(&self) -> MutexGuard<'_, ()> {
        self.context_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Submits pending D3D11 immediate-context commands and processes deferred
    /// destruction of released GPU textures/shared WGC surfaces.
    pub fn flush(&self) {
        let _guard = self.lock_context();
        unsafe {
            self.immediate_context().Flush();
        }
    }

    /// Gives back the memory that nobody needs any more. A driver only looks for that when it
    /// ends work that somebody asks about, and it frees what the round before has found. So
    /// this takes at least two calls, a few milliseconds apart.
    ///
    /// The driver of an Intel Arc then keeps up to 20 MB, or one texture of any size, until
    /// something large goes. `with_reserve` makes and drops such a thing. It is never used, so
    /// that takes 0.3 ms, and it needs up to four more calls to go.
    pub fn trim_gpu_memory(&self, with_reserve: bool) {
        use windows::Win32::Graphics::Direct3D11::{D3D11_QUERY_DESC, D3D11_QUERY_EVENT};
        use windows::Win32::Graphics::Dxgi::IDXGIDevice3;
        use windows::core::Interface;

        let question = D3D11_QUERY_DESC {
            Query: D3D11_QUERY_EVENT,
            MiscFlags: 0,
        };
        let mut end = None;
        let _ = unsafe { self.device.CreateQuery(&question, Some(&mut end)) };
        if with_reserve {
            self.make_large_texture();
        }
        let _guard = self.lock_context();
        unsafe {
            self.immediate_context().ClearState();
            if let Some(end) = &end {
                self.immediate_context().End(end);
            }
            self.immediate_context().Flush();
        }
        if let Ok(dxgi3) = self.dxgi_device.cast::<IDXGIDevice3>() {
            unsafe {
                dxgi3.Trim();
            }
        }
    }

    /// 32 MB, which are free again at once.
    fn make_large_texture(&self) {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
        };

        let desc = D3D11_TEXTURE2D_DESC {
            Width: 4096,
            Height: 2048,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        let _ = unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) };
    }

    /// Whether the device works, on the graphics card that a new one would get. A dock can
    /// bring another card.
    pub fn is_current(&self) -> bool {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1};

        let card = |adapter: IDXGIAdapter| unsafe { adapter.GetDesc() }.map(|d| d.AdapterLuid);
        let used = unsafe { self.dxgi_device.GetAdapter() }.and_then(card);
        let first = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }
            .and_then(|factory| unsafe { factory.EnumAdapters(0) })
            .and_then(card);
        self.check_device_healthy().is_ok()
            && matches!((used, first), (Ok(used), Ok(first)) if used == first)
    }

    /// How many others hold on to the device. Windows takes a moment to let go of it.
    #[cfg(test)]
    pub(crate) fn owners_left(self) -> u32 {
        use windows::core::{IUnknown_Vtbl, Interface};

        let device = self.device.clone();
        drop(self);
        let mut left = u32::MAX;
        for _ in 0..300 {
            unsafe {
                let table = *device.as_raw().cast::<*const IUnknown_Vtbl>();
                ((*table).AddRef)(device.as_raw());
                left = ((*table).Release)(device.as_raw()) - 1;
            }
            if left == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        left
    }

    /// Checks whether the GPU adapter was reset or removed (display sleep / TDR).
    pub fn check_device_healthy(&self) -> Result<(), D3d11Error> {
        match unsafe { self.device.GetDeviceRemovedReason() } {
            Ok(()) => Ok(()),
            Err(err) => Err(D3d11Error::DeviceRemoved(err.code().0)),
        }
    }
}
