use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Result, anyhow};
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};

use crate::audio::{self, AudioStats, Inputs, Microphone, Sound};
use crate::capture::{Capture, Delivery, Frame};
use crate::clock::{self, HNS_PER_SEC, Timer};
use crate::convert::Converter;
use crate::encoder::{Codec, VideoFormat};
use crate::gpu::Gpu;
use crate::target::Target;
use crate::writer::{EncodeStats, Writer};

pub struct Settings {
    pub output: PathBuf,
    /// Shrink the video to at most this height.
    pub max_height: Option<u32>,
    pub fps: u32,
    pub codec: Codec,
    /// Average bits per second, or `None` for constant quality.
    pub bitrate: Option<u32>,
    pub sound: Sound,
    /// Other programs to record, by executable. They are already part of
    /// `Sound::System`.
    pub apps: Vec<String>,
    pub microphone: Option<Microphone>,
    /// 1.0 leaves the microphone as it is.
    pub microphone_volume: f32,
    /// Take the background noise out of the microphone.
    pub denoise: bool,
    /// Keep each source on its own track too, before the one with everything.
    pub separate_tracks: bool,
    pub max_duration: Option<Duration>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub width: u32,
    pub height: u32,
    pub seconds: f64,
    /// Frames the game presented to the capture API.
    pub arrived: u64,
    pub written: u64,
    /// Written again because the game showed nothing new; expected when it
    /// renders slower than the recording rate.
    pub repeated: u64,
    pub delivery: Delivery,
    pub encoded: EncodeStats,
    /// Lost because the encoder could not keep up.
    pub dropped_encoder: u64,
    /// Time slots lost because our own thread woke up too late.
    pub dropped_late: u64,
    /// Average age of a new frame when we picked it up, in milliseconds.
    pub frame_age_ms: f64,
    /// CPU time spent per frame on our thread, in milliseconds.
    pub work_ms_avg: f64,
    pub work_ms_p99: f64,
    pub work_ms_max: f64,
    pub audio: Vec<AudioStats>,
}

struct MediaFoundation;

impl MediaFoundation {
    fn start() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        }
        Ok(Self)
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        unsafe { _ = MFShutdown() };
    }
}

/// Even dimensions, as encoders need, with the shape of `width` x `height`.
fn output_size(width: u32, height: u32, max_height: Option<u32>) -> (u32, u32) {
    match max_height {
        Some(max) if max < height => {
            let width = (width as u64 * max as u64 + height as u64 / 2) / height as u64;
            (width as u32 & !1, max & !1)
        }
        _ => (width & !1, height & !1),
    }
}

/// Records `target` until `stop` is set, the window closes or the time is up.
/// Calls `started` at the recording's time zero.
pub fn record(
    target: Target,
    settings: &Settings,
    stop: &AtomicBool,
    started: impl FnOnce(),
) -> Result<Report> {
    let _mf = MediaFoundation::start()?;
    let gpu = Gpu::new()?;
    let mut capture = Capture::start(&gpu, target)?;
    let first = first_frame(&capture)?;

    let content = target.content_rect(first.size);
    let (width, height) = output_size(
        (content.right - content.left) as u32,
        (content.bottom - content.top) as u32,
        settings.max_height,
    );
    let format = VideoFormat {
        codec: settings.codec,
        width,
        height,
        fps: settings.fps,
        bitrate: settings.bitrate,
    };
    let inputs = Inputs::new(
        target.pid,
        settings.sound,
        &settings.apps,
        settings.microphone.as_ref(),
        settings.microphone_volume,
    )
    .denoise(settings.denoise)
    .separate(settings.separate_tracks);
    let tracks = inputs.tracks();
    let writer = Writer::create(&gpu, &settings.output, &format, &tracks)?;

    let start = clock::now();
    started();
    let audio_stop = AtomicBool::new(false);
    let (video, audio) = thread::scope(|scope| {
        let audio = (!tracks.is_empty())
            .then(|| scope.spawn(|| audio::run(&writer, &inputs, start, &audio_stop)));
        let video = video_loop(
            &gpu,
            &mut capture,
            &writer,
            target,
            settings,
            &format,
            first,
            start,
            stop,
        );
        audio_stop.store(true, Ordering::Relaxed);
        let audio = audio
            .map(|handle| {
                handle
                    .join()
                    .map_err(|_| anyhow!("the audio thread panicked"))?
            })
            .transpose();
        (video, audio)
    });
    // Whatever failed, still close the file so the footage survives.
    let encoded = writer.finish()?;
    let mut report = video?;
    report.audio = audio?.unwrap_or_default();
    report.encoded = encoded;
    (report.width, report.height) = (width, height);
    Ok(report)
}

fn first_frame(capture: &Capture) -> Result<Frame> {
    for _ in 0..500 {
        if let Some(frame) = capture.take_latest() {
            return Ok(frame);
        }
        thread::sleep(Duration::from_millis(10));
    }
    Err(anyhow!(
        "the window produced no frames in 5 s (is it minimised?)"
    ))
}

