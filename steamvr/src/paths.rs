//! Local DOS paths only. Never traverse a driver-supplied UNC path or a junction.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::{
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetDriveTypeW, GetFileInformationByHandle,
    },
    System::WindowsProgramming::{DRIVE_FIXED, DRIVE_NO_ROOT_DIR, DRIVE_RAMDISK, DRIVE_REMOVABLE},
};

pub(crate) fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn reserved(part: &str) -> bool {
    let base = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

// Convert canonicalize()'s verbatim drive prefix to the form ALVR reads from JSON.
// Reject ambiguous components instead of silently resolving them to another file.
pub(crate) fn local(path: &Path) -> Result<PathBuf> {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        anyhow::bail!("expected an absolute Windows drive path");
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        anyhow::bail!("network and device paths are not supported");
    };
    ensure!(
        components.next() == Some(Component::RootDir),
        "drive-relative path"
    );
    let mut output = PathBuf::from(format!("{}:\\", char::from(drive)));
    // SAFETY: wide() provides a live, terminated drive root for the call.
    let kind = unsafe { GetDriveTypeW(wide(&output).as_ptr()) };
    if kind == DRIVE_NO_ROOT_DIR {
        return Err(io::Error::new(io::ErrorKind::NotFound, "drive is no longer present").into());
    }
    ensure!(
        matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK),
        "expected a local drive"
    );
    for component in components {
        let Component::Normal(part) = component else {
            anyhow::bail!("path contains a relative component");
        };
        let part = part.to_str().context("OpenVR requires Unicode paths")?;
        ensure!(
            !part.ends_with([' ', '.'])
                && !part.contains([':', '/', '\\', '<', '>', '"', '|', '?', '*'])
                && !part.chars().any(char::is_control)
                && !reserved(part),
            "unsafe Windows path component"
        );
        output.push(part);
    }
    Ok(output)
}

pub(crate) fn same_spelling(a: &Path, b: &Path) -> bool {
    // SAFETY: the buffers are NUL terminated and local() rejected embedded NULs.
    unsafe { CompareStringOrdinal(wide(a).as_ptr(), -1, wide(b).as_ptr(), -1, 1) == CSTR_EQUAL }
}

pub(crate) fn info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut result = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file supplies a valid handle and result is writable for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut result) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

pub(crate) fn same_file(a: &File, b: &File) -> Result<bool> {
    let (a, b) = (info(a)?, info(b)?);
    Ok((a.dwVolumeSerialNumber, a.nFileIndexHigh, a.nFileIndexLow)
        == (b.dwVolumeSerialNumber, b.nFileIndexHigh, b.nFileIndexLow))
}

// Keep each parent open without FILE_SHARE_DELETE while resolving children.
// FILE_FLAG_OPEN_REPARSE_POINT makes the check apply to the link itself.
pub(crate) struct Folder {
    pub path: PathBuf,
    _parents: Vec<File>,
    handle: File,
}

impl Folder {
    pub fn open(path: &Path) -> Result<Self> {
        let path = local(path)?;
        let mut parents = Vec::new();
        for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let file = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(dir)
                .with_context(|| format!("cannot inspect folder {}", dir.display()))?;
            let meta = file.metadata()?;
            ensure!(
                meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "expected a local folder without redirection at {}",
                dir.display()
            );
            parents.push(file);
        }
        let handle = parents.pop().context("missing directory")?;
        Ok(Self {
            path,
            _parents: parents,
            handle,
        })
    }

    pub fn matches(&self, other: &Path) -> Result<bool> {
        let Ok(other) = local(other) else {
            return Ok(false);
        };
        if other == self.path {
            return Ok(true);
        }
        if !same_spelling(&other, &self.path) {
            return Ok(false);
        }
        // Case-sensitive NTFS directories can contain distinct names differing only by case.
        match Self::open(&other) {
            Ok(folder) => same_file(&self.handle, &folder.handle),
            Err(error) if missing(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn file(&self, name: &str, replacing: bool) -> Result<File> {
        let path = self.path.join(name);
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | if replacing { FILE_SHARE_DELETE } else { 0 })
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "expected a regular file without redirection at {}",
            path.display()
        );
        ensure!(
            info(&file)?.nNumberOfLinks == 1,
            "refusing hard-linked file {}",
            path.display()
        );
        Ok(file)
    }
}

pub(crate) fn missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
}

pub(crate) fn read_json(file: &File) -> Result<Vec<u8>> {
    const LIMIT: u64 = 1 << 20;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "OpenVR JSON exceeds 1 MiB");
    Ok(bytes)
}
