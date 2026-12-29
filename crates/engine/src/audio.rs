//! Captures the game (or everything Windows plays) and the microphone, lays
//! each on the recording timeline without gaps and mixes them.

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantToStringAlloc,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HSTRING, IUnknown, Interface, PWSTR, Ref, implement};

use crate::aac::{BYTES_PER_FRAME, CHANNELS, SAMPLE_RATE};
use crate::clock::{self, HNS_PER_SEC};
use crate::writer::Writer;

/// Timestamp jitter tolerated before realigning.
const TOLERANCE: i64 = SAMPLE_RATE as i64 / 50;
/// How far a source may trail the wall clock before it is padded with silence.
const MAX_LAG: i64 = SAMPLE_RATE as i64 / 2;

/// The microphone never gets louder than this, however much it is amplified,
/// which also leaves room for the game underneath.
pub const CEILING: f32 = 0.7;

/// What to record of what the computer plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Game,
    /// Everything except this program's own playback.
    System,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Microphone {
    /// Whichever Windows uses by default.
    Default,
    /// `Device::id`.
    Device(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct AudioStats {
    pub source: &'static str,
    pub packets: u64,
    pub silence_frames: i64,
    pub trimmed_frames: i64,
    /// Packets whose device timestamp was unusable.
    pub untimed_packets: u64,
    /// Loudest sample, 0..=1.
    pub peak: f32,
    /// Last problem with the device; it is reopened when possible.
    pub error: Option<String>,
}

unsafe fn take_string(text: PWSTR) -> Result<String> {
    unsafe {
        let copy = text.to_string();
        CoTaskMemFree(Some(text.0.cast()));
        Ok(copy?)
    }
}

unsafe fn describe(device: &IMMDevice) -> Result<Device> {
    unsafe {
        let name = device
            .OpenPropertyStore(STGM_READ)?
            .GetValue(&PKEY_Device_FriendlyName)?;
        Ok(Device {
            id: take_string(device.GetId()?)?,
            name: take_string(PropVariantToStringAlloc(&name)?)?,
        })
    }
}

/// Connected microphones, and which one Windows uses by default. The calling
/// thread must have COM initialised.
pub fn microphones() -> Result<(Vec<Device>, Option<Device>)> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let list = all.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let devices = (0..list.GetCount()?)
            .filter_map(|i| describe(&list.Item(i).ok()?).ok())
            .collect();
        let default = all.GetDefaultAudioEndpoint(eCapture, eConsole);
        Ok((devices, default.ok().and_then(|d| describe(&d).ok())))
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        _ = self.0.send(());
        Ok(())
    }
}

enum Source {
    /// One process tree, or with `false` everything but that tree. Follows the
    /// programs from one output device to another.
    Process(u32, bool),
    Microphone(Microphone),
}

impl Source {
    fn name(&self) -> &'static str {
        match self {
            Self::Process(_, true) => "game",
            Self::Process(_, false) => "system",
            Self::Microphone(_) => "microphone",
        }
    }

    unsafe fn activate(&self) -> Result<IAudioClient> {
        match self {
            Self::Process(pid, only) => unsafe { activate_process(*pid, *only) },
            Self::Microphone(which) => unsafe {
                let all: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let device = match which {
                    Microphone::Default => all.GetDefaultAudioEndpoint(eCapture, eConsole),
                    Microphone::Device(id) => all.GetDevice(&HSTRING::from(id)),
                };
                Ok(device
                    .context("the microphone is not connected")?
                    .Activate(CLSCTX_ALL, None)?)
            },
        }
    }
}

unsafe fn activate_process(pid: u32, only: bool) -> Result<IAudioClient> {
    unsafe {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: if only {
                        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                    } else {
                        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                    },
                },
            },
        };
        // ManuallyDrop: clearing this PROPVARIANT would free stack memory.
        let variant = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: size_of_val(&params) as u32,
                            pBlobData: (&raw mut params).cast(),
                        },
                    },
                }),
            },
        });

        let (tx, rx) = mpsc::channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*variant),
            &handler,
        )?;
        rx.recv_timeout(Duration::from_secs(5))
            .context("audio activation timed out")?;
        let (mut status, mut unknown) = (windows::core::HRESULT(0), None::<IUnknown>);
        operation.GetActivateResult(&mut status, &mut unknown)?;
        status.ok().context("process audio is unavailable")?;
        Ok(unknown.context("no audio client")?.cast()?)
    }
}

struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: HANDLE,
}

