//! Hardware video encoder, driven directly as an asynchronous Media Foundation
//! transform so that we own the compressed packets.

#![allow(non_upper_case_globals)] // Media Foundation event names

use std::mem::ManuallyDrop;
use std::sync::mpsc::Receiver;

use anyhow::{Context, Result, bail};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

use crate::gpu::Gpu;
use crate::rate::RateControl;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Hevc,
    H264,
}

#[derive(Clone, Debug)]
pub struct VideoFormat {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Average bits per second, or `None` for constant quality.
    ///
    /// Neither uses the encoder's own rate control where that can be avoided.
    /// AMD's spends freely until it has used up its credit (the loading screen
    /// saves a lot) and from then on holds the average by leaving frames
    /// empty: 16% of a real match.
    pub bitrate: Option<u32>,
}

/// An NV12 surface with its timestamp, ready to encode.
pub struct RawFrame(pub IMFSample);
// SAFETY: Media Foundation samples are free-threaded.
unsafe impl Send for RawFrame {}

/// One compressed access unit in Annex B form.
pub struct Encoded {
    /// 100 ns units.
    pub time: i64,
    pub data: Vec<u8>,
}

pub fn pack(hi: u32, lo: u32) -> u64 {
    (hi as u64) << 32 | lo as u64
}

pub fn attributes(size: u32) -> Result<IMFAttributes> {
    let mut attrs = None;
    unsafe { MFCreateAttributes(&mut attrs, size)? };
    attrs.context("no attribute store")
}

pub fn video_type(subtype: &GUID, f: &VideoFormat) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(f.width, f.height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(f.fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

pub struct VideoEncoder {
    transform: IMFTransform,
    codec: ICodecAPI,
    /// Present when we hold the bitrate ourselves.
    rate: Option<RateControl>,
    events: IMFMediaEventGenerator,
    provides_samples: bool,
    output_size: u32,
}

// SAFETY: hardware transforms are free-threaded; only the encoder thread uses it.
unsafe impl Send for VideoEncoder {}

impl VideoEncoder {
    pub fn new(gpu: &Gpu, f: &VideoFormat) -> Result<Self> {
        let (subtype, profile) = match f.codec {
            Codec::Hevc => (MFVideoFormat_HEVC, eAVEncH265VProfile_Main_420_8.0),
            Codec::H264 => (MFVideoFormat_H264, eAVEncH264VProfile_High.0),
        };
        unsafe {
            let transform = find(gpu, subtype)
                .with_context(|| format!("this GPU has no {:?} hardware encoder", f.codec))?;
            transform
                .GetAttributes()?
                .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, gpu.manager.as_raw() as usize)
                .context("sharing the GPU device with the encoder")?;

            let codec: ICodecAPI = transform.cast()?;
            // Encoders differ in which knobs they expose, so none is fatal.
            let set = |key: &GUID, value: u32| codec.SetValue(key, &VARIANT::from(value)).is_ok();
            let bitrate = f.bitrate.unwrap_or(FALLBACK_BITRATE);
            let mode = eAVEncCommonRateControlMode_Quality.0 as u32;
            let constant_quality = set(&CODECAPI_AVEncCommonRateControlMode, mode)
                && set(&CODECAPI_AVEncCommonQuality, quality(f.codec));
            let rate = f
                .bitrate
                .filter(|_| constant_quality && set_quantiser(&codec, 30))
                .map(|bitrate| RateControl::new(bitrate, f.fps));
            if !constant_quality || (f.bitrate.is_some() && rate.is_none()) {
                let mode = eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32;
                set(&CODECAPI_AVEncCommonRateControlMode, mode);
                set(&CODECAPI_AVEncCommonMeanBitRate, bitrate);
                set(
                    &CODECAPI_AVEncCommonMaxBitRate,
                    bitrate.saturating_mul(3) / 2,
                );
            }
            set(&CODECAPI_AVEncMPVGOPSize, f.fps * 2);
            // The muxer relies on decode order being display order.
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0);

            let output = video_type(&subtype, f)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32)?;
            output.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, f.fps * 2)?;
            transform
                .SetOutputType(0, &output, 0)
                .context("encoder rejected the output format")?;
            let input = video_type(&MFVideoFormat_NV12, f)?;
            transform
                .SetInputType(0, &input, 0)
                .context("encoder rejected NV12 input")?;

            let info = transform.GetOutputStreamInfo(0)?;
            Ok(Self {
                events: transform.cast()?,
                transform,
                codec,
                rate,
                provides_samples: info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0,
                output_size: info.cbSize,
            })
        }
    }

    /// Encodes until `frames` hangs up, then drains the encoder.
    pub fn run(
        mut self,
        frames: Receiver<RawFrame>,
        mut emit: impl FnMut(Encoded) -> Result<()>,
    ) -> Result<()> {
        let mut draining = false;
        let mut quantiser = 30;
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            loop {
                let event = self.events.GetEvent(MF_EVENT_FLAG_NONE)?;
                event.GetStatus()?.ok().context("the encoder failed")?;
                match MF_EVENT_TYPE(event.GetType()? as i32) {
                    METransformNeedInput if !draining => match frames.recv() {
                        Ok(frame) => {
                            if let Some(rate) = &mut self.rate {
                                let next = rate.next();
                                if next != quantiser {
                                    set_quantiser(&self.codec, next);
                                    quantiser = next;
                                }
                            }
                            self.transform.ProcessInput(0, &frame.0, 0)?
                        }
                        Err(_) => {
                            draining = true;
                            self.transform
                                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
                            self.transform
                                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
                        }
                    },
                    METransformHaveOutput => {
                        if let Some(packet) = self.output()? {
                            if let Some(rate) = &mut self.rate {
                                rate.encoded(packet.data.len());
                            }
                            emit(packet)?;
                        }
                    }
                    METransformDrainComplete => return Ok(()),
                    _ => {}
                }
            }
        }
    }

    unsafe fn output(&self) -> Result<Option<Encoded>> {
        unsafe {
            let own = if self.provides_samples {
                None
            } else {
                let sample = MFCreateSample()?;
                sample.AddBuffer(&MFCreateMemoryBuffer(self.output_size)?)?;
                Some(sample)
            };
            match process_output(&self.transform, own) {
                Ok(sample) => {
                    let sample = sample.context("the encoder returned no data")?;
                    Ok(Some(Encoded {
                        time: sample.GetSampleTime()?,
                        data: bytes(&sample)?,
                    }))
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let new_type = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &new_type, 0)?;
                    Ok(None)
                }
                Err(e) => Err(e.into()),
            }
        }
    }
}

