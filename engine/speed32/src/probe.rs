//! gametl-localeprobe.exe <out file> <folder>: what a Shift-JIS game would see (tests/locale.rs starts it through
//! gametl-speed32.exe). Writes `name=value` lines: the code page (imported and looked up by name), Shift-JIS bytes
//! converted with the ANSI code page, whether CreateFileA made a file with the Japanese name and
//! whether FindFirstFileA lists it in Shift-JIS.
#![windows_subsystem = "windows"]

use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Globalization::{GetACP, MultiByteToWideChar};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileA, FILE_ATTRIBUTE_NORMAL, FindClose, FindFirstFileA, FindNextFileA, WIN32_FIND_DATAA,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

const NIHON: &[u8] = b"\x93\xfa\x96\x7b"; // 日本 in Shift-JIS

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(out), Some(folder)) = (args.get(1), args.get(2)) else { std::process::exit(2) };
    let mut lines = Vec::new();
    unsafe {
        lines.push(format!("acp={}", GetACP()));
        let k = GetModuleHandleA(c"kernel32.dll".as_ptr().cast());
        let found = GetProcAddress(k, c"GetACP".as_ptr().cast());
        lines.push(format!("acp_by_name={}", found.map_or(0, |f| f())));
        let mut buf = [0u16; 16];
        let n = MultiByteToWideChar(0, 0, NIHON.as_ptr(), NIHON.len() as i32, buf.as_mut_ptr(), 16);
        lines.push(format!("text={}", String::from_utf16_lossy(&buf[..n.max(0) as usize])));
        let nt = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        if let Some(f) = GetProcAddress(nt, c"RtlMultiByteToUnicodeN".as_ptr().cast()) {
            let f: unsafe extern "system" fn(*mut u16, u32, *mut u32, *const u8, u32) -> i32 = std::mem::transmute(f);
            let mut n = 0u32;
            f(buf.as_mut_ptr(), 32, &mut n, NIHON.as_ptr(), 4);
            lines.push(format!("ntdll={}", String::from_utf16_lossy(&buf[..(n / 2) as usize])));
        }
        let mut name = folder.as_bytes().to_vec();
        name.push(b'\\');
        name.extend_from_slice(NIHON);
        name.extend_from_slice(b".txt\0");
        let h = CreateFileA(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if h != INVALID_HANDLE_VALUE {
            CloseHandle(h);
        }
    }
    let file = std::path::Path::new(folder).join("日本.txt");
    lines.push(format!("file={}", file.is_file()));
    // and back: listing the folder hands the name over in Shift-JIS
    let mut listed = false;
    unsafe {
        let pattern = format!("{folder}\\*.txt\0");
        let mut found: WIN32_FIND_DATAA = std::mem::zeroed();
        let h = FindFirstFileA(pattern.as_ptr(), &mut found);
        if h != INVALID_HANDLE_VALUE {
            loop {
                let name = std::ffi::CStr::from_ptr(found.cFileName.as_ptr().cast()).to_bytes();
                listed |= name.strip_suffix(b".txt") == Some(NIHON);
                if FindNextFileA(h, &mut found) == 0 {
                    break;
                }
            }
            FindClose(h);
        }
    }
    lines.push(format!("listed={listed}"));
    let _ = std::fs::write(out, lines.join("\n"));
}
