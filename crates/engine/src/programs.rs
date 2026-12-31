//! Other programs, to record what they play.

use std::path::PathBuf;

use anyhow::Result;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{Interface, PWSTR};

struct Process {
    id: u32,
    parent: u32,
    exe: String,
}

fn running() -> Vec<Process> {
    let mut found = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let name = entry.szExeFile.split(|c| *c == 0).next().unwrap_or(&[]);
            found.push(Process {
                id: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                exe: String::from_utf16_lossy(name),
            });
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        _ = CloseHandle(snapshot);
    }
    found
}

/// The first process of a program: the rest descend from it.
fn root(all: &[Process], exe: &str) -> Option<u32> {
    let named = |p: &&Process| p.exe.eq_ignore_ascii_case(exe);
    let is_child = |p: &Process| all.iter().filter(named).any(|other| other.id == p.parent);
    all.iter()
        .filter(named)
        .find(|p| !is_child(p))
        .map(|p| p.id)
}

pub fn find(exe: &str) -> Option<u32> {
    root(&running(), exe)
}

/// Where a program that is open was installed.
pub fn program_path(exe: &str) -> Option<PathBuf> {
    let id = find(exe)?;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let (mut path, mut len) = ([0u16; 1024], 1024);
        let text = PWSTR(path.as_mut_ptr());
        let found = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, text, &mut len);
        _ = CloseHandle(process);
        found.ok()?;
        Some(String::from_utf16_lossy(&path[..len as usize]).into())
    }
}

/// Executables of the programs that are using the speakers. The calling thread
/// must have COM initialised.
pub fn playing() -> Result<Vec<String>> {
    let all = running();
    let mut found: Vec<String> = Vec::new();
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let speakers = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let manager: IAudioSessionManager2 = speakers.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        for i in 0..sessions.GetCount()? {
            let session: IAudioSessionControl2 = sessions.GetSession(i)?.cast()?;
            let id = session.GetProcessId().unwrap_or(0);
            let program = all.iter().find(|p| p.id == id && id != std::process::id());
            // Process 0 and the services play the sounds of Windows itself.
            let system = |p: &&Process| p.id == 0 || p.exe.eq_ignore_ascii_case("svchost.exe");
            if let Some(program) = program.filter(|p| !system(p)) {
                found.push(program.exe.clone());
            }
        }
    }
    found.sort_by_key(|n| n.to_lowercase());
    found.dedup();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_first_process_of_a_program() {
        let process = |id, parent, exe: &str| Process {
            id,
            parent,
            exe: exe.into(),
        };
        let all = [
            process(7, 5, "Discord.exe"),
            process(5, 2, "Discord.exe"),
            process(2, 1, "explorer.exe"),
            process(9, 7, "Discord.exe"),
        ];
        assert_eq!(root(&all, "discord.exe"), Some(5));
        assert_eq!(root(&all, "spotify.exe"), None);
        assert!(!running().is_empty());
    }
}
