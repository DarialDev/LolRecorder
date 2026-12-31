//! Connects the encoders to the file. Threads involved:
//! capture -> [frames] -> video encoder -> [packets] -> muxer/disk
//! audio   -> AAC (on the audio thread) ---^
//! Disk stalls therefore never reach the capture thread.

use std::fs::File;
use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, D3D11_USAGE_DEFAULT, ID3D11Texture2D,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use crate::aac::{self, AacEncoder};
use crate::clock::HNS_PER_SEC;
use crate::encoder::{Encoded, RawFrame, VideoEncoder, VideoFormat, attributes, video_type};
use crate::gpu::Gpu;
use crate::mp4::{Media, Muxer, Track};
use crate::nal;

/// Frames the encoder may lag behind before we start dropping.
const MAX_FRAMES_IN_FLIGHT: u32 = 16;
/// Most footage a crash can lose, in seconds.
const FRAGMENT_SECONDS: f64 = 1.0;
const VIDEO_TIMESCALE: u32 = 90_000;

/// What the encoder really produced, whatever we fed it.
#[derive(Clone, Copy, Debug, Default)]
pub struct EncodeStats {
    pub packets: u64,
    pub bytes: u64,
    /// Frames the encoder left empty, which play back as a freeze. Normal on a
    /// still image; in motion it means rate control is discarding frames.
    pub empty: u64,
}

/// A frame that only says "same as before" takes a few dozen bytes.
const EMPTY_PACKET: usize = 200;

enum Packet {
    Video(Encoded),
    /// Counting from the first track of sound.
    Audio(usize, Vec<u8>),
}

struct Allocator(IMFVideoSampleAllocatorEx);
// SAFETY: the sample allocator is free-threaded.
unsafe impl Send for Allocator {}
unsafe impl Sync for Allocator {}

pub struct Writer {
    allocator: Allocator,
    frames: Sender<RawFrame>,
    audio: Vec<Mutex<AacEncoder>>,
    packets: Sender<Packet>,
    encoder_thread: JoinHandle<Result<()>>,
    mux_thread: JoinHandle<Result<EncodeStats>>,
}

impl Writer {
    pub fn create(gpu: &Gpu, path: &Path, format: &VideoFormat, audio: &[String]) -> Result<Self> {
        let names = audio.to_vec();
        let encoder = VideoEncoder::new(gpu, format)?;
        let allocator = Allocator(create_allocator(gpu, format)?);
        let audio = names
            .iter()
            .map(|_| Ok(Mutex::new(AacEncoder::new()?)))
            .collect::<Result<_>>()?;
        let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;

        let (frames, frame_queue) = channel();
        let (packets, packet_queue) = channel();
        let encoded = packets.clone();
        let encoder_thread =
            std::thread::Builder::new()
                .name("encoder".into())
                .spawn(move || {
                    encoder.run(frame_queue, |packet| {
                        encoded
                            .send(Packet::Video(packet))
                            .map_err(|_| anyhow!("the file was closed"))
                    })
                })?;
        let format = format.clone();
        let mux_thread = std::thread::Builder::new()
            .name("muxer".into())
            .spawn(move || mux(file, &format, &names, packet_queue))?;
        Ok(Self {
            allocator,
            frames,
            audio,
            packets,
            encoder_thread,
            mux_thread,
        })
    }

    /// Lets `fill` draw into a fresh NV12 surface and queues it for encoding.
    /// Returns `false` if the encoder is too far behind and the frame was dropped.
    pub fn write_video(
        &self,
        time: i64,
        duration: i64,
        fill: impl FnOnce(&ID3D11Texture2D, u32) -> Result<()>,
    ) -> Result<bool> {
        unsafe {
            let sample = match self.allocator.0.AllocateSample() {
                Ok(sample) => sample,
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => return Ok(false),
                Err(e) => return Err(e.into()),
            };
            let buffer = sample.GetBufferByIndex(0)?;
            let dxgi: IMFDXGIBuffer = buffer.cast()?;
            let mut texture = std::ptr::null_mut();
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut texture)?;
            let texture = ID3D11Texture2D::from_raw(texture);
            fill(&texture, dxgi.GetSubresourceIndex()?)?;

            buffer.SetCurrentLength(buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            self.frames
                .send(RawFrame(sample))
                .map_err(|_| anyhow!("the encoder stopped"))?;
            Ok(true)
        }
    }

    /// Appends PCM to a track; successive calls must be contiguous in time.
    pub fn write_audio(&self, track: usize, pcm: &[u8]) -> Result<()> {
        let Some(audio) = self.audio.get(track) else {
            return Ok(());
        };
        for packet in audio.lock().unwrap().encode(pcm)? {
            self.packets
                .send(Packet::Audio(track, packet))
                .map_err(|_| anyhow!("the file was closed"))?;
        }
        Ok(())
    }

