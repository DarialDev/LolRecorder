//! Recordings on disk: listing, thumbnails and audio waveforms.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result};
use lolrec_engine::{Export, export};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_Media_Duration;
use windows::Win32::System::Com::StructuredStorage::PropVariantToUInt64WithDefault;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{
    IShellItem2, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK,
    SIIGBF_THUMBNAILONLY,
};
use windows::core::{HSTRING, Interface};

use crate::config::data_folder;
use crate::game::Game;
use crate::{Hwnd, WM_WAKE, clips, files, icons, storage};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Moment {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
}

impl Moment {
    pub fn now() -> Self {
        let t = unsafe { GetLocalTime() };
        Self {
            year: t.wYear,
            month: t.wMonth,
            day: t.wDay,
            hour: t.wHour,
            minute: t.wMinute,
        }
    }

    /// Understands our own names (2026-12-28 18-05-33) and Ascent's
    /// (12-28-2026-18-05).
    pub fn from_name(name: &str) -> Option<Self> {
        let n: Vec<u16> = name
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .map_while(|p| p.parse().ok())
            .collect();
        let (year, month, day) = match n[..] {
            [y, m, d, _, _, ..] if y > 1999 => (y, m, d),
            [m, d, y, _, _, ..] if y > 1999 => (y, m, d),
            _ => return None,
        };
        let (hour, minute) = (n[3], n[4]);
        ((1..=12).contains(&month) && (1..=31).contains(&day) && hour < 24 && minute < 60)
            .then_some(Self {
                year,
                month,
                day,
                hour,
                minute,
            })
    }

    /// Days since 1970-01-01.
    fn day_number(&self) -> i64 {
        let (m, d) = (self.month as i64, self.day as i64);
        let y = self.year as i64 - (m <= 2) as i64;
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
    }

    pub fn same_day(&self, other: &Self) -> bool {
        self.day_number() == other.day_number()
    }

    pub fn days_until(&self, later: &Self) -> i64 {
        later.day_number() - self.day_number()
    }

    pub fn day_label(&self, today: &Self) -> String {
        const DAYS: [&str; 7] = [
            "Jueves",
            "Viernes",
            "Sábado",
            "Domingo",
            "Lunes",
            "Martes",
            "Miércoles",
        ];
        const MONTHS: [&str; 12] = [
            "enero",
            "febrero",
            "marzo",
            "abril",
            "mayo",
            "junio",
            "julio",
            "agosto",
            "septiembre",
            "octubre",
            "noviembre",
            "diciembre",
        ];
        match today.day_number() - self.day_number() {
            0 => "Hoy".into(),
            1 => "Ayer".into(),
            _ => {
                let day = DAYS[self.day_number().rem_euclid(7) as usize];
                let mut label =
                    format!("{day} {} de {}", self.day, MONTHS[self.month as usize - 1]);
                if self.year != today.year {
                    label += &format!(" de {}", self.year);
                }
                label
            }
        }
    }

    pub fn clock(&self) -> String {
        format!("{}:{:02}", self.hour, self.minute)
    }
}

#[derive(Clone, Debug)]
pub struct Recording {
    pub path: PathBuf,
    pub start: Option<Moment>,
    pub name: String,
    /// For clips, the moment of the game they show.
    pub minute: Option<String>,
    /// Only for games recorded with their events.
    pub game: Option<Game>,
    modified: u64,
    size: u64,
}

/// Every recording in `folders`, newest first. `skip` is the file being
/// recorded right now.
pub fn scan(folders: &[PathBuf], skip: Option<&Path>) -> Vec<Recording> {
    let mut found: Vec<Recording> = folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .filter_map(|entry| Recording::read(&entry, skip))
        .collect();
    found.sort_by_key(|r| std::cmp::Reverse((r.start, r.modified)));
    found
}

impl Recording {
    fn read(entry: &std::fs::DirEntry, skip: Option<&Path>) -> Option<Self> {
        let path = entry.path();
        let is_video = path.extension()?.eq_ignore_ascii_case("mp4");
        let meta = entry.metadata().ok()?;
        if !is_video || meta.len() == 0 || Some(path.as_path()) == skip {
            return None;
        }
        let name = path.file_stem()?.to_string_lossy().into_owned();
        let modified = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs();
        let start = Moment::from_name(&name);
        Some(Self {
            game: Game::load(&path),
            minute: clips::minute(&name),
            path,
            start,
            name,
            modified,
            size: meta.len(),
        })
    }
}

pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub enum News {
    Info {
        path: PathBuf,
        /// Large, to show in place of the video.
        cover: bool,
        seconds: f64,
        thumb: Option<Thumb>,
    },
    Wave {
        path: PathBuf,
        levels: Vec<f32>,
    },
    Clip(Result<PathBuf>),
    Deleted(PathBuf, Result<()>),
    /// How far along the copy to share is, up to 1.
    Sharing(f32),
    Shared(Result<PathBuf>),
    Icon {
        name: String,
        picture: Option<Thumb>,
    },
}

/// Quick work with files.
pub enum Job {
    /// Saves a piece of a video, in seconds, as a clip.
    Clip {
        video: PathBuf,
        folder: PathBuf,
        piece: (f64, f64),
    },
    /// Joins several pieces in one.
    Montage {
        video: PathBuf,
        folder: PathBuf,
        pieces: Vec<(f64, f64)>,
    },
    /// To the Recycle Bin.
    Delete(PathBuf),
}

impl Job {
    fn run(self) -> News {
        match self {
            Self::Clip {
                video,
                folder,
                piece: (from, to),
            } => News::Clip(clips::save(&video, &folder, from, to)),
            Self::Montage {
                video,
                folder,
                pieces,
            } => News::Clip(clips::montage(&video, &folder, &pieces)),
            Self::Delete(video) => {
                let mut result = files::recycle(&video);
                // The player may take a moment to let go of it.
                for _ in 0..10 {
                    let hopeless = |e: &anyhow::Error| e.is::<files::NoBin>();
                    if !result.as_ref().is_err_and(|e| !hopeless(e)) || !video.exists() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(300));
                    result = files::recycle(&video);
                }
                if let (Ok(()), Some(name)) = (&result, video.file_stem()) {
                    storage::forget_waves(&[name.to_string_lossy().into_owned()]);
                }
                News::Deleted(video, result)
            }
        }
    }
}

/// Converts a video into `folder` under a new name.
fn share(
    video: &Path,
    folder: &Path,
    options: Export,
    cancel: &AtomicBool,
    progress: impl Fn(f32),
) -> Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let name = video.file_stem().context("no name")?.to_string_lossy();
    let kind = if options.vertical {
        "vertical"
    } else {
        "Discord"
    };
    let path = clips::free(folder, &format!("{name} {kind}"), "mp4").context("no free name")?;
    export(video, &path, options, cancel, progress)?;
    Ok(path)
}

/// Background workers. Results are collected with `news` after a `WM_WAKE`.
pub struct Workers {
    info: Sender<(PathBuf, i32, bool)>,
    wave: Sender<Recording>,
    job: Sender<Job>,
    icon: Sender<String>,
    send: Arc<dyn Fn(News) + Send + Sync>,
    pub news: Receiver<News>,
}

