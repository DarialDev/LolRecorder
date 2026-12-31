//! Game recording engine: Windows Graphics Capture -> GPU colour conversion ->
//! hardware encoder -> crash-safe MP4, plus per-process audio.

mod aac;
mod audio;
mod capture;
mod clip;
mod clock;
mod convert;
mod denoise;
mod encoder;
mod export;
mod gpu;
mod mp4;
mod nal;
mod programs;
mod rate;
mod recorder;
pub mod target;
mod writer;

pub use audio::{AudioStats, CEILING, Device, Meter, Microphone, Sound, microphones};
pub use clip::Source;
pub use encoder::Codec;
pub use export::{Export, export};
pub use programs::{playing, program_path};
pub use recorder::{Report, Settings, record};