fn set_quantiser(codec: &ICodecAPI, value: u32) -> bool {
    let value = VARIANT::from(value as u64);
    unsafe { codec.SetValue(&CODECAPI_AVEncVideoEncodeQP, &value) }.is_ok()
}

/// For encoders without a constant quality mode. Generous, to keep them away
/// from having to discard frames.
const FALLBACK_BITRATE: u32 = 50_000_000;

/// 0 to 100. Both land around 0.99 SSIM and 35 to 45 Mbps in the busiest parts
/// of a 1440p60 match on an RX 6600.
fn quality(codec: Codec) -> u32 {
    match codec {
        Codec::Hevc => 80,
        Codec::H264 => 70,
    }
}

unsafe fn find(gpu: &Gpu, subtype: GUID) -> Result<IMFTransform> {
    unsafe {
        // The encoder must live on the GPU that holds the frames.
        let luid = gpu
            .device
            .cast::<IDXGIDevice>()?
            .GetAdapter()?
            .GetDesc()?
            .AdapterLuid;
        let luid: [u8; 8] = std::mem::transmute(luid);
        let attrs = attributes(1)?;
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid)?;

        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_NV12,
            }),
            Some(&MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: subtype,
            }),
            &attrs,
            &mut list,
            &mut count,
        )?;
        if list.is_null() {
            bail!("no encoder found");
        }
        let found: Vec<IMFActivate> = (0..count as usize)
            .filter_map(|i| list.add(i).read())
            .collect();
        CoTaskMemFree(Some(list.cast()));
        Ok(found
            .first()
            .context("no encoder found")?
            .ActivateObject()?)
    }
}

/// One `ProcessOutput` call on a single-output transform.
pub unsafe fn process_output(
    transform: &IMFTransform,
    sample: Option<IMFSample>,
) -> windows::core::Result<Option<IMFSample>> {
    let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
        pSample: ManuallyDrop::new(sample),
        ..Default::default()
    }];
    let mut status = 0;
    unsafe {
        let res = transform.ProcessOutput(0, &mut buffers, &mut status);
        let [buffer] = &mut buffers;
        ManuallyDrop::drop(&mut buffer.pEvents);
        let sample = ManuallyDrop::take(&mut buffer.pSample);
        res.map(|()| sample)
    }
}

pub unsafe fn bytes(sample: &IMFSample) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut data, mut len) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let copy = std::slice::from_raw_parts(data, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(copy)
    }
}
