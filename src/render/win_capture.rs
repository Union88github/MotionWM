//! Timing, resource lifetimes and fallback checks shared by Windows capture workers.

/// Pixel tolerance when checking whether a window's frame bounds have settled
/// on the requested target dimensions.
pub const SETTLE_TOLERANCE_PX: i32 = 2;

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn bounds_settled(
    actual_width: i32,
    actual_height: i32,
    target_width: i32,
    target_height: i32,
) -> bool {
    actual_width.abs_diff(target_width) <= SETTLE_TOLERANCE_PX as u32
        && actual_height.abs_diff(target_height) <= SETTLE_TOLERANCE_PX as u32
}

#[cfg(windows)]
mod session;

#[cfg(windows)]
pub(crate) use platform::*;
#[cfg(windows)]
pub(crate) use session::{Capture, CaptureDevice, Opening};

#[cfg(windows)]
mod platform {
    use std::sync::Once;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows::Graphics::Capture::Direct3D11CaptureFrame;
    use windows::Win32::Foundation::{HWND, LPARAM, RPC_E_CHANGED_MODE, WPARAM};
    use windows::Win32::System::Com::CoIncrementMTAUsage;
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
    use windows::Win32::UI::WindowsAndMessaging::{
        SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, WM_NULL,
    };

    use super::bounds_settled;
    use crate::win32::{PlatformBackend, Win32Backend};

    // SystemRelativeTime is measured from the QPC epoch in 100 ns units.
    pub(crate) fn qpc_100ns() -> Option<i64> {
        let (mut ticks, mut frequency) = (0, 0);
        unsafe {
            QueryPerformanceFrequency(&mut frequency).ok()?;
            QueryPerformanceCounter(&mut ticks).ok()?;
        }
        if frequency <= 0 {
            return None;
        }
        i64::try_from(i128::from(ticks) * 10_000_000 / i128::from(frequency)).ok()
    }

    pub(crate) fn frame_qpc_to_origin_ns(origin: Instant, frame_qpc_100ns: i64) -> Option<u64> {
        let now_qpc = qpc_100ns()?;
        let now_ns = origin.elapsed().as_nanos() as u64;
        let age_100ns = now_qpc.saturating_sub(frame_qpc_100ns).max(0) as u64;
        Some(now_ns.saturating_sub(age_100ns.saturating_mul(100)))
    }

    pub(crate) struct RoInitGuard(bool);

    impl RoInitGuard {
        pub(crate) fn init() -> Self {
            // Windows works on captures in threads of its own, for a moment longer than they
            // last. Once no thread of ours needs that code any more, it would unload it below
            // them, and the process would crash.
            static KEPT: Once = Once::new();
            KEPT.call_once(|| {
                let _ = unsafe { CoIncrementMTAUsage() };
            });
            match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
                Ok(()) => Self(true),
                Err(err) if err.code() == RPC_E_CHANGED_MODE => Self(false),
                Err(_) => Self(false),
            }
        }
    }

    impl Drop for RoInitGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { RoUninitialize() };
            }
        }
    }

    /// Waits for a worker that was told to stop. Windows may never let it go from a call, and
    /// then it stays behind.
    pub(crate) fn end_worker(worker: JoinHandle<()>) {
        let begun = Instant::now();
        while !worker.is_finished() {
            if begun.elapsed() > Duration::from_secs(1) {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let _ = worker.join();
    }

    pub(crate) struct FrameGuard(pub(crate) Direct3D11CaptureFrame);

    impl Drop for FrameGuard {
        fn drop(&mut self) {
            let _ = self.0.Close();
        }
    }

    pub(crate) fn fallback_bounds_ready(
        backend: &Win32Backend,
        hwnd: isize,
        target_width: i32,
        target_height: i32,
    ) -> bool {
        if hwnd == 0 {
            return false;
        }

        let Some(bounds) = backend.extended_frame_bounds(hwnd) else {
            return false;
        };
        if !bounds_settled(bounds.width, bounds.height, target_width, target_height) {
            return false;
        }

        let res = unsafe {
            SendMessageTimeoutW(
                HWND(hwnd as *mut _),
                WM_NULL,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_NORMAL,
                16,
                None,
            )
        };
        res.0 != 0
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::Graphics::Capture::GraphicsCaptureSession;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::core::w;

    #[test]
    fn a_stuck_worker_is_left_behind() {
        let (keeps_it, waits) = std::sync::mpsc::channel::<()>();
        let begun = std::time::Instant::now();
        end_worker(std::thread::spawn(move || {
            let _ = waits.recv();
        }));
        assert!(begun.elapsed().as_secs() < 5);
        drop(keeps_it);
    }

    #[test]
    fn windows_keeps_its_capture_code_after_the_last_capture_thread() {
        let is_loaded = || unsafe { GetModuleHandleW(w!("GraphicsCapture.dll")) }.is_ok();
        let capture = std::thread::spawn(move || {
            let _guard = RoInitGuard::init();
            let _ = GraphicsCaptureSession::IsSupported();
            is_loaded()
        });
        assert!(capture.join().unwrap(), "nothing has loaded it");
        assert!(is_loaded());
    }
}
