//! Hardware-decoded playback that hands frames to our own renderer.

use anyhow::{Context, Result};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToUInt64WithDefault;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{BSTR, Interface, implement};

use crate::gfx::Gfx;
use crate::{Hwnd, WM_PLAYER};

#[implement(IMFMediaEngineNotify)]
struct Notify(Hwnd);

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> windows::core::Result<()> {
        // Called from engine threads; the window thread reacts.
        unsafe { PostMessageW(Some(self.0.0), WM_PLAYER, WPARAM(event as usize), LPARAM(0)) }
    }
}

struct Surface {
    texture: ID3D11Texture2D,
    bitmap: ID2D1Bitmap1,
    size: (u32, u32),
}

pub struct Player {
    engine: IMFMediaEngineEx,
    _manager: IMFDXGIDeviceManager,
    surface: Option<Surface>,
    last_frame: i64,
    /// A seek or load is in flight, so a new frame is due even while paused.
    waiting: bool,
    pub failed: bool,
    has_frame: bool,
    volume: f32,
    muted: bool,
    speed: f64,
}

impl Player {
    pub fn new(hwnd: HWND, gfx: &Gfx) -> Result<Self> {
        unsafe {
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("no DXGI device manager")?;
            manager.ResetDevice(&gfx.device, token)?;

            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.context("no attribute store")?;
            let notify: IMFMediaEngineNotify = Notify(Hwnd(hwnd)).into();
            attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager)?;
            let format = DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32;
            attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, format)?;
            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let engine = factory.CreateInstance(0, &attrs)?.cast()?;
            Ok(Self {
                engine,
                _manager: manager,
                surface: None,
                last_frame: -1,
                waiting: false,
                failed: false,
                has_frame: false,
                volume: 0.8,
                muted: false,
                speed: 1.0,
            })
        }
    }

    pub fn open(&mut self, path: &str) {
        self.has_frame = false;
        self.failed = false;
        self.waiting = true;
        self.last_frame = -1;
        unsafe {
            _ = self.engine.Pause();
            self.failed = self.engine.SetSource(&BSTR::from(path)).is_err();
        }
        self.apply_volume();
    }

    /// Lets go of the video and the memory it takes.
    pub fn close(&mut self, gfx: &Gfx) {
        if let Ok(mut fresh) = Self::new(gfx.hwnd, gfx) {
            (fresh.volume, fresh.muted) = (self.volume, self.muted);
            fresh.apply_volume();
            *self = fresh;
        }
    }

    pub fn on_event(&mut self, event: u32) {
        match MF_MEDIA_ENGINE_EVENT(event as i32) {
            MF_MEDIA_ENGINE_EVENT_ERROR => (self.failed, self.waiting) = (true, false),
            // Loading resets the rate.
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => self.apply_speed(),
            _ => {}
        }
    }

    /// Fetches the frame due now, if any. Returns whether there is a new one.
    pub fn tick(&mut self, gfx: &Gfx) -> Result<bool> {
        if !self.busy() {
            return Ok(false);
        }
        unsafe {
            let Ok(time) = self.engine.OnVideoStreamTick() else {
                return Ok(false);
            };
            // Success without a new frame repeats the time or reports zero.
            if time == self.last_frame || (time == 0 && self.last_frame > 0 && self.time() > 0.1) {
                return Ok(false);
            }
            let (mut w, mut h) = (0, 0);
            if self
                .engine
                .GetNativeVideoSize(Some(&mut w), Some(&mut h))
                .is_err()
                || w == 0
            {
                return Ok(false);
            }
            if self.surface.as_ref().is_none_or(|s| s.size != (w, h)) {
                let (texture, bitmap) = gfx.video_surface(w, h)?;
                self.surface = Some(Surface {
                    texture,
                    bitmap,
                    size: (w, h),
                });
            }
            let surface = self.surface.as_ref().context("no surface")?;
            let area = RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            };
            if self
                .engine
                .TransferVideoFrame(&surface.texture, None, &area, None)
                .is_err()
            {
                return Ok(false);
            }
            self.last_frame = time;
            self.has_frame = true;
            self.waiting = self.engine.IsSeeking().as_bool();
            Ok(true)
        }
    }

    /// Whether frames may arrive without user input.
    pub fn busy(&self) -> bool {
        !self.failed && (self.waiting || self.playing())
    }

    pub fn frame(&self) -> Option<(&ID2D1Bitmap1, f32)> {
        let s = self.surface.as_ref().filter(|_| self.has_frame)?;
        Some((&s.bitmap, s.size.0 as f32 / s.size.1 as f32))
    }

    pub fn playing(&self) -> bool {
        unsafe { !self.engine.IsPaused().as_bool() && !self.engine.IsEnded().as_bool() }
    }

    pub fn toggle(&mut self) {
        unsafe {
            if self.playing() {
                _ = self.engine.Pause();
            } else {
                if self.engine.IsEnded().as_bool() {
                    self.seek(0.0, true);
                }
                _ = self.engine.Play();
            }
        }
    }

    pub fn time(&self) -> f64 {
        unsafe { self.engine.GetCurrentTime() }.max(0.0)
    }

    pub fn duration(&self) -> f64 {
        let d = unsafe { self.engine.GetDuration() };
        if d.is_finite() { d } else { 0.0 }
    }

    /// `exact` lands on the precise frame; otherwise on a nearby keyframe,
    /// which keeps up while dragging.
    pub fn seek(&mut self, time: f64, exact: bool) {
        let mode = if exact {
            MF_MEDIA_ENGINE_SEEK_MODE_NORMAL
        } else {
            MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE
        };
        let time = time.clamp(0.0, (self.duration() - 0.05).max(0.0));
        self.waiting = true;
        unsafe { _ = self.engine.SetCurrentTimeEx(time, mode) };
    }

    /// Pauses one frame later or earlier.
    pub fn step(&mut self, forward: bool) {
        if self.playing() {
            self.toggle();
        }
        if forward {
            self.waiting = true;
            unsafe { _ = self.engine.FrameStep(true) };
        } else {
            // The engine steps back several at once, but seeking lands on the
            // closest frame.
            let now = self.last_frame as f64 / 1e7;
            self.seek(now - self.frame_length(), true);
        }
    }

    /// In seconds.
    fn frame_length(&self) -> f64 {
        let rate = |stream| unsafe {
            let rate = self.engine.GetStreamAttribute(stream, &MF_MT_FRAME_RATE);
            rate.map_or(0, |r| PropVariantToUInt64WithDefault(&r, 0))
        };
        let streams = unsafe { self.engine.GetNumberOfStreams() }.unwrap_or(0);
        let rate = (0..streams).map(rate).find(|r| *r != 0);
        // Frames in the upper half, for as many seconds as the lower.
        let rate = rate.map_or(60.0, |r| (r >> 32) as f64 / (r as u32).max(1) as f64);
        1.0 / rate.clamp(10.0, 500.0)
    }

    pub fn volume(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        self.muted = false;
        self.apply_volume();
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        self.apply_volume();
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn cycle_speed(&mut self) {
        self.speed = match self.speed {
            s if s < 1.0 => 1.0,
            s if s < 1.5 => 1.5,
            s if s < 2.0 => 2.0,
            s if s < 4.0 => 4.0,
            _ => 0.5,
        };
        self.apply_speed();
    }

    fn apply_speed(&self) {
        unsafe {
            _ = self.engine.SetDefaultPlaybackRate(self.speed);
            _ = self.engine.SetPlaybackRate(self.speed);
        }
    }

    fn apply_volume(&self) {
        // Perceived loudness is roughly quadratic.
        let volume = self.volume() as f64;
        unsafe { _ = self.engine.SetVolume(volume * volume) };
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe { _ = self.engine.Shutdown() };
    }
}
