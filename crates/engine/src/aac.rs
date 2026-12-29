//! AAC-LC encoding with the encoder built into Windows.

use anyhow::{Context, Result};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::GUID;

use crate::clock::HNS_PER_SEC;
use crate::encoder::{bytes, process_output};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;
/// 16-bit stereo PCM.
pub const BYTES_PER_FRAME: usize = 4;
/// PCM frames in one AAC packet.
pub const PACKET_FRAMES: u32 = 1024;
pub const BITRATE: u32 = 192_000;
/// AudioSpecificConfig: AAC-LC, 48 kHz, stereo.
pub const CONFIG: [u8; 2] = [0x11, 0x90];

const CLSID_AAC_ENCODER: GUID = GUID::from_u128(0x93af0c51_2275_45d2_a35b_f2ba21caed00);

pub struct AacEncoder {
    transform: IMFTransform,
    output_size: u32,
    position: i64,
}

// SAFETY: the transform is free-threaded and always used behind a lock.
unsafe impl Send for AacEncoder {}

fn audio_type(subtype: &GUID, bytes_per_sec: u32, block_align: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
        Ok(t)
    }
}

impl AacEncoder {
    pub fn new() -> Result<Self> {
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_AAC_ENCODER, None, CLSCTX_INPROC_SERVER)
                    .context("this Windows edition has no AAC encoder (Media Feature Pack)")?;
            let align = BYTES_PER_FRAME as u32;
            let pcm = audio_type(&MFAudioFormat_PCM, SAMPLE_RATE * align, align)?;
            transform.SetInputType(0, &pcm, 0)?;
            transform.SetOutputType(0, &audio_type(&MFAudioFormat_AAC, BITRATE / 8, 1)?, 0)?;
            let output_size = transform.GetOutputStreamInfo(0)?.cbSize;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            Ok(Self {
                transform,
                output_size,
                position: 0,
            })
        }
    }

    /// Feeds PCM that continues exactly where the previous call ended.
    pub fn encode(&mut self, pcm: &[u8]) -> Result<Vec<Vec<u8>>> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(pcm.len() as u32)?;
            let mut dst = std::ptr::null_mut();
            buffer.Lock(&mut dst, None, None)?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr(), dst, pcm.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(pcm.len() as u32)?;

            let frames = (pcm.len() / BYTES_PER_FRAME) as i64;
            let to_hns = |frames: i64| frames * HNS_PER_SEC / SAMPLE_RATE as i64;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(to_hns(self.position))?;
            sample.SetSampleDuration(to_hns(frames))?;
            self.position += frames;
            self.transform
                .ProcessInput(0, &sample, 0)
                .context("encoding audio")?;
        }
        self.drain_ready()
    }

    pub fn finish(&mut self) -> Result<Vec<Vec<u8>>> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?
        };
        self.drain_ready()
    }

    fn drain_ready(&self) -> Result<Vec<Vec<u8>>> {
        let mut packets = Vec::new();
        loop {
            unsafe {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
                match process_output(&self.transform, Some(sample)) {
                    Ok(Some(sample)) => packets.push(bytes(&sample)?),
                    Ok(None) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(packets),
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
}
