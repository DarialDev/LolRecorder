//! Every timestamp in the engine is QPC time in 100 ns units, the same clock
//! that Windows Graphics Capture and WASAPI report.

use std::sync::OnceLock;

use anyhow::Result;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForSingleObject,
};

pub const HNS_PER_SEC: i64 = 10_000_000;

pub fn now() -> i64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0;
        unsafe { QueryPerformanceFrequency(&mut f).expect("QPC is always available") };
        f
    });
    let mut t = 0;
    unsafe { QueryPerformanceCounter(&mut t).expect("QPC is always available") };
    (t as i128 * HNS_PER_SEC as i128 / freq as i128) as i64
}

/// Sub-millisecond sleep that does not raise the system timer resolution.
pub struct Timer(HANDLE);

impl Timer {
    pub fn new() -> Result<Self> {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )?
        };
        Ok(Self(handle))
    }

    pub fn wait_until(&self, deadline: i64) -> Result<()> {
        let left = deadline - now();
        if left > 0 {
            unsafe {
                SetWaitableTimer(self.0, &-left, 0, None, None, false)?;
                WaitForSingleObject(self.0, INFINITE);
            }
        }
        Ok(())
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        unsafe { _ = CloseHandle(self.0) };
    }
}