impl Workers {
    pub fn start(hwnd: Hwnd) -> Self {
        let (news_tx, news) = channel();
        let send = move |item| {
            _ = news_tx.send(item);
            hwnd.post(WM_WAKE);
        };
        let (info, info_rx) = channel::<(PathBuf, i32, bool)>();
        let send_info = send.clone();
        thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            for (path, width, cover) in info_rx {
                let read = || unsafe { shell_info(&path, width) }.unwrap_or((0.0, None));
                let (mut seconds, mut thumb) = read();
                // Windows may not be done with a file that was just written.
                for _ in 0..3 {
                    if thumb.is_some() || !path.exists() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(400));
                    (seconds, thumb) = read();
                }
                send_info(News::Info {
                    path,
                    cover,
                    seconds,
                    thumb,
                });
            }
        });
        let (job, job_rx) = channel::<Job>();
        let send_job = send.clone();
        thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            for job in job_rx {
                send_job(job.run());
            }
        });
        let (icon, icon_rx) = channel::<String>();
        let send_icon = send.clone();
        thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            for name in icon_rx {
                let picture = icons::load(&name).ok();
                send_icon(News::Icon { name, picture });
            }
        });
        let send_any = Arc::new(send.clone());
        let (wave, wave_rx) = channel::<Recording>();
        thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            while let Ok(mut item) = wave_rx.recv() {
                loop {
                    // Only the latest request matters.
                    while let Ok(newer) = wave_rx.try_recv() {
                        item = newer;
                    }
                    let mut next = None;
                    _ = waveform(&item, |levels| {
                        send(News::Wave {
                            path: item.path.clone(),
                            levels,
                        });
                        next = wave_rx.try_recv().ok();
                        next.is_none()
                    });
                    match next {
                        Some(newer) => item = newer,
                        None => break,
                    }
                }
            }
        });
        Self {
            info,
            wave,
            job,
            icon,
            send: send_any,
            news,
        }
    }

    pub fn request_info(&self, path: &Path, width: i32, cover: bool) {
        _ = self.info.send((path.to_owned(), width, cover));
    }

    pub fn request(&self, job: Job) {
        _ = self.job.send(job);
    }

    pub fn request_icon(&self, name: &str) {
        _ = self.icon.send(name.to_owned());
    }

    /// Makes a copy to share until `cancel` is set.
    pub fn share(&self, video: PathBuf, folder: PathBuf, options: Export, cancel: Arc<AtomicBool>) {
        let send = self.send.clone();
        thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            let progress = |part| send(News::Sharing(part));
            let result = share(&video, &folder, options, &cancel, progress);
            send(News::Shared(result));
        });
    }

    pub fn request_wave(&self, item: &Recording) {
        _ = self.wave.send(item.clone());
    }
}

/// Duration and thumbnail as Explorer sees them, so Windows caches both.
unsafe fn shell_info(path: &Path, width: i32) -> Result<(f64, Option<Thumb>)> {
    unsafe {
        let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let seconds = item.GetUInt64(&PKEY_Media_Duration).unwrap_or(0) as f64 / 1e7;
        let images: IShellItemImageFactory = item.cast()?;
        let size = SIZE {
            cx: width,
            cy: width * 9 / 16,
        };
        let thumb = images
            .GetImage(size, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)
            .ok()
            .and_then(|bitmap| {
                let thumb = read_bitmap(bitmap);
                _ = DeleteObject(bitmap.into());
                thumb
            });
        Ok((seconds, thumb))
    }
}

unsafe fn read_bitmap(bitmap: HBITMAP) -> Option<Thumb> {
    unsafe {
        let mut info = BITMAP::default();
        GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut info).cast()),
        );
        let (width, height) = (info.bmWidth, info.bmHeight.abs());
        if width <= 0 || height <= 0 {
            return None;
        }
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );
        _ = DeleteDC(dc);
        (lines == height).then_some(Thumb {
            width: width as u32,
            height: height as u32,
            pixels,
        })
    }
}

const WAVE_POINTS: usize = 400;

/// Loudness over time, 0..=1. Reports partial results while decoding, until
/// `report` returns false. Finished waveforms are cached.
fn waveform(item: &Recording, mut report: impl FnMut(Vec<f32>) -> bool) -> Result<()> {
    let cache = data_folder()
        .context("no LOCALAPPDATA")?
        .join("waves")
        .join(format!("{}-{:x}-{:x}", item.name, item.size, item.modified));
    if let Ok(bytes) = std::fs::read(&cache)
        && bytes.len() == WAVE_POINTS
    {
        report(bytes.iter().map(|&b| b as f32 / 255.0).collect());
        return Ok(());
    }

    let mut sums = vec![(0f64, 0u64); WAVE_POINTS];
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(item.path.as_path()), None)?;
        let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(audio, true)?;
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        reader.SetCurrentMediaType(audio, None, &pcm)?;
        let duration = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
        let duration = PropVariantToUInt64WithDefault(&duration, 0).max(1);

        let mut reported = 0;
        loop {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            reader.ReadSample(
                audio,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
            let Some(sample) = sample else { continue };
            let point = (time.max(0) as u128 * WAVE_POINTS as u128 / duration as u128) as usize;
            let point = point.min(WAVE_POINTS - 1);
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let samples = std::slice::from_raw_parts(data.cast::<i16>(), len as usize / 2);
            // Every eighth value is plenty for a loudness estimate.
            let (sum, count) = &mut sums[point];
            for &s in samples.iter().step_by(8) {
                *sum += (s as f64).powi(2);
                *count += 1;
            }
            buffer.Unlock()?;
            if point >= reported + WAVE_POINTS / 20 {
                reported = point;
                if !report(levels(&sums)) {
                    return Ok(());
                }
            }
        }
    }
    let levels = levels(&sums);
    if let Some(folder) = cache.parent() {
        _ = std::fs::create_dir_all(folder);
        _ = std::fs::write(
            &cache,
            levels.iter().map(|l| (l * 255.0) as u8).collect::<Vec<_>>(),
        );
    }
    report(levels);
    Ok(())
}

