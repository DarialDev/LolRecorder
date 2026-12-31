//! Smaller copies of a clip, to share it.
//!
//! Unlike cutting, this encodes the video again: as H.264, which plays
//! everywhere, with the converter that comes with Windows.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use windows::Foundation::{AsyncStatus, Rect, Size};
use windows::Media::Effects::VideoTransformEffectDefinition;
use windows::Media::MediaProperties::{MediaEncodingProfile, VideoEncodingQuality};
use windows::Media::Transcoding::MediaTranscoder;
use windows::Storage::{CreationCollisionOption, StorageFile, StorageFolder};
use windows::core::HSTRING;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Export {
    /// Largest file, in bytes.
    pub max_bytes: Option<u64>,
    /// Only the middle of the picture, for phones.
    pub vertical: bool,
}

const AUDIO_BITRATE: u32 = 128_000;
/// Best quality worth its size, in bits per second.
const BEST: f64 = 12_000_000.0;
/// Below this not even a small picture is watchable.
const WORST: f64 = 250_000.0;
/// Part of the allowed size to aim for.
const AIM: f64 = 0.92;

/// Size of the picture for a bitrate: a small sharp one looks better than a
/// large one full of blocks.
fn picture(width: u32, height: u32, bitrate: f64, vertical: bool) -> (u32, u32) {
    let (width, height) = match vertical {
        true => (height as f64 * 9.0 / 16.0, height as f64),
        false => (width as f64, height as f64),
    };
    let longest: f64 = match bitrate {
        b if b >= 5_000_000.0 => 1920.0,
        b if b >= 1_800_000.0 => 1280.0,
        b if b >= 900_000.0 => 960.0,
        _ => 640.0,
    };
    let scale = (longest / width.max(height)).min(1.0);
    let even = |side: f64| ((side * scale / 2.0).round() as u32 * 2).max(2);
    (even(width), even(height))
}

/// Writes a copy of `input` to `output`. `progress` goes from 0 to 1 and the
/// calling thread must have COM initialised.
pub fn export(
    input: &Path,
    output: &Path,
    options: Export,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> Result<()> {
    // Has its name only once it is complete.
    let unfinished = output.with_extension("part");
    let result = shrink(input, &unfinished, options, cancel, progress)
        .and_then(|()| Ok(std::fs::rename(&unfinished, output)?));
    if result.is_err() {
        _ = std::fs::remove_file(&unfinished);
    }
    result
}

fn shrink(
    input: &Path,
    output: &Path,
    options: Export,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> Result<()> {
    let source = StorageFile::GetFileFromPathAsync(&HSTRING::from(input))?.join()?;
    let video = source.Properties()?.GetVideoPropertiesAsync()?.join()?;
    let seconds = video.Duration()?.duration as f64 / 1e7;
    let (width, height) = (video.Width()?, video.Height()?);
    ensure!(seconds > 0.0 && width > 0 && height > 0, "unreadable video");

    let allowed = |bytes: u64| bytes as f64 * 8.0 * AIM / seconds - AUDIO_BITRATE as f64;
    let mut bitrate = options.max_bytes.map_or(BEST, allowed).min(BEST);
    // Encoders do not always keep to the bitrate, so check and try again.
    for _ in 0..4 {
        ensure!(bitrate >= WORST, "the video is too long for that size");
        let size = picture(width, height, bitrate, options.vertical);
        let crop = options.vertical.then(|| {
            let part = height as f32 * 9.0 / 16.0;
            Rect {
                X: ((width as f32 - part) / 2.0).max(0.0),
                Y: 0.0,
                Width: part.min(width as f32),
                Height: height as f32,
            }
        });
        convert(
            &source,
            output,
            bitrate as u32,
            size,
            crop,
            cancel,
            &progress,
        )?;
        let bytes = std::fs::metadata(output)?.len();
        match options.max_bytes {
            Some(max) if bytes > max => bitrate *= max as f64 / bytes as f64 * AIM,
            _ => return Ok(()),
        }
    }
    bail!("the encoder ignores the size limit")
}

fn convert(
    source: &StorageFile,
    output: &Path,
    bitrate: u32,
    (width, height): (u32, u32),
    crop: Option<Rect>,
    cancel: &AtomicBool,
    progress: &impl Fn(f32),
) -> Result<()> {
    let folder = output.parent().context("no folder")?;
    let name = output.file_name().context("no name")?;
    let folder = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(folder))?.join()?;
    let replace = CreationCollisionOption::ReplaceExisting;
    let target = folder
        .CreateFileAsync(&HSTRING::from(name), replace)?
        .join()?;

    let profile = MediaEncodingProfile::CreateMp4(VideoEncodingQuality::HD1080p)?;
    let video = profile.Video()?;
    video.SetWidth(width)?;
    video.SetHeight(height)?;
    video.SetBitrate(bitrate)?;
    let rate = video.FrameRate()?;
    rate.SetNumerator(if bitrate >= 1_800_000 { 60 } else { 30 })?;
    rate.SetDenominator(1)?;
    profile.Audio()?.SetBitrate(AUDIO_BITRATE)?;

    let transcoder = MediaTranscoder::new()?;
    transcoder.SetHardwareAccelerationEnabled(true)?;
    if let Some(crop) = crop {
        let effect = VideoTransformEffectDefinition::new()?;
        effect.SetCropRectangle(crop)?;
        effect.SetOutputSize(Size {
            Width: width as f32,
            Height: height as f32,
        })?;
        use windows::Media::Effects::IVideoEffectDefinition;
        use windows::core::Interface;
        let effect: IVideoEffectDefinition = effect.cast()?;
        let settings = effect.Properties()?;
        transcoder.AddVideoEffectWithSettings(&effect.ActivatableClassId()?, true, &settings)?;
    }
    let ready = transcoder
        .PrepareFileTranscodeAsync(source, &target, &profile)?
        .join()?;
    ensure!(
        ready.CanTranscode()?,
        "cannot convert it: {:?}",
        ready.FailureReason()?
    );
    let work = ready.TranscodeAsync()?;
    let (sender, done) = std::sync::mpsc::channel();
    work.SetProgress(&windows::Foundation::AsyncActionProgressHandler::new(
        move |_, percent: f64| {
            _ = sender.send(percent);
            Ok(())
        },
    ))?;
    while work.Status()? == AsyncStatus::Started {
        if cancel.load(Ordering::Relaxed) {
            work.Cancel()?;
        }
        if let Some(percent) = done.try_iter().last() {
            progress(percent as f32 / 100.0);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Ok(work.GetResults()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_a_picture_for_the_bitrate() {
        assert_eq!(picture(2560, 1440, 12e6, false), (1920, 1080));
        assert_eq!(picture(2560, 1440, 4.5e6, false), (1280, 720));
        assert_eq!(picture(1280, 720, 12e6, false), (1280, 720));
        assert_eq!(picture(2560, 1440, 12e6, true), (810, 1440));
        assert_eq!(picture(1920, 1080, 1e6, true), (540, 960));
    }
}
