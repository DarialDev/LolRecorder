//! Windows Graphics Capture session that keeps only the newest frame.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{Interface, factory};

use crate::clock;
use crate::gpu::Gpu;
use crate::target::Target;

/// One frame being converted, one pending, one in delivery, one spare.
const POOL_SIZE: i32 = 4;

/// A captured frame. Its buffer goes back to the pool on drop.
pub struct Frame {
    frame: Direct3D11CaptureFrame,
    pub texture: ID3D11Texture2D,
    pub size: SizeInt32,
    /// When the compositor produced it, on the [`crate::clock`] timeline.
    pub time: i64,
}

impl Frame {
    fn new(frame: Direct3D11CaptureFrame) -> windows::core::Result<Self> {
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        Ok(Self {
            texture: unsafe { access.GetInterface()? },
            size: frame.ContentSize()?,
            time: frame.SystemRelativeTime()?.ticks(),
            frame,
        })
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        _ = self.frame.Close();
    }
}

/// Tells apart frames Windows never produced from frames we received late.
#[derive(Clone, Copy, Debug, Default)]
pub struct Delivery {
    last: i64,
    /// Times that more than 25 ms passed between two consecutive frames.
    pub gaps: u64,
    pub longest_gap_ms: f64,
    /// Frames handed to us more than 10 ms after they were composed.
    pub late: u64,
    pub longest_delay_ms: f64,
}

impl Delivery {
    fn add(&mut self, time: i64, now: i64) {
        let gap = if self.last == 0 { 0 } else { time - self.last };
        let delay = now - time;
        self.last = time;
        self.gaps += (gap > 250_000) as u64;
        self.late += (delay > 100_000) as u64;
        self.longest_gap_ms = self.longest_gap_ms.max(gap as f64 / 10_000.0);
        self.longest_delay_ms = self.longest_delay_ms.max(delay as f64 / 10_000.0);
    }
}

#[derive(Default)]
struct Shared {
    delivery: Mutex<Delivery>,
    pending: Mutex<Option<Frame>>,
    arrived: AtomicU64,
}

pub struct Capture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    shared: Arc<Shared>,
    pub size: SizeInt32,
}

impl Capture {
    pub fn start(gpu: &Gpu, target: Target) -> Result<Self> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(target.hwnd) }
            .context("this window cannot be captured")?;
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &gpu.winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            POOL_SIZE,
            size,
        )?;

        let shared = Arc::new(Shared::default());
        let sink = shared.clone();
        pool.FrameArrived(&TypedEventHandler::new(
            move |pool: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                let frame = Frame::new(pool.ok()?.TryGetNextFrame()?)?;
                sink.arrived.fetch_add(1, Ordering::Relaxed);
                sink.delivery.lock().unwrap().add(frame.time, clock::now());
                let stale = sink.pending.lock().unwrap().replace(frame);
                drop(stale);
                Ok(())
            },
        ))?;

        let session = pool.CreateCaptureSession(&item)?;
        // Both are missing on older Windows 10 builds; recording still works.
        _ = session.SetIsBorderRequired(false);
        _ = session.SetIsCursorCaptureEnabled(true);
        // The default interval (~16.7 ms) beats against high refresh rate monitors
        // and loses frames even from a steady 60 fps source.
        _ = session.SetMinUpdateInterval(TimeSpan::from_millis(1));
        session.StartCapture()?;
        Ok(Self {
            pool,
            session,
            shared,
            size,
        })
    }

    pub fn take_latest(&self) -> Option<Frame> {
        self.shared.pending.lock().unwrap().take()
    }

    pub fn delivery(&self) -> Delivery {
        *self.shared.delivery.lock().unwrap()
    }

    pub fn arrived(&self) -> u64 {
        self.shared.arrived.load(Ordering::Relaxed)
    }

    /// Must be called when a frame's content size stops matching the pool.
    pub fn resize(&mut self, gpu: &Gpu, size: SizeInt32) -> Result<()> {
        self.pool.Recreate(
            &gpu.winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            POOL_SIZE,
            size,
        )?;
        self.size = size;
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        _ = self.session.Close();
        _ = self.pool.Close();
    }
}
