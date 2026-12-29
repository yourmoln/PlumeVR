use anyhow::{Context, Result, ensure};
use std::{
    ffi::OsString,
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
    sync::Mutex,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
        System::{
            Com::CoTaskMemFree,
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
        },
        UI::{
            Shell::{
                FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath, ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::w,
};

pub(crate) fn registry_folder() -> Result<PathBuf> {
    // ALVR 20.14.1 always uses LocalAppData. Steam may already be running in
    // another environment, so a process-local override cannot select a safe file.
    for key in ["VR_PATHREG_OVERRIDE", "VR_OVERRIDE"] {
        ensure!(
            std::env::var_os(key).is_none_or(|value| value.is_empty()),
            "{key} is set. ALVR and SteamVR may resolve different installations"
        );
    }
    let mut pointer = null_mut();
    // SAFETY: valid out pointer. The shell returns a terminated UTF-16 buffer
    // allocated by the COM allocator, freed here even on a failed HRESULT.
    unsafe {
        let hr = SHGetKnownFolderPath(
            &FOLDERID_LocalAppData,
            KF_FLAG_DONT_VERIFY as u32,
            null_mut(),
            &mut pointer,
        );
        if hr < 0 || pointer.is_null() {
            CoTaskMemFree(pointer.cast());
            anyhow::bail!("cannot resolve LocalAppData (HRESULT {hr:#x})");
        }
        let mut len = 0;
        while *pointer.add(len) != 0 {
            len += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(pointer, len));
        CoTaskMemFree(pointer.cast());
        Ok(PathBuf::from(path).join("openvr"))
    }
}

pub(crate) fn is_server(name: &[u16]) -> bool {
    let name = &name[..name.iter().position(|&ch| ch == 0).unwrap_or(name.len())];
    let expected = b"vrserver.exe";
    name.len() == expected.len()
        && name
            .iter()
            .zip(expected)
            .all(|(&ch, &ascii)| ch <= 127 && (ch as u8).eq_ignore_ascii_case(&ascii))
}

fn snapshot() -> Result<bool> {
    // SAFETY: request process names only. A successful snapshot is owned by
    // OwnedHandle and closed on every return, including early matches.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error()).context("cannot enumerate Windows processes");
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(handle.as_raw_handle(), &mut entry);
        while ok != 0 {
            if is_server(&entry.szExeFile) {
                return Ok(true);
            }
            ok = Process32NextW(handle.as_raw_handle(), &mut entry);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
            Ok(false)
        } else {
            Err(err).context("incomplete Windows process snapshot")
        }
    }
}

pub(crate) fn running(fresh: bool) -> Result<bool> {
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((at, result)) = *last {
        if !fresh && at.elapsed() < Duration::from_secs(1) {
            return Ok(result);
        }
    }
    let result = snapshot()?;
    *last = Some((Instant::now(), result));
    Ok(result)
}

pub(crate) fn check_shell_result(code: isize) -> Result<()> {
    ensure!(
        code > 32,
        "SteamVR URL was rejected by ShellExecuteW (code {code}). Check the Steam URL association"
    );
    Ok(())
}

pub(crate) fn dispatch() -> Result<()> {
    // SAFETY: both strings are fixed, NUL-terminated literals. No executable,
    // arguments, directory, or URL come from the registry or driver root.
    let code = unsafe {
        ShellExecuteW(
            null_mut(),
            w!("open"),
            w!("steam://rungameid/250820"),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    check_shell_result(code as isize)
}
