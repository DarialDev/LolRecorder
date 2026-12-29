//! Game recording engine: Windows Graphics Capture -> GPU colour conversion ->
//! hardware encoder -> crash-safe MP4, plus per-process audio.

mod aac;
mod audio;
mod capture;
mod clock;
mod convert;
mod encoder;
mod gpu;
mod mp4;
mod nal;
mod rate;
mod recorder;
pub mod target;
mod writer;

pub use audio::{AudioStats, CEILING, Device, Meter, Microphone, Sound, microphones};
pub use encoder::Codec;
pub use recorder::{Report, Settings, record};