#[allow(clippy::too_many_arguments)]
fn video_loop(
    gpu: &Gpu,
    capture: &mut Capture,
    writer: &Writer,
    target: Target,
    settings: &Settings,
    format: &VideoFormat,
    first: Frame,
    start: i64,
    stop: &AtomicBool,
) -> Result<Report> {
    unsafe { _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    let timer = Timer::new()?;
    let output = (format.width, format.height);
    let fps = settings.fps as i64;
    let slot_time = |slot: i64| slot * HNS_PER_SEC / fps;
    let last_slot = settings
        .max_duration
        .map(|d| (d.as_secs_f64() * fps as f64) as i64);

    let new_converter =
        |size| Converter::new(gpu, size, target.content_rect(size), output, settings.fps);
    let mut converter = new_converter(capture.size)?;
    let mut current = first;
    let mut report = Report::default();
    let mut work: Vec<f32> = Vec::new();
    let (mut age_sum, mut fresh_frames) = (0, 0);
    let arrived_before = capture.arrived();

    let mut slot = 0;
    while !stop.load(Ordering::Relaxed)
        && last_slot.is_none_or(|last| slot < last)
        && target.is_alive()
    {
        timer.wait_until(start + slot_time(slot))?;
        let begin = clock::now();
        let due = (begin - start) * fps / HNS_PER_SEC;
        if due > slot {
            report.dropped_late += (due - slot) as u64;
            slot = due;
        }

        let fresh = capture.take_latest();
        let repeated = fresh.is_none();
        if let Some(frame) = fresh {
            // The texture keeps the pool's size, so it stays valid for this
            // slot; the new pool takes effect from the next frame on.
            if frame.size != capture.size && frame.size.Width > 0 && frame.size.Height > 0 {
                capture.resize(gpu, frame.size)?;
                converter = new_converter(frame.size)?;
            }
            age_sum += begin - frame.time;
            fresh_frames += 1;
            current = frame;
        }

        let time = slot_time(slot);
        let written = writer.write_video(time, slot_time(slot + 1) - time, |texture, slice| {
            converter.convert(&current.texture, texture, slice)
        })?;
        if written {
            report.written += 1;
            report.repeated += repeated as u64;
        } else {
            report.dropped_encoder += 1;
        }
        work.push((clock::now() - begin) as f32 / 10_000.0);
        slot += 1;
    }

    report.seconds = (clock::now() - start) as f64 / HNS_PER_SEC as f64;
    report.arrived = capture.arrived() - arrived_before;
    report.delivery = capture.delivery();
    report.frame_age_ms = age_sum as f64 / fresh_frames.max(1) as f64 / 10_000.0;
    if !work.is_empty() {
        work.sort_by(f32::total_cmp);
        report.work_ms_avg = work.iter().sum::<f32>() as f64 / work.len() as f64;
        report.work_ms_p99 = work[(work.len() - 1) * 99 / 100] as f64;
        report.work_ms_max = work[work.len() - 1] as f64;
    }
    Ok(report)
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{}x{}, {:.1} s", self.width, self.height, self.seconds)?;
        writeln!(
            f,
            "game fps {:.1} | written {} | repeated {} | dropped: encoder {}, late {}",
            self.arrived as f64 / self.seconds.max(0.001),
            self.written,
            self.repeated,
            self.dropped_encoder,
            self.dropped_late,
        )?;
        let e = &self.encoded;
        writeln!(
            f,
            "encoder: {} packets, {} empty, {:.1} Mbps",
            e.packets,
            e.empty,
            e.bytes as f64 * 8.0 / self.seconds.max(0.001) / 1e6,
        )?;
        let d = &self.delivery;
        writeln!(
            f,
            "capture: {} gaps over 25 ms (longest {:.0} ms), {} late frames (longest {:.0} ms)",
            d.gaps, d.longest_gap_ms, d.late, d.longest_delay_ms,
        )?;
        write!(
            f,
            "frame age {:.1} ms | work per frame: avg {:.2} ms, p99 {:.2} ms, max {:.2} ms",
            self.frame_age_ms, self.work_ms_avg, self.work_ms_p99, self.work_ms_max
        )?;
        for a in &self.audio {
            let seconds = |frames: i64| frames as f64 / crate::aac::SAMPLE_RATE as f64;
            write!(
                f,
                "\n{}: {} packets, peak {:.0} dB, silence added {:.2} s, trimmed {:.2} s, untimed {}",
                a.source,
                a.packets,
                20.0 * a.peak.max(1e-5).log10(),
                seconds(a.silence_frames),
                seconds(a.trimmed_frames),
                a.untimed_packets
            )?;
            if let Some(error) = &a.error {
                write!(f, ", error: {error}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::output_size;

    #[test]
    fn shrinks_but_never_enlarges() {
        assert_eq!(output_size(2560, 1440, None), (2560, 1440));
        assert_eq!(output_size(2560, 1440, Some(1080)), (1920, 1080));
        assert_eq!(output_size(3440, 1440, Some(1080)), (2580, 1080));
        assert_eq!(output_size(1921, 1081, Some(1440)), (1920, 1080));
    }
}
