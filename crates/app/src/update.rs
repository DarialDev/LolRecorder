//! Finds new versions published on GitHub, downloads and installs them.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

use crate::changelog::points;
use crate::config::data_folder;
use crate::http::{Client, Server, Status};
use crate::{Hwnd, WM_UPDATE};

const REPOSITORY: &str = "DarialDev/LolRecorder";
/// Name of the installer in every release.
const SETUP: &str = "LolRecorder-Setup.exe";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    /// Only plain versions, such as `1.2.3` or `v1.2.3`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut next = || parts.next()?.parse().ok();
        let version = Self(next()?, next()?, next()?);
        parts.next().is_none().then_some(version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Release {
    version: Version,
    /// Of the installer, within github.com.
    path: String,
    size: usize,
    /// In lowercase hexadecimal.
    sha256: String,
    /// What it brings, point by point.
    notes: Vec<String>,
}

impl Release {
    /// Reads GitHub's description of a release. Anything unexpected is an
    /// error: what this returns ends up being run.
    fn parse(v: &Value, repository: &str, setup: &str) -> Result<Self> {
        let tag = v["tag_name"].as_str().context("no tag")?;
        let version = Version::parse(tag).context("odd version")?;
        let assets = v["assets"].as_array().context("no files")?;
        let asset = assets
            .iter()
            .find(|a| a["name"] == setup)
            .context("no installer")?;
        let url = asset["browser_download_url"].as_str().unwrap_or_default();
        let path = url
            .strip_prefix("https://github.com")
            .filter(|p| p.starts_with(&format!("/{repository}/releases/download/")))
            .context("the installer is somewhere else")?;
        let sha256 = asset["digest"]
            .as_str()
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|d| d.len() == 64)
            .context("no digest")?;
        Ok(Self {
            version,
            path: path.to_owned(),
            size: asset["size"].as_u64().context("no size")? as usize,
            sha256: sha256.to_ascii_lowercase(),
            notes: points(v["body"].as_str().unwrap_or_default()),
        })
    }
}

fn connect(host: &str) -> Result<Client> {
    #[cfg(feature = "local-updates")]
    if !cfg!(test) {
        return Client::new("127.0.0.1", 8799, Server::Local);
    }
    Client::new(host, 443, Server::Public)
}

/// The newest release, or `None` if there are none yet.
fn latest(repository: &str, setup: &str) -> Result<Option<Release>> {
    let path = format!("/repos/{repository}/releases/latest");
    match connect("api.github.com")?.get(&path, |_| ()) {
        Ok(body) => Release::parse(&serde_json::from_slice(&body)?, repository, setup).map(Some),
        Err(e) if matches!(e.downcast_ref(), Some(Status(404))) => Ok(None),
        Err(e) => Err(e),
    }
}

fn sha256(data: &[u8]) -> Result<String> {
    let mut hash = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash).ok()? };
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

/// Downloads the installer and makes sure it is the one that was published.
fn fetch(release: &Release, mut progress: impl FnMut(f32)) -> Result<Vec<u8>> {
    let total = release.size.max(1) as f32;
    let data = connect("github.com")?.get(&release.path, |got| progress(got as f32 / total))?;
    ensure!(data.len() == release.size, "the download is incomplete");
    ensure!(sha256(&data)? == release.sha256, "the download is damaged");
    Ok(data)
}

fn folder() -> Result<PathBuf> {
    Ok(data_folder().context("no data folder")?.join("updates"))
}

fn save(release: &Release, data: &[u8]) -> Result<PathBuf> {
    let folder = folder()?;
    std::fs::create_dir_all(&folder)?;
    let path = folder.join(format!("LolRecorder-Setup-{}.exe", release.version));
    std::fs::write(&path, data)?;
    Ok(path)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    /// Not asked yet.
    Unknown,
    Checking,
    Latest,
    CheckFailed,
    Available,
    /// From 0 to 1.
    Downloading(f32),
    DownloadFailed,
    Ready(PathBuf),
}

struct Shared {
    stage: Stage,
    release: Option<Release>,
}

pub struct Updater {
    shared: Arc<Mutex<Shared>>,
    hwnd: Hwnd,
    /// Whether this copy came from the installer and can be replaced by it.
    pub installed: bool,
}

impl Updater {
    pub fn new(hwnd: Hwnd) -> Self {
        // Installers already used, or never.
        if let Ok(folder) = folder() {
            _ = std::fs::remove_dir_all(folder);
        }
        let exe = std::env::current_exe().unwrap_or_default();
        Self {
            shared: Arc::new(Mutex::new(Shared {
                stage: Stage::Unknown,
                release: None,
            })),
            hwnd,
            installed: exe.with_file_name("unins000.exe").exists(),
        }
    }

    pub fn stage(&self) -> Stage {
        self.shared.lock().unwrap().stage.clone()
    }

    /// The new version, once one has been found.
    pub fn version(&self) -> String {
        let shared = self.shared.lock().unwrap();
        let release = shared.release.as_ref();
        release.map_or_else(String::new, |r| r.version.to_string())
    }

    pub fn notes(&self) -> Vec<String> {
        let shared = self.shared.lock().unwrap();
        shared
            .release
            .as_ref()
            .map_or(Vec::new(), |r| r.notes.clone())
    }

    /// Runs `work` on its own thread, which ends in the stage it returns.
    fn start(&self, stage: Stage, work: impl FnOnce(&dyn Fn(Stage)) -> Stage + Send + 'static) {
        self.shared.lock().unwrap().stage = stage;
        let (shared, hwnd) = (self.shared.clone(), self.hwnd);
        thread::spawn(move || {
            let set = |stage| {
                shared.lock().unwrap().stage = stage;
                hwnd.post(WM_UPDATE);
            };
            let last = work(&set);
            set(last);
        });
    }

