use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Parser, ValueEnum};
use lolrec_engine::target::Target;
use lolrec_engine::{Codec, Microphone, Settings, Sound, record};

/// Records a game window and reports how well the capture kept up.
#[derive(Parser)]
struct Args {
    /// Executable name of the game to record.
    #[arg(long, default_value = "League of Legends.exe")]
    process: String,
    #[arg(short, long, default_value = "recording.mp4")]
    output: PathBuf,
    /// Stop after this many seconds (default: when the game closes or Ctrl+C).
    #[arg(long)]
    seconds: Option<f64>,
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=240))]
    fps: u32,
    #[arg(long, value_enum, default_value = "hevc")]
    codec: CodecArg,
    /// Average bitrate in Mbps (default: constant quality).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=400))]
    bitrate: Option<u32>,
    /// Shrink the video to at most this height.
    #[arg(long, value_parser = clap::value_parser!(u32).range(240..=4320))]
    height: Option<u32>,
    #[arg(long, value_enum, default_value = "game")]
    sound: SoundArg,
    /// Also record the default microphone.
    #[arg(long)]
    microphone: bool,
    /// Also record what another program plays, such as Discord.exe.
    #[arg(long)]
    app: Vec<String>,
    /// Take the background noise out of the microphone.
    #[arg(long)]
    denoise: bool,
    /// Keep each source on its own track too.
    #[arg(long)]
    separate: bool,
    /// Wait for the game to start.
    #[arg(long)]
    wait: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum CodecArg {
    Hevc,
    H264,
}

#[derive(Clone, Copy, ValueEnum)]
enum SoundArg {
    Game,
    System,
    Off,
}

static STOP: AtomicBool = AtomicBool::new(false);

fn main() -> Result<()> {
    let args = Args::parse();
    ctrlc::set_handler(|| STOP.store(true, Ordering::Relaxed))?;

    let mut waited = false;
    let target = loop {
        if let Some(target) = Target::find(&args.process) {
            if !waited {
                break target;
            }
            // A starting game may still replace or resize its window, and the
            // video size is fixed by the first frame.
            thread::sleep(Duration::from_secs(3));
            waited = false;
            continue;
        }
        if !args.wait {
            bail!(
                "{} has no visible window (use --wait to wait for it)",
                args.process
            );
        }
        if STOP.load(Ordering::Relaxed) {
            return Ok(());
        }
        waited = true;
        thread::sleep(Duration::from_millis(500));
    };

    let settings = Settings {
        output: args.output,
        fps: args.fps,
        codec: match args.codec {
            CodecArg::Hevc => Codec::Hevc,
            CodecArg::H264 => Codec::H264,
        },
        bitrate: args.bitrate.map(|mbps| mbps * 1_000_000),
        max_height: args.height,
        sound: match args.sound {
            SoundArg::Game => Sound::Game,
            SoundArg::System => Sound::System,
            SoundArg::Off => Sound::Off,
        },
        microphone: args.microphone.then_some(Microphone::Default),
        microphone_volume: 1.0,
        apps: args.app,
        denoise: args.denoise,
        separate_tracks: args.separate,
        max_duration: args.seconds.map(Duration::try_from_secs_f64).transpose()?,
    };
    eprintln!(
        "Recording {} to {}",
        args.process,
        settings.output.display()
    );
    let report = record(target, &settings, &STOP, || {})?;
    println!("{report}");
    Ok(())
}
