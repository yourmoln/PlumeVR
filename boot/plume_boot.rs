//! Windows launch coordination for the OpenVR provider.
//! Verify the loaded DLL's installation independently of the panel process.
use std::{
    ffi::{OsString, c_void},
    fs,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleExW(flags: u32, address: *const u16, module: *mut *mut c_void) -> i32;
    fn GetModuleFileNameW(module: *mut c_void, buffer: *mut u16, len: u32) -> u32;
}

fn loaded_module() -> Option<PathBuf> {
    let mut module = std::ptr::null_mut();
    let mut buffer = vec![0u16; 32768];
    const FROM_ADDRESS: u32 = 4;
    const UNCHANGED_REFCOUNT: u32 = 2;
    // The address belongs to this very module. The loader owns its reference.
    unsafe {
        if GetModuleHandleExW(
            FROM_ADDRESS | UNCHANGED_REFCOUNT,
            loaded_module as *const () as *const u16,
            &mut module,
        ) == 0
            || module.is_null()
        {
            return None;
        }
        let len = GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) as usize;
        if len == 0 || len == buffer.len() {
            return None;
        }
        Some(OsString::from_wide(&buffer[..len]).into())
    }
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    if !a.is_absolute() || !b.is_absolute() {
        return false;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(first), Ok(second)) => first == second,
        _ => false,
    }
}

pub fn installed_here(root: &Path) -> bool {
    let dll = root.join("bin/win64/driver_alvr_server.dll");
    loaded_module().is_some_and(|loaded| same_file(&dll, &loaded))
}

fn consume(root: &Path, now: u64) -> bool {
    let path = root.join("plume-launch.json");
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return false;
    };
    if !meta.is_file() || meta.len() > 32 {
        return false;
    }
    // Read at most 32 bytes even if the file was replaced after metadata().
    use std::io::Read;
    let mut data = String::new();
    let Ok(file) = fs::File::open(&path) else {
        return false;
    };
    if file.take(32).read_to_string(&mut data).is_err() || fs::remove_file(path).is_err() {
        return false;
    }
    data.trim()
        .parse::<u64>()
        .ok()
        .and_then(|issued| now.checked_sub(issued))
        .is_some_and(|age| age <= 90)
}

pub fn requested(root: &Path) -> bool {
    let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return false;
    };
    consume(root, now.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_matches_a_real_module_and_tolerates_case() {
        let exe = std::env::current_exe().unwrap();
        let lowercase = PathBuf::from(exe.to_string_lossy().to_lowercase());
        assert!(same_file(&exe, &lowercase));
        assert!(same_file(&exe, &loaded_module().unwrap()));
        assert!(!installed_here(exe.parent().unwrap()));
        assert!(!same_file(&exe, &exe.with_extension("missing")));
    }

    #[test]
    fn explicit_launch_is_one_shot_and_expires() {
        let dir = std::env::temp_dir().join(format!("plume-启动-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("plume-launch.json");
        assert!(!consume(&dir, 100));
        for (data, expected) in [
            ("100\n", true),
            ("10", true),
            ("9", false),
            ("101", false),
            ("bad", false),
        ] {
            fs::write(&file, data).unwrap();
            assert_eq!(consume(&dir, 100), expected);
            assert!(!consume(&dir, 100));
        }
        assert!(!requested(&dir));
        fs::remove_dir(dir).unwrap();
    }
}
