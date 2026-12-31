//! Pictures of champions, items and spells from Riot's public files. Each is
//! downloaded once and kept.

use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::HSTRING;

use crate::config::data_folder;
use crate::http::{Client, Server};
use crate::library::Thumb;

/// Side in pixels, enough for the largest place they are shown at.
const SIDE: u32 = 72;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Loads one by its kind and name, such as `champion/Ahri`. The calling
/// thread must have COM initialised.
pub fn load(name: &str) -> Result<Thumb> {
    let (kind, id) = name.split_once('/').context("odd name")?;
    let plain =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    ensure!(plain(kind) && plain(id), "odd name");
    // The game and the files disagree on this one.
    let id = if id == "FiddleSticks" {
        "Fiddlesticks"
    } else {
        id
    };
    let folder = data_folder().context("no LOCALAPPDATA")?.join("icons");
    let file = folder.join(format!("{kind}-{id}.png"));
    if !file.exists() {
        std::fs::create_dir_all(&folder)?;
        let client = Client::new("ddragon.leagueoflegends.com", 443, Server::Public)?;
        let version = version(&client, &folder)?;
        let path = format!("/cdn/{version}/img/{kind}/{id}.png");
        std::fs::write(&file, client.get(&path, |_| ())?)?;
    }
    let picture = decode(&file);
    if picture.is_err() {
        _ = std::fs::remove_file(&file);
    }
    picture
}

/// Latest version of the game that the files know about.
fn version(client: &Client, folder: &Path) -> Result<String> {
    let file = folder.join("version");
    let age = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .map(|at| SystemTime::now().duration_since(at).unwrap_or_default());
    if age.is_ok_and(|age| age < DAY) {
        return Ok(std::fs::read_to_string(&file)?);
    }
    let all: Vec<String> = serde_json::from_slice(&client.get("/api/versions.json", |_| ())?)?;
    let latest = all.into_iter().next().context("no versions")?;
    let valid = latest.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    ensure!(valid, "odd version");
    std::fs::write(&file, &latest)?;
    Ok(latest)
}

fn decode(file: &Path) -> Result<Thumb> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(file),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let small = factory.CreateBitmapScaler()?;
        let frame = decoder.GetFrame(0)?;
        small.Initialize(&frame, SIDE, SIDE, WICBitmapInterpolationModeFant)?;
        let plain = factory.CreateFormatConverter()?;
        plain.Initialize(
            &small,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut pixels = vec![0; (SIDE * SIDE * 4) as usize];
        plain.CopyPixels(std::ptr::null(), SIDE * 4, &mut pixels)?;
        Ok(Thumb {
            width: SIDE,
            height: SIDE,
            pixels,
        })
    }
}
