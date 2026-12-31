//! Just enough HTTPS, through Windows' own WinHTTP.

use std::ffi::c_void;
use std::fmt;

use anyhow::{Result, bail};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        Ok(Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { _ = WinHttpCloseHandle(self.0) };
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Server {
    /// Out on the internet, with a certificate that Windows accepts.
    Public,
    /// The game on this computer, which signs its own certificate.
    Game,
    /// The same, for answers that take a while.
    SlowGame,
    /// A stand-in for GitHub on this computer, to try updates out.
    #[cfg(feature = "local-updates")]
    Local,
}

/// An answer other than 200.
#[derive(Debug)]
pub struct Status(pub u32);

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "HTTP {}", self.0)
    }
}

impl std::error::Error for Status {}

/// Nothing we ask for comes close; a longer answer is a mistake.
const LONGEST: usize = 200 << 20;

pub struct Client {
    connection: Handle,
    _session: Handle,
    server: Server,
    /// Sent along with every request.
    headers: Vec<u16>,
}

impl Client {
    pub fn new(host: &str, port: u16, server: Server) -> Result<Self> {
        unsafe {
            let access = match server {
                Server::Public => WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                _ => WINHTTP_ACCESS_TYPE_NO_PROXY,
            };
            let session = Handle::new(WinHttpOpen(
                w!("LolRecorder"),
                access,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            match server {
                Server::Game => WinHttpSetTimeouts(session.0, 500, 500, 1000, 1000)?,
                Server::SlowGame => WinHttpSetTimeouts(session.0, 500, 500, 10_000, 10_000)?,
                _ => WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 15_000)?,
            }
            let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), port, 0))?;
            Ok(Self {
                connection,
                _session: session,
                server,
                headers: Vec::new(),
            })
        }
    }

    pub fn with_password(mut self, user: &str, password: &str) -> Self {
        let secret = base64(format!("{user}:{password}").as_bytes());
        let header = format!("Authorization: Basic {secret}");
        self.headers = header.encode_utf16().collect();
        self
    }

    /// Fetches the whole answer, reporting how many bytes have arrived.
    pub fn get(&self, path: &str, mut progress: impl FnMut(usize)) -> Result<Vec<u8>> {
        let flags = match self.server {
            #[cfg(feature = "local-updates")]
            Server::Local => WINHTTP_OPEN_REQUEST_FLAGS(0),
            _ => WINHTTP_FLAG_SECURE,
        };
        unsafe {
            let request = Handle::new(WinHttpOpenRequest(
                self.connection.0,
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            ))?;
            if matches!(self.server, Server::Game | Server::SlowGame) {
                // This never leaves the PC.
                let trust = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                    | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                    | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                    | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
                WinHttpSetOption(
                    Some(request.0),
                    WINHTTP_OPTION_SECURITY_FLAGS,
                    Some(&trust.to_ne_bytes()),
                )?;
            }
            let headers = (!self.headers.is_empty()).then_some(&self.headers[..]);
            WinHttpSendRequest(request.0, headers, None, 0, 0, 0)?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
            let (mut status, mut size) = (0u32, 4u32);
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut status).cast()),
                &mut size,
                std::ptr::null_mut(),
            )?;
            if status != 200 {
                return Err(Status(status).into());
            }
            let mut body = Vec::new();
            loop {
                let (mut chunk, mut read) = ([0u8; 16 * 1024], 0);
                WinHttpReadData(
                    request.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read,
                )?;
                if read == 0 {
                    return Ok(body);
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if body.len() > LONGEST {
                    bail!("the answer is too long");
                }
                progress(body.len());
            }
        }
    }
}

fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for group in data.chunks(3) {
        let part = |i: usize| (group.get(i).copied().unwrap_or(0) as usize) << (16 - 8 * i);
        let bits = part(0) | part(1) | part(2);
        for i in 0..4 {
            out.push(match i <= group.len() {
                true => LETTERS[bits >> (18 - 6 * i) & 63] as char,
                false => '=',
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn encodes_passwords() {
        for (plain, encoded) in [
            ("", ""),
            ("riot:x", "cmlvdDp4"),
            ("ab", "YWI="),
            ("a", "YQ=="),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
    }
}