impl Stream {
    unsafe fn open(source: &Source) -> Result<Self> {
        unsafe {
            let client = source.activate()?;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: CHANNELS as u16,
                nSamplesPerSec: SAMPLE_RATE,
                nAvgBytesPerSec: SAMPLE_RATE * BYTES_PER_FRAME as u32,
                nBlockAlign: BYTES_PER_FRAME as u16,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
            let flags = flags
                | match source {
                    Source::Process(..) => AUDCLNT_STREAMFLAGS_LOOPBACK,
                    Source::Microphone(_) => AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                };
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                HNS_PER_SEC / 5,
                0,
                &format,
                None,
            )?;
            let stream = Self {
                capture: client.GetService()?,
                event: CreateEventW(None, false, false, None)?,
                client,
            };
            stream.client.SetEventHandle(stream.event)?;
            stream.client.Start()?;
            Ok(stream)
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            _ = self.client.Stop();
            _ = CloseHandle(self.event);
        }
    }
}

/// Records the chosen sources until `stop` is set. `start` is the recording's
/// time zero. The microphone comes with its volume, 1.0 being unchanged. A
/// device that fails leaves silence, never a lost recording.
pub fn run(
    writer: &Writer,
    pid: u32,
    sound: Sound,
    microphone: Option<(&Microphone, f32)>,
    start: i64,
    stop: &AtomicBool,
) -> Result<Vec<AudioStats>> {
    let sound = match sound {
        Sound::Game => Some(Source::Process(pid, true)),
        Sound::System => Some(Source::Process(std::process::id(), false)),
        Sound::Off => None,
    };
    let microphone =
        microphone.map(|(m, volume)| (Source::Microphone(m.clone()), Some(Amplifier::new(volume))));
    let sources: Vec<_> = sound
        .map(|s| (s, None))
        .into_iter()
        .chain(microphone)
        .collect();
    let mixer = Mixer::new(sources.len(), |pcm: &[u8]| writer.write_audio(pcm));
    let stats = thread::scope(|scope| {
        let threads: Vec<_> = sources
            .iter()
            .enumerate()
            .map(|(index, (source, amplifier))| {
                let mixer = &mixer;
                scope.spawn(move || {
                    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
                    let mut track = Track::new(mixer, index, source.name());
                    track.amplifier = amplifier.clone();
                    unsafe { track.record(source, start, stop)? };
                    Ok(track.stats)
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().map_err(|_| anyhow!("an audio thread panicked"))?)
            .collect::<Result<_>>()
    })?;
    mixer.finish()?;
    Ok(stats)
}

/// Listens to a microphone without recording it, to show its level.
pub struct Meter {
    peak: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl Meter {
    pub fn start(microphone: Microphone) -> Self {
        let meter = Self {
            peak: Arc::default(),
            stop: Arc::default(),
        };
        let (peak, stop) = (meter.peak.clone(), meter.stop.clone());
        thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            let mixer = Mixer::new(1, |pcm: &[u8]| {
                let samples = pcm.as_chunks().0.iter().map(|b| i16::from_le_bytes(*b));
                let loudest = samples.map(|s| s.unsigned_abs()).max().unwrap_or(0);
                peak.fetch_max(loudest as u32, Ordering::Relaxed);
                Ok(())
            });
            let source = Source::Microphone(microphone);
            let mut track = Track::new(&mixer, 0, source.name());
            _ = unsafe { track.record(&source, clock::now(), &stop) };
        });
        meter
    }

    /// Loudest sample since the last call, 0..=1, before any amplification.
    pub fn take_peak(&self) -> f32 {
        self.peak.swap(0, Ordering::Relaxed) as f32 / 32768.0
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Volume with a limiter: quiet speech can be raised a lot without knocks on
/// the desk or shouts distorting.
#[derive(Clone)]
struct Amplifier {
    volume: f32,
    /// Momentary reduction, 1.0 when idle.
    reduction: f32,
}

impl Amplifier {
    fn new(volume: f32) -> Self {
        Self {
            volume,
            reduction: 1.0,
        }
    }

    fn apply(&mut self, samples: &[i16]) -> Vec<i16> {
        // Back to normal in about 150 ms.
        const RELEASE: f32 = 1.0 / (SAMPLE_RATE as f32 * 0.15);
        let mut out = Vec::with_capacity(samples.len());
        for frame in samples.chunks(CHANNELS as usize) {
            let loudest = frame.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            let level = loudest as f32 / 32768.0 * self.volume;
            self.reduction += (1.0 - self.reduction) * RELEASE;
            if level * self.reduction > CEILING {
                self.reduction = CEILING / level;
            }
            let gain = self.volume * self.reduction;
            out.extend(frame.iter().map(|s| (*s as f32 * gain) as i16));
        }
        out
    }
}

/// Adds up the sources and passes on whatever all of them have reached.
struct Mixer<F> {
    output: F,
    state: Mutex<Mix>,
}

struct Mix {
    /// Frames already passed on.
    base: i64,
    /// Interleaved sums from `base` on.
    sums: VecDeque<i32>,
    /// Position reached by each source.
    reached: Vec<i64>,
}

impl<F: Fn(&[u8]) -> Result<()>> Mixer<F> {
    fn new(sources: usize, output: F) -> Self {
        Self {
            output,
            state: Mutex::new(Mix {
                base: 0,
                sums: VecDeque::new(),
                reached: vec![0; sources],
            }),
        }
    }

    /// Appends interleaved samples to one source.
    fn add(&self, source: usize, samples: impl ExactSizeIterator<Item = i16>) -> Result<()> {
        const N: usize = CHANNELS as usize;
        let mut mix = self.state.lock().unwrap();
        let mix = &mut *mix;
        let at = (mix.reached[source] - mix.base) as usize * N;
        let len = samples.len();
        if mix.sums.len() < at + len {
            mix.sums.resize(at + len, 0);
        }
        for (sum, sample) in mix.sums.range_mut(at..at + len).zip(samples) {
            *sum += sample as i32;
        }
        mix.reached[source] += (len / N) as i64;

        self.pass_on(mix, mix.reached.iter().min().copied().unwrap_or(0))
    }

    /// Passes on the rest, taking sources that fell short as silent.
    fn finish(&self) -> Result<()> {
        let mix = &mut *self.state.lock().unwrap();
        self.pass_on(mix, mix.reached.iter().max().copied().unwrap_or(0))
    }

    fn pass_on(&self, mix: &mut Mix, until: i64) -> Result<()> {
        const N: usize = CHANNELS as usize;
        let ready = until - mix.base;
        if ready > 0 {
            let pcm: Vec<u8> = mix
                .sums
                .drain(..ready as usize * N)
                .flat_map(|s| (s.clamp(i16::MIN as i32, i16::MAX as i32) as i16).to_le_bytes())
                .collect();
            mix.base += ready;
            (self.output)(&pcm)?;
        }
        Ok(())
    }
}

struct Track<'a, F> {
    mixer: &'a Mixer<F>,
    index: usize,
    /// Frames delivered so far, silence included.
    position: i64,
    amplifier: Option<Amplifier>,
    stats: AudioStats,
}

impl<'a, F: Fn(&[u8]) -> Result<()>> Track<'a, F> {
    fn new(mixer: &'a Mixer<F>, index: usize, source: &'static str) -> Self {
        let stats = AudioStats {
            source,
            ..Default::default()
        };
        Self {
            mixer,
            index,
            position: 0,
            amplifier: None,
            stats,
        }
    }

    unsafe fn record(&mut self, source: &Source, start: i64, stop: &AtomicBool) -> Result<()> {
        let to_frames = |time: i64| (time - start) * SAMPLE_RATE as i64 / HNS_PER_SEC;
        let mut stream = None;
        let mut retry_at = 0;
        while !stop.load(Ordering::Relaxed) {
            if stream.is_none() && clock::now() >= retry_at {
                match unsafe { Stream::open(source) } {
                    Ok(opened) => stream = Some(opened),
                    Err(e) => self.stats.error = Some(format!("{e:#}")),
                }
                retry_at = clock::now() + HNS_PER_SEC;
            }
            match &stream {
                Some(open) => {
                    unsafe { WaitForSingleObject(open.event, 50) };
                    // Unplugged, disabled or its format changed: open it again.
                    if let Err(e) = unsafe { self.read(open, to_frames)? } {
                        self.stats.error = Some(e.to_string());
                        stream = None;
                    }
                }
                None => thread::sleep(Duration::from_millis(50)),
            }
            // Without this the mix, and then the file, would wait for us.
            let live = to_frames(clock::now());
            if live - self.position > MAX_LAG {
                self.silence(live - MAX_LAG / 2 - self.position)?;
            }
        }
        Ok(())
    }

    /// Takes everything the device has ready. The inner error is the device's,
    /// the outer one the file's.
    unsafe fn read(
        &mut self,
        stream: &Stream,
        to_frames: impl Fn(i64) -> i64,
    ) -> Result<windows::core::Result<()>> {
        loop {
            let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0u64);
            unsafe {
                match stream.capture.GetNextPacketSize() {
                    Ok(0) => return Ok(Ok(())),
                    Ok(_) => {}
                    Err(e) => return Ok(Err(e)),
                }
                let got = stream.capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    None,
                    Some(&mut qpc),
                );
                if let Err(e) = got {
                    return Ok(Err(e));
                }
            }
            let now = clock::now();
            let bad_time = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0
                || (now - qpc as i64).abs() > HNS_PER_SEC;
            let at = if bad_time {
                self.stats.untimed_packets += 1;
                to_frames(now) - frames as i64
            } else {
                to_frames(qpc as i64)
            };
            let len = frames as usize * CHANNELS as usize;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
            let pushed = if silent {
                self.push(at, &vec![0; len])
            } else {
                self.push(at, unsafe { std::slice::from_raw_parts(data.cast(), len) })
            };
            let released = unsafe { stream.capture.ReleaseBuffer(frames) };
            pushed?;
            if released.is_err() {
                return Ok(released);
            }
        }
    }

    /// Places samples captured at `at`, filling gaps and dropping overlaps.
    fn push(&mut self, at: i64, mut samples: &[i16]) -> Result<()> {
        self.stats.packets += 1;
        let gap = at - self.position;
        if gap > TOLERANCE {
            self.silence(gap)?;
        } else if gap < -TOLERANCE {
            let skip = (-gap as usize).min(samples.len() / CHANNELS as usize);
            self.stats.trimmed_frames += skip as i64;
            samples = &samples[skip * CHANNELS as usize..];
        }
        let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        self.stats.peak = self.stats.peak.max(peak as f32 / 32768.0);
        match &mut self.amplifier {
            Some(amplifier) => {
                let samples = amplifier.apply(samples);
                self.append(samples.into_iter())
            }
            None => self.append(samples.iter().copied()),
        }
    }

    fn silence(&mut self, frames: i64) -> Result<()> {
        self.stats.silence_frames += frames;
        self.append(std::iter::repeat_n(0, frames as usize * CHANNELS as usize))
    }

    fn append(&mut self, samples: impl ExactSizeIterator<Item = i16>) -> Result<()> {
        self.position += samples.len() as i64 / CHANNELS as i64;
        self.mixer.add(self.index, samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a microphone. Prints its level every half second.
    #[test]
    #[ignore]
    fn meter_hears_the_microphone() {
        let meter = Meter::start(Microphone::Default);
        let peaks: Vec<f32> = (0..8)
            .map(|_| {
                thread::sleep(Duration::from_millis(500));
                meter.take_peak()
            })
            .collect();
        println!("{peaks:?}");
        assert!(peaks.iter().any(|p| *p > 0.0));
    }

    #[test]
    fn amplifies_speech_without_distorting_knocks() {
        let mut amplifier = Amplifier::new(4.0);
        assert_eq!(amplifier.apply(&[1000, -1000]), [4000, -4000]);
        let ceiling = (CEILING * 32768.0) as i16 + 1;
        let knock = amplifier.apply(&[30_000; 200]);
        assert!(knock.iter().all(|s| (20_000..=ceiling).contains(s)));
        // Speech right after the knock is reduced, then recovers.
        let after = amplifier.apply(&[1000; 96_000]);
        assert!(after[0] < 1500 && after[95_999] > 3900);
        // The usual case leaves the sound untouched.
        let speech = [12_000, -8_000, 300, -5];
        assert_eq!(Amplifier::new(1.0).apply(&speech), speech);
    }

    #[test]
    fn mixes_what_every_source_has_reached() {
        let out = Mutex::new(Vec::new());
        let mixer = Mixer::new(2, |pcm: &[u8]| {
            let samples = pcm.chunks(2).map(|b| i16::from_le_bytes([b[0], b[1]]));
            out.lock().unwrap().extend(samples);
            Ok(())
        });
        let mut game = Track::new(&mixer, 0, "game");
        let mut mic = Track::new(&mixer, 1, "microphone");
        game.push(0, &[30_000; 8]).unwrap();
        assert!(out.lock().unwrap().is_empty());
        mic.push(0, &[5_000, -5_000]).unwrap();
        assert_eq!(*out.lock().unwrap(), [32_767, 25_000]); // clipped, mixed
        // A packet far ahead leaves silence; one that overlaps is trimmed.
        mic.push(2_000, &[1; 4]).unwrap();
        assert_eq!(mic.position, 2_002);
        mic.push(0, &[9; 4]).unwrap();
        assert_eq!((mic.position, mic.stats.trimmed_frames), (2_002, 2));
        assert_eq!(out.lock().unwrap().len(), 8);
        assert_eq!(out.lock().unwrap()[2..], [30_000; 6]);
        mixer.finish().unwrap();
        assert_eq!(out.lock().unwrap().len(), 4_004);
    }
}