    /// Drains the encoders and completes the file.
    pub fn finish(self) -> Result<EncodeStats> {
        drop(self.frames);
        let encoded = join(self.encoder_thread, "encoder");
        for (track, audio) in self.audio.into_iter().enumerate() {
            for packet in audio.into_inner().unwrap().finish()? {
                _ = self.packets.send(Packet::Audio(track, packet));
            }
        }
        drop(self.packets);
        // A muxer error is the root cause if both failed.
        let stats = join(self.mux_thread, "muxer")?;
        encoded.map(|()| stats)
    }
}

fn join<T>(handle: JoinHandle<Result<T>>, name: &str) -> Result<T> {
    handle
        .join()
        .map_err(|_| anyhow!("the {name} thread panicked"))?
}

fn create_allocator(gpu: &Gpu, format: &VideoFormat) -> Result<IMFVideoSampleAllocatorEx> {
    unsafe {
        let mut raw = std::ptr::null_mut();
        MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut raw)?;
        let allocator = IMFVideoSampleAllocatorEx::from_raw(raw);
        allocator.SetDirectXManager(&gpu.manager)?;
        let attrs = attributes(2)?;
        attrs.SetUINT32(&MF_SA_D3D11_USAGE, D3D11_USAGE_DEFAULT.0 as u32)?;
        attrs.SetUINT32(
            &MF_SA_D3D11_BINDFLAGS,
            (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
        )?;
        allocator
            .InitializeSampleAllocatorEx(
                4,
                MAX_FRAMES_IN_FLIGHT,
                &attrs,
                &video_type(&MFVideoFormat_NV12, format)?,
            )
            .context("allocating NV12 surfaces")?;
        Ok(allocator)
    }
}

fn mux(
    file: File,
    f: &VideoFormat,
    audio: &[String],
    packets: Receiver<Packet>,
) -> Result<EncodeStats> {
    let mut stats = EncodeStats::default();
    const VIDEO: usize = 0;
    const FIRST_AUDIO: usize = 1;
    let mut file = Some(file);
    let mut muxer: Option<Muxer<File>> = None;
    let mut early_audio = Vec::new();
    let mut audio_times = vec![0; audio.len()];
    let mut push_audio = |muxer: &mut Muxer<File>, track: usize, data| {
        let time = &mut audio_times[track];
        muxer.push(FIRST_AUDIO + track, *time, aac::PACKET_FRAMES, true, data);
        *time += aac::PACKET_FRAMES as u64;
    };

    for packet in packets {
        match (packet, &mut muxer) {
            (Packet::Audio(track, data), Some(muxer)) => push_audio(muxer, track, data),
            (Packet::Audio(track, data), None) => early_audio.push((track, data)),
            (Packet::Video(packet), slot) => {
                let muxer = match slot {
                    Some(muxer) => muxer,
                    None => {
                        // The first packet carries the decoder configuration.
                        let config = nal::decoder_config(f.codec, &packet.data)?;
                        let tracks = tracks(f, config, audio);
                        let file = file.take().context("file already in use")?;
                        let muxer = slot.insert(Muxer::new(file, tracks)?);
                        early_audio
                            .drain(..)
                            .for_each(|(track, data)| push_audio(muxer, track, data));
                        muxer
                    }
                };
                stats.packets += 1;
                stats.bytes += packet.data.len() as u64;
                stats.empty += (packet.data.len() < EMPTY_PACKET) as u64;
                let (data, key) = nal::to_mp4(f.codec, &packet.data);
                let ticks = VIDEO_TIMESCALE as i64;
                let time = (packet.time * ticks + HNS_PER_SEC / 2) / HNS_PER_SEC;
                muxer.push(VIDEO, time as u64, VIDEO_TIMESCALE / f.fps, key, data);
                if muxer.buffered(VIDEO) >= FRAGMENT_SECONDS {
                    muxer.flush().context("writing to disk")?;
                }
            }
        }
    }
    if let Some(muxer) = muxer {
        muxer.finish().context("finishing the file")?;
    }
    Ok(stats)
}

