//! Move a file or folder to the Recycle Bin , never delete it for good here (gametl/trash.py).
//! Something too big for the Bin isn't deleted silently: Windows asks first, and a No leaves it where it is.
//! `GAMETL_TEST_TRASH`, for tests: "refuse" is a Bin that takes nothing; else a folder that stands in for the Bin, so test runs don't fill the real one.
use std::path::Path;

/// True when `path` went to the Bin (or was already gone); false when it is still there.
pub fn move_to_trash(path: &Path) -> bool {
    if !path.exists() {
        return true;
    }
    if let Ok(stand_in) = std::env::var("GAMETL_TEST_TRASH") {
        if stand_in == "refuse" {
            return false;
        }
        let name = path.file_name().unwrap_or_default();
        let _ = std::fs::create_dir_all(&stand_in);
        let _ = std::fs::rename(path, Path::new(&stand_in).join(name));
        return !path.exists();
    }
    to_bin(path);
    !path.exists()
}

#[cfg(not(windows))]
fn to_bin(path: &Path) {
    let _ = trash::delete(path);
}

#[cfg(windows)]
fn to_bin(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };
    let Ok(full) = std::path::absolute(path) else { return };
    // a double-NUL ended list of one
    let wide: Vec<u16> = full.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = wide.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING) as _;
    unsafe {
        SHFileOperationW(&mut op);
    }
}
