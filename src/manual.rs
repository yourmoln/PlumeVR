//! A small native form gives users normal text editing, paste and keyboard
//! navigation. The panel asks for confirmation again before trusting a client.
use crate::{
    drawing::wide,
    host::ManualHost,
    locale::{Key as K, Language},
};
use anyhow::{Result, ensure};
use std::{cell::RefCell, ptr::null};
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Controls::EM_SETLIMITTEXT, WindowsAndMessaging::*},
};

struct Input {
    language: Language,
    target: RefCell<Option<ManualHost>>,
    test: bool,
}

pub fn prompt(parent: HWND, language: Language, test: bool) -> Result<Option<ManualHost>> {
    let input = Input {
        language,
        target: RefCell::new(None),
        test,
    };
    // DialogBoxParamW does not return until the dialog has been dismissed.
    let result = unsafe {
        DialogBoxParamW(
            GetModuleHandleW(null()),
            102_usize as *const u16,
            parent,
            Some(dialog),
            &input as *const Input as isize,
        )
    };
    ensure!(result != -1, "Cannot load the pairing dialog");
    Ok(input.target.into_inner())
}

unsafe extern "system" fn dialog(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    // The pointer is set only in WM_INITDIALOG. No mutable reference is held
    // during nested synchronous messages from text or focus operations.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(h, GWLP_USERDATA, l);
        }
        let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Input;
        let Some(input) = ptr.as_ref() else { return 0 };
        let text = |id, key| SetDlgItemTextW(h, id, wide(input.language.t(key)).as_ptr());
        if msg == WM_INITDIALOG {
            SetWindowTextW(h, wide(input.language.t(K::Manual)).as_ptr());
            text(201, K::ManualHelp);
            text(202, K::HostName);
            text(204, K::HostIp);
            text(IDOK, K::Review);
            text(IDCANCEL, K::Cancel);
            // Validate complete input instead of silently accepting truncated IPs.
            for id in [203, 205] {
                SendMessageW(GetDlgItem(h, id), EM_SETLIMITTEXT, 128, 0);
            }
            if input.test {
                SetDlgItemTextW(h, 203, wide("0042").as_ptr());
                SetDlgItemTextW(h, 205, wide("192.168.42.8").as_ptr());
                SendMessageW(h, WM_COMMAND, IDOK as usize, 0);
            }
            return 1;
        }
        if msg == WM_CLOSE || (msg == WM_COMMAND && (w & 0xffff) as i32 == IDCANCEL) {
            EndDialog(h, 0);
            return 1;
        }
        if msg == WM_COMMAND && (w & 0xffff) as i32 == IDOK {
            let get = |id| {
                let mut buf = [0u16; 130];
                let n = GetDlgItemTextW(h, id, buf.as_mut_ptr(), buf.len() as i32) as usize;
                String::from_utf16_lossy(&buf[..n])
            };
            match ManualHost::parse(&get(203), &get(205)) {
                Ok(target) => {
                    *input.target.borrow_mut() = Some(target);
                    EndDialog(h, 1);
                }
                Err(_) if input.test => {
                    EndDialog(h, 0);
                }
                Err(_) => {
                    text(206, K::InvalidInput);
                }
            }
            return 1;
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        }
    }
    0
}