fn tracks(f: &VideoFormat, config: Vec<u8>, audio: &[String]) -> Vec<Track> {
    let video = Media::Video {
        codec: f.codec,
        width: f.width,
        height: f.height,
        config,
    };
    let mut tracks = vec![Track {
        media: video,
        name: "Video".into(),
        timescale: VIDEO_TIMESCALE,
        priming: 0,
    }];
    for name in audio {
        tracks.push(Track {
            name: name.clone(),
            media: Media::Audio {
                sample_rate: aac::SAMPLE_RATE,
                channels: aac::CHANNELS as u16,
                bitrate: aac::BITRATE,
                config: aac::CONFIG.to_vec(),
            },
            timescale: aac::SAMPLE_RATE,
            priming: 0,
        });
    }
    tracks
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    use super::*;
    use crate::convert::Converter;
    use crate::encoder::Codec;

    /// Detailed image: random blocks at several scales, as busy as a team fight.
    fn busy_image(width: usize, height: usize) -> Vec<u8> {
        let hash = |x: usize, y: usize, seed: usize| {
            let mut h = (x * 374_761_393 + y * 668_265_263 + seed * 2_147_483_647) as u32;
            h = (h ^ h >> 13).wrapping_mul(1_274_126_177);
            ((h ^ h >> 16) & 0xff) as usize
        };
        let mut out = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                for c in 0..3 {
                    let v = hash(x >> 6, y >> 6, c) * 4
                        + hash(x >> 4, y >> 4, c + 3) * 3
                        + hash(x >> 2, y >> 2, c + 6) * 2
                        + hash(x, y, 9);
                    out.push((v / 10) as u8);
                }
                out.push(255);
            }
        }
        out
    }

    fn encode_busy_motion(codec: Codec, frames: i64) -> EncodeStats {
        let frames = std::env::var("LOLREC_TEST_FRAMES").map_or(frames, |v| v.parse().unwrap());
        let (width, height, fps) = (2560u32, 1440u32, 60u32);
        let (big_w, big_h) = (width + 512, height + 512);
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        }
        let gpu = Gpu::new().unwrap();
        let texture = |w: u32, h: u32, data: Option<&[u8]>| unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            let init = data.map(|d| D3D11_SUBRESOURCE_DATA {
                pSysMem: d.as_ptr().cast(),
                SysMemPitch: w * 4,
                SysMemSlicePitch: 0,
            });
            let init = init.as_ref().map(|i| i as *const _);
            let mut out = None;
            gpu.device
                .CreateTexture2D(&desc, init, Some(&mut out))
                .unwrap();
            out.unwrap()
        };
        let image = busy_image(big_w as usize, big_h as usize);
        let (source, frame) = (
            texture(big_w, big_h, Some(&image)),
            texture(width, height, None),
        );

        let format = VideoFormat {
            codec,
            width,
            height,
            fps,
            bitrate: std::env::var("LOLREC_TEST_MBPS")
                .ok()
                .map(|v| v.parse::<u32>().unwrap() * 1_000_000),
        };
        let size = windows::Graphics::SizeInt32 {
            Width: width as i32,
            Height: height as i32,
        };
        let crop = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        let converter = Converter::new(&gpu, size, crop, (width, height), fps).unwrap();
        let name = std::env::var("LOLREC_TEST_NAME").unwrap_or_else(|_| format!("{codec:?}"));
        let path = std::env::temp_dir().join(format!("lolrec-motion-{name}.mp4"));
        let writer = Writer::create(&gpu, &path, &format, &[]).unwrap();
        // Optional real footage: LOLREC_TEST_VIDEO=file, LOLREC_TEST_AT=seconds.
        let mut footage = std::env::var("LOLREC_TEST_VIDEO").ok().map(|file| {
            let at = std::env::var("LOLREC_TEST_AT").unwrap_or_else(|_| "0".into());
            std::process::Command::new("ffmpeg")
                .args([
                    "-v", "error", "-hwaccel", "d3d11va", "-ss", &at, "-i", &file, "-an",
                ])
                .args([
                    "-vf",
                    &format!("mpdecimate=hi=64:lo=64:frac=1,setpts=N/60/TB,scale={width}:{height}"),
                    "-r",
                    "60",
                ])
                .args(["-f", "rawvideo", "-pix_fmt", "bgra", "-"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        });
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for i in 0..frames {
            // Circular pan with changing speed.
            let a = i as f64 * 0.035;
            let (x, y) = (
                (256.0 + 250.0 * a.cos()) as u32,
                (256.0 + 250.0 * (a * 1.7).sin()) as u32,
            );
            let area = D3D11_BOX {
                left: x,
                top: y,
                front: 0,
                right: x + width,
                bottom: y + height,
                back: 1,
            };
            if let Some(child) = &mut footage {
                use std::io::Read;
                child
                    .stdout
                    .as_mut()
                    .unwrap()
                    .read_exact(&mut pixels)
                    .unwrap();
                unsafe {
                    gpu.context.UpdateSubresource(
                        &frame,
                        0,
                        None,
                        pixels.as_ptr().cast(),
                        width * 4,
                        0,
                    )
                };
            } else {
                unsafe {
                    gpu.context
                        .CopySubresourceRegion(&frame, 0, 0, 0, 0, &source, 0, Some(&area))
                };
            }
            let time = |n: i64| n * HNS_PER_SEC / fps as i64;
            while !writer
                .write_video(time(i), time(i + 1) - time(i), |t, s| {
                    converter.convert(&frame, t, s)
                })
                .unwrap()
            {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        if let Some(child) = &mut footage {
            _ = child.kill();
            _ = child.wait();
        }
        let stats = writer.finish().unwrap();
        let mbps = stats.bytes as f64 * 8.0 * fps as f64 / frames as f64 / 1e6;
        println!(
            "{name}: {} frames, {} empty, {mbps:.1} Mbps",
            stats.packets, stats.empty
        );
        stats
    }

    /// Needs a GPU with a hardware encoder:
    /// `cargo test --release -p lolrec-engine -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn busy_motion_keeps_every_frame_hevc() {
        assert_eq!(encode_busy_motion(Codec::Hevc, 480).empty, 0);
    }

    #[test]
    #[ignore]
    fn busy_motion_keeps_every_frame_h264() {
        assert_eq!(encode_busy_motion(Codec::H264, 480).empty, 0);
    }
}