    /// Asks GitHub, unless a new version is already known.
    pub fn check(&self) {
        if !matches!(
            self.stage(),
            Stage::Unknown | Stage::Latest | Stage::CheckFailed
        ) {
            return;
        }
        let shared = self.shared.clone();
        self.start(Stage::Checking, move |_| {
            let current = Version::parse(CURRENT);
            match latest(REPOSITORY, SETUP) {
                Ok(Some(release)) if Some(release.version) > current => {
                    shared.lock().unwrap().release = Some(release);
                    Stage::Available
                }
                Ok(_) => Stage::Latest,
                Err(_) => Stage::CheckFailed,
            }
        });
    }

    pub fn download(&self) {
        if !matches!(self.stage(), Stage::Available | Stage::DownloadFailed) {
            return;
        }
        let Some(release) = self.shared.lock().unwrap().release.clone() else {
            return;
        };
        self.start(Stage::Downloading(0.0), move |set| {
            let mut shown = 0.0;
            let progress = |done: f32| {
                if done - shown >= 0.01 {
                    shown = done;
                    set(Stage::Downloading(done.min(1.0)));
                }
            };
            match fetch(&release, progress).and_then(|data| save(&release, &data)) {
                Ok(path) => Stage::Ready(path),
                Err(_) => Stage::DownloadFailed,
            }
        });
    }

    /// Starts the installer, which waits for this program to close and opens
    /// the new version.
    pub fn install(&self) -> Result<()> {
        let Stage::Ready(setup) = self.stage() else {
            bail!("nothing to install");
        };
        let result = run(&setup);
        if result.is_err() {
            self.shared.lock().unwrap().stage = Stage::DownloadFailed;
        }
        result
    }
}

fn run(setup: &Path) -> Result<()> {
    Command::new(setup)
        .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/RELAUNCH=1"])
        .spawn()?;
    Ok(())
}

/// Shows the releases in the browser, for copies that were not installed.
pub fn open_page() {
    let url = format!("https://github.com/{REPOSITORY}/releases/latest");
    _ = Command::new("explorer.exe").arg(url).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn description() -> Value {
        json!({
            "tag_name": "v0.10.0",
            "body": "- Una cosa\r\n- Otra",
            "assets": [
                {"name": "notas.txt"},
                {
                    "name": SETUP,
                    "size": 3,
                    "digest": format!("sha256:{}", "AB".repeat(32)),
                    "browser_download_url":
                        "https://github.com/DarialDev/LolRecorder/releases/download/v0.10.0/LolRecorder-Setup.exe",
                },
            ],
        })
    }

    #[test]
    fn compares_versions_by_number() {
        assert!(Version::parse("v0.10.0") > Version::parse("0.9.9"));
        assert_eq!(Version::parse("1.2.3"), Some(Version(1, 2, 3)));
        for odd in ["1.2", "1.2.3.4", "1.2.3-beta", "", "v", "1.2.x"] {
            assert_eq!(Version::parse(odd), None, "{odd}");
        }
        assert!(Version::parse(CURRENT).is_some());
    }

    #[test]
    fn reads_a_release() {
        let release = Release::parse(&description(), REPOSITORY, SETUP).unwrap();
        assert_eq!(release.version, Version(0, 10, 0));
        assert_eq!(release.sha256, "ab".repeat(32));
        assert_eq!(release.notes, ["Una cosa", "Otra"]);
        assert_eq!(
            release.path,
            "/DarialDev/LolRecorder/releases/download/v0.10.0/LolRecorder-Setup.exe"
        );
    }

    #[test]
    fn refuses_releases_it_cannot_verify() {
        let cases: [(&str, Value); 4] = [
            ("digest", Value::Null),
            ("digest", json!("md5:123")),
            ("browser_download_url", json!("https://example.com/a.exe")),
            (
                "browser_download_url",
                json!("https://github.com/otro/LolRecorder/releases/download/v1/a.exe"),
            ),
        ];
        for (field, value) in cases {
            let mut v = description();
            v["assets"][1][field] = value;
            assert!(Release::parse(&v, REPOSITORY, SETUP).is_err(), "{field}");
        }
    }

    #[test]
    fn hashes() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256(b"abc").unwrap(), expected);
    }

    /// Against the real GitHub, with another project's release:
    /// `cargo test -p lolrec-app -- --ignored`.
    #[test]
    #[ignore = "needs the internet"]
    fn downloads_a_real_release() {
        let v: Value = {
            let client = connect("api.github.com").unwrap();
            let body = client.get("/repos/jqlang/jq/releases/latest", |_| ());
            serde_json::from_slice(&body.unwrap()).unwrap()
        };
        // Its tags look like `jq-1.8.1`, which we do not accept.
        let mut v = v;
        v["tag_name"] = json!("v1.0.0");
        let mut release = Release::parse(&v, "jqlang/jq", "jq-windows-amd64.exe").unwrap();
        let mut last = 0.0;
        let data = fetch(&release, |p| last = p).unwrap();
        assert_eq!((&data[..2], last), (&b"MZ"[..], 1.0));
        release.sha256 = "0".repeat(64);
        assert!(fetch(&release, |_| ()).is_err());
        let missing = latest("DarialDev/no-existe-este-repositorio", SETUP);
        assert_eq!(missing.unwrap(), None);
    }
}
