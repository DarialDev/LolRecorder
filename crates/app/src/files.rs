//! Files and the clipboard, the way Explorer handles them.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use anyhow::{Context, Result, anyhow, bail, ensure};
use windows::Win32::Foundation::{E_ABORT, GlobalFree, HANDLE, HWND};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::core::{BOOL, HRESULT, HSTRING, PCWSTR, Ref, implement, w};

const TEXT: u32 = 13;
const FILES: u32 = 15;

/// There is no Recycle Bin for it, or it does not fit.
#[derive(Debug)]
pub struct NoBin;

impl std::fmt::Display for NoBin {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the Recycle Bin cannot take it")
    }
}

impl std::error::Error for NoBin {}

/// Stops Windows from deleting for good what the Recycle Bin cannot take:
/// otherwise it does so without a word.
#[implement(IFileOperationProgressSink)]
struct OnlyToBin(Arc<AtomicBool>);

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for OnlyToBin_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> windows::core::Result<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            self.0.store(true, Relaxed);
        }
        match self.0.load(Relaxed) {
            true => Err(E_ABORT.into()),
            false => Ok(()),
        }
    }
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

/// Largest file that the Recycle Bin of the drive of `path` takes, in bytes.
/// Windows does not say when something is too big for it. `None` if unknown.
fn bin_size(path: &Path) -> Option<u64> {
    let (mut root, mut volume) = ([0u16; 512], [0u16; 64]);
    unsafe {
        GetVolumePathNameW(&HSTRING::from(path), &mut root).ok()?;
        GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut volume).ok()?;
    }
    // Such as `\\?\Volume{...}\`.
    let volume = String::from_utf16_lossy(&volume);
    let id = &volume[volume.find('{')?..=volume.find('}')?];
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{id}");
    let (mut megabytes, mut size) = (0u32, 4);
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            w!("MaxCapacity"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut megabytes).cast()),
            Some(&mut size),
        )
    };
    found.is_ok().then_some((megabytes as u64) << 20)
}

/// Moves a video and what was saved about it to the Recycle Bin. Fails with
/// `NoBin`, leaving them alone, when that is not possible.
pub fn recycle(video: &Path) -> Result<()> {
    let bytes = std::fs::metadata(video)?.len();
    ensure!(bin_size(video).is_none_or(|most| bytes < most), NoBin);
    // Windows only does this in a thread of this kind.
    let work = || unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = to_bin(video);
        CoUninitialize();
        result
    };
    std::thread::scope(|scope| scope.spawn(work).join())
        .unwrap_or_else(|_| Err(anyhow!("the thread panicked")))
}

unsafe fn to_bin(video: &Path) -> Result<()> {
    let refused = Arc::new(AtomicBool::new(false));
    let sink: IFileOperationProgressSink = OnlyToBin(refused.clone()).into();
    let details = video.with_extension("json");
    let done = unsafe {
        let work: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        work.SetOperationFlags(
            FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOFX_RECYCLEONDELETE
                | FOFX_EARLYFAILURE,
        )?;
        for path in [video, &details] {
            if path == video || path.exists() {
                let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
                work.DeleteItem(&item, &sink)?;
            }
        }
        work.PerformOperations()
    };
    if refused.load(Relaxed) {
        return Err(NoBin.into());
    }
    done?;
    ensure!(!video.exists(), "could not delete it");
    Ok(())
}

/// Leaves the clipboard closed again whatever happens.
struct Clipboard;

impl Clipboard {
    fn open(hwnd: HWND) -> Result<Self> {
        unsafe { OpenClipboard(Some(hwnd))? };
        Ok(Self)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { _ = CloseClipboard() };
    }
}

/// Copies a file, to be pasted in a folder or a chat.
pub fn copy(hwnd: HWND, path: &Path) -> Result<()> {
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        fWide: BOOL(1),
        ..Default::default()
    };
    // A list with only one, so it ends with two zeros.
    let names: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let size = size_of::<DROPFILES>() + size_of_val(&names[..]);
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size)?;
        let start = GlobalLock(memory).cast::<u8>();
        if start.is_null() {
            _ = GlobalFree(Some(memory));
            bail!("no memory");
        }
        start.cast::<DROPFILES>().write_unaligned(header);
        let after = start.add(size_of::<DROPFILES>());
        std::ptr::copy_nonoverlapping(names.as_ptr().cast(), after, size_of_val(&names[..]));
        _ = GlobalUnlock(memory);
        let given = || -> Result<()> {
            let _clipboard = Clipboard::open(hwnd)?;
            EmptyClipboard()?;
            SetClipboardData(FILES, Some(HANDLE(memory.0)))?;
            Ok(())
        };
        // Once given, it belongs to Windows.
        given().inspect_err(|_| _ = GlobalFree(Some(memory)))
    }
}

/// The text in the clipboard.
pub fn copied_text(hwnd: HWND) -> Result<String> {
    unsafe {
        let _clipboard = Clipboard::open(hwnd)?;
        let memory = windows::Win32::Foundation::HGLOBAL(GetClipboardData(TEXT)?.0);
        let start = GlobalLock(memory).cast::<u16>();
        let text = (!start.is_null()).then(|| {
            let all = std::slice::from_raw_parts(start, GlobalSize(memory) / 2);
            String::from_utf16_lossy(all.split(|c| *c == 0).next().unwrap_or_default())
        });
        _ = GlobalUnlock(memory);
        text.context("no text")
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::FSCTL_SET_SPARSE;

    use super::*;

    /// Leaves two tiny files in the Recycle Bin.
    #[test]
    #[ignore]
    fn deletes_a_video_with_its_details() {
        let folder = std::env::temp_dir();
        let video = folder.join(format!("lolrec-recycle-{}.mp4", std::process::id()));
        std::fs::write(&video, "x").unwrap();
        std::fs::write(video.with_extension("json"), "{}").unwrap();
        recycle(&video).unwrap();
        assert!(!video.exists() && !video.with_extension("json").exists());
        assert!(recycle(&video).is_err());
    }

    #[test]
    fn leaves_alone_what_does_not_fit() {
        let video = std::env::temp_dir().join(format!("lolrec-big-{}.mp4", std::process::id()));
        // Only its size matters: none of it is ever written.
        let Some(most) = bin_size(&video) else { return };
        let file = std::fs::File::create(&video).unwrap();
        let sparse = unsafe {
            DeviceIoControl(
                HANDLE(file.as_raw_handle()),
                FSCTL_SET_SPARSE,
                None,
                0,
                None,
                0,
                None,
                None,
            )
        };
        if sparse.is_ok() && file.set_len(most + 1).is_ok() {
            assert!(recycle(&video).unwrap_err().is::<NoBin>());
            assert!(video.exists());
        }
        drop(file);
        std::fs::remove_file(&video).unwrap();
    }

    /// Network folders have no Recycle Bin.
    #[test]
    #[ignore = "needs the C$ share"]
    fn never_deletes_for_good() {
        let folder = std::env::temp_dir();
        let video = folder.join(format!("lolrec-keep-{}.mp4", std::process::id()));
        std::fs::write(&video, "x").unwrap();
        std::fs::write(video.with_extension("json"), "{}").unwrap();
        let path = video.to_string_lossy().replacen("C:", r"\\localhost\C$", 1);
        let result = recycle(Path::new(&path));
        assert!(result.unwrap_err().is::<NoBin>());
        for file in [video.with_extension("json"), video] {
            std::fs::remove_file(file).unwrap();
        }
    }
}
