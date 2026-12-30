//  WDM - Web Download Manager, an open sourced
//  multi platform Download Manager written in RUST
//
//  Copyright (C) 2026-present irisXDR <https://github.com/irisXDR>
//
//  This file is part of WDM.
//
//  WDM is free software: you can redistribute it and/or modify
//  it under the terms of the GNU Affero General Public License v3.0 as published
//  by the Free Software Foundation, either version 3 of the License, or
//  (at your option) any later version.
//
//  WDM is distributed in the hope that it will be useful,
//  but WITHOUT ANY WARRANTY; without even the implied warranty of
//  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
//  GNU Affero General Public License v3.0 for more details.
//
//  WDM is inspired from IDM
//
//  You should have received a copy of the GNU Affero General Public License v3.0
//  along with WDM.  If not, see <http://www.gnu.org/licenses/>.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use winapi::shared::winerror::ERROR_NOT_SUPPORTED;
use winapi::um::errhandlingapi::{GetLastError, SetLastError};
use winapi::um::synchapi::{CancelWaitableTimer, CreateWaitableTimerW, SetWaitableTimer};
use winapi::um::winnt::LARGE_INTEGER;

pub(super) struct WindowsAlarm(OwnedHandle);
impl crate::appcore::WakeAlarm for WindowsAlarm {}

impl Drop for WindowsAlarm {
    fn drop(&mut self) {
        unsafe { CancelWaitableTimer(self.0.as_raw_handle().cast()) };
    }
}

fn filetime(unix_secs: u64) -> io::Result<i64> {
    const WINDOWS_EPOCH_DELTA: u64 = 11_644_473_600;
    unix_secs
        .checked_add(WINDOWS_EPOCH_DELTA)
        .and_then(|secs| secs.checked_mul(10_000_000))
        .and_then(|ticks| i64::try_from(ticks).ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Wake time is outside the Windows timer range",
            )
        })
}

pub(super) fn arm(at: u64, resume: bool) -> io::Result<WindowsAlarm> {
    let mut due: LARGE_INTEGER = unsafe { std::mem::zeroed() };
    *unsafe { due.QuadPart_mut() } = filetime(at)?;
    let handle = unsafe { CreateWaitableTimerW(null_mut(), 0, null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let alarm = WindowsAlarm(unsafe { OwnedHandle::from_raw_handle(handle.cast()) });
    // Windows can accept the timer while reporting that the machine
    // cannot resume from suspend, so clear the thread error first.
    let (ok, code) = unsafe {
        SetLastError(0);
        let ok = SetWaitableTimer(handle, &due, 0, None, null_mut(), i32::from(resume));
        (ok, GetLastError())
    };
    if ok == 0 || (resume && code == ERROR_NOT_SUPPORTED) {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok(alarm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winapi::um::{synchapi::WaitForSingleObject, winbase::WAIT_OBJECT_0};

    #[test]
    fn native_absolute_timer_signals() {
        assert_eq!(filetime(0).unwrap(), 116_444_736_000_000_000);
        assert!(filetime(u64::MAX).is_err());
        // Exercise the Windows timer without altering the sleep state.
        let alarm = arm(crate::util::now_ts() + 1, false).unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(alarm.0.as_raw_handle().cast(), 5000) },
            WAIT_OBJECT_0
        );
    }
}