/// Stretches the contrast between the quiet and loud parts of the game.
fn levels(sums: &[(f64, u64)]) -> Vec<f32> {
    let rms: Vec<f64> = sums
        .iter()
        .map(|&(sum, n)| if n == 0 { 0.0 } else { (sum / n as f64).sqrt() })
        .collect();
    let mut sorted: Vec<f64> = rms.iter().copied().filter(|&v| v > 0.0).collect();
    if sorted.is_empty() {
        return vec![0.0; sums.len()];
    }
    sorted.sort_by(f64::total_cmp);
    let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize];
    let (low, high) = (at(0.05) * 0.8, at(0.99).max(1.0));
    rms.iter()
        .map(|v| {
            ((v - low) / (high - low).max(1.0))
                .clamp(0.0, 1.0)
                .powf(1.15) as f32
        })
        .collect()
}

/// Per-recording details filled in by the workers.
#[derive(Default)]
pub struct Details {
    pub seconds: f64,
    pub thumb: Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>,
}

pub type DetailMap = HashMap<PathBuf, Details>;

#[cfg(test)]
mod tests {
    use super::*;

    fn at(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> Moment {
        Moment {
            year,
            month,
            day,
            hour,
            minute,
        }
    }

    #[test]
    fn reads_both_name_styles() {
        let expected = Some(at(2026, 12, 28, 18, 5));
        assert_eq!(Moment::from_name("2026-12-28 18-05-33"), expected);
        assert_eq!(Moment::from_name("12-28-2026-18-05"), expected);
        assert_eq!(Moment::from_name("clip 3"), None);
        assert_eq!(Moment::from_name("28-13-2026-18-05"), None);
    }

    #[test]
    fn merges_folders_newest_first() {
        let root = std::env::temp_dir().join(format!("lolrec-scan-{}", std::process::id()));
        let (own, other) = (root.join("own"), root.join("other"));
        for (folder, name) in [
            (&own, "2026-12-28 16-25-27.mp4"),
            (&own, "2026-12-28 17-00-00.mp4"),
            (&own, "notes.txt"),
            (&other, "12-26-2026-13-30.mp4"),
            (&other, "12-28-2026-16-40.mp4"),
        ] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(name), "x").unwrap();
        }
        let recording = own.join("2026-12-28 17-00-00.mp4");
        let folders = [own, other, root.join("missing")];
        let found = scan(&folders, Some(&recording));
        std::fs::remove_dir_all(&root).unwrap();
        let clocks: Vec<String> = found.iter().map(|r| r.start.unwrap().clock()).collect();
        assert_eq!(clocks, ["16:40", "16:25", "13:30"]);
    }

    #[test]
    fn labels_days() {
        let today = at(2027, 1, 1, 0, 5);
        assert_eq!(at(2027, 1, 1, 0, 0).day_label(&today), "Hoy");
        assert_eq!(at(2026, 12, 31, 23, 59).day_label(&today), "Ayer");
        assert_eq!(
            at(2026, 12, 26, 1, 0).day_label(&today),
            "Sábado 26 de diciembre de 2026"
        );
    }

    #[test]
    fn levels_span_quiet_to_loud() {
        let sums: Vec<(f64, u64)> = (1..=100).map(|v| ((v * v) as f64 * 1e4, 1)).collect();
        let out = levels(&sums);
        assert!(out[0] < 0.02 && out[99] == 1.0 && out[50] > out[20]);
        assert_eq!(levels(&[(0.0, 0); 3]), [0.0; 3]);
    }
}
