//! gametl-speed32.exe <game.exe> [arguments…]: starts the game in its own folder, loads gametl_speedhook.dll (next to
//! this program) into it, waits for the game to close and ends with the game's exit code, so GameTL can follow it as
//! if it had started the game itself. 32-bit, because only a 32-bit program can load a DLL into a 32-bit game this way.
#![windows_subsystem = "windows"]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, CreateRemoteThread, GetExitCodeProcess, INFINITE, PROCESS_INFORMATION,
    ResumeThread, STARTUPINFOW, WaitForSingleObject,
};

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// A command line argument, quoted the way Windows programs read them back.
fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                out.push(ch);
                slashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// Loads the DLL into the (still suspended) game: LoadLibraryW runs in a new thread of the game.
unsafe fn inject(process: windows_sys::Win32::Foundation::HANDLE, dll: &Path) -> bool {
    unsafe {
        let path = wide(dll.as_os_str());
        let size = path.len() * 2;
        let mem = VirtualAllocEx(process, std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if mem.is_null() {
            return false;
        }
        let mut written = 0;
        let ok = WriteProcessMemory(process, mem, path.as_ptr().cast(), size, &mut written) != 0;
        let kernel = GetModuleHandleW(wide(OsStr::new("kernel32.dll")).as_ptr());
        let load = GetProcAddress(kernel, c"LoadLibraryW".as_ptr().cast());
        let mut loaded = false;
        if let (true, Some(load)) = (ok, load) {
            // kernel32 sits at the same address in every 32-bit process of this session
            let start: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = std::mem::transmute(load);
            let thread = CreateRemoteThread(process, std::ptr::null(), 0, Some(start), mem, 0, std::ptr::null_mut());
            if !thread.is_null() {
                loaded = WaitForSingleObject(thread, 10_000) == WAIT_OBJECT_0;
                CloseHandle(thread);
            }
        }
        VirtualFreeEx(process, mem, 0, MEM_RELEASE);
        loaded
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(game) = args.first().map(Path::new) else { std::process::exit(2) };
    let dll = std::env::current_exe().unwrap_or_default().with_file_name("gametl_speedhook.dll");
    let line: Vec<String> = args.iter().map(|a| quote(a)).collect();
    let mut line = wide(OsStr::new(&line.join(" ")));
    let folder = wide(game.parent().unwrap_or(Path::new(".")).as_os_str());
    let app = wide(game.as_os_str());
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let started = CreateProcessW(
            app.as_ptr(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_SUSPENDED,
            std::ptr::null(),
            folder.as_ptr(),
            &si,
            &mut pi,
        );
        if started == 0 {
            std::process::exit(3);
        }
        // without the DLL the game still runs, at its own speed
        if dll.is_file() {
            inject(pi.hProcess, &dll);
        }
        ResumeThread(pi.hThread);
        CloseHandle(pi.hThread);
        WaitForSingleObject(pi.hProcess, INFINITE);
        let mut code = 0u32;
        GetExitCodeProcess(pi.hProcess, &mut code);
        CloseHandle(pi.hProcess);
        std::process::exit(code as i32);
    }
}
