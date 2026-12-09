//! gametl_speedhook.dll: loaded into a 32-bit game by gametl-speed32.exe. `GAMETL_HOOKS` (set by GameTL, inherited from
//! the helper) names what it does; without it only the speed:
//! * `speed`: game speed ×1–×5 for a game with no speed setting of its own (WOLF RPG Editor). The clock calls
//!   (QueryPerformanceCounter, GetTickCount, GetTickCount64, timeGetTime) are pointed at a clock that runs faster: the
//!   game believes more time has passed and runs more frames of its logic per second. F6 (while the game's window is
//!   in front) steps ×1 → ×2 → … → ×5 → ×1; the window title shows the speed.
//! * `ja`: the game runs as on Japanese Windows (code page 932, Shift-JIS), whatever this PC's language: Japanese file
//!   names open and Japanese text isn't garbled. ntdll's ANSI conversions use the Japanese table (Windows' own
//!   conversions: file names, window titles), and the game's code page, language and font calls answer Japanese.
//!
//! The calls are redirected in the import tables of the game's own modules (not Windows' DLLs, not this one), also of
//! DLLs it loads later (RPG Maker XP/VX: Game.exe loads RGSS*.dll) and of calls it looks up by name. Nothing is written
//! to disk. 32-bit only (the table layouts and import table walk below are the 32-bit ones).
#![allow(clippy::missing_safety_doc)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HANDLE, HMODULE};
use windows_sys::Win32::Globalization::{IsDBCSLeadByteEx, SetThreadLocale};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    GetProcessHeap, HeapAlloc, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualProtect,
};
use windows_sys::Win32::System::Performance::QueryPerformanceFrequency;
use windows_sys::Win32::System::ProcessStatus::K32EnumProcessModules;
use windows_sys::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F6};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, SetWindowTextW,
};
use windows_sys::core::BOOL;

const MAX_SPEED: i64 = 5;
const TITLE_MARK: &str = "  [GameTL ×";
const JAPANESE_CP: u32 = 932;
const JAPANESE_LCID: u32 = 0x0411;
const DEFAULT_CHARSET: u8 = 1;
const SHIFTJIS_CHARSET: u8 = 128;

type Qpc = unsafe extern "system" fn(*mut i64) -> BOOL;
type Tick = unsafe extern "system" fn() -> u32;
type Tick64 = unsafe extern "system" fn() -> u64;
type ProcAddress = unsafe extern "system" fn(HMODULE, *const u8) -> *const c_void;

#[derive(Clone, Copy, PartialEq)]
enum Group {
    Always,
    Speed,
    Ja,
}

// indexes into HOOKS / REAL
const QPC: usize = 0;
const PROC_ADDRESS: usize = 4;
const LOAD_A: usize = 5;
const LOAD_W: usize = 6;
const LOAD_EX_A: usize = 7;
const LOAD_EX_W: usize = 8;
const MB2WC: usize = 11;
const WC2MB: usize = 12;
const CP_INFO: usize = 13;
const FONT_IND_A: usize = 22;
const FONT_IND_W: usize = 23;
const FONT_A: usize = 24;
const FONT_W: usize = 25;
const COUNT: usize = 26;

/// The real function behind each hook: what the import table held, or what GetProcAddress found, before it was redirected.
static REAL: [AtomicUsize; COUNT] = [const { AtomicUsize::new(0) }; COUNT];
static SPEED: AtomicBool = AtomicBool::new(false);
static JA: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static ME: AtomicUsize = AtomicUsize::new(0);
static WINDOWS_DIR: OnceLock<String> = OnceLock::new();
static PATCHING: Mutex<()> = Mutex::new(());

fn hooks() -> [(&'static [u8], usize, Group); COUNT] {
    [
        (b"QueryPerformanceCounter", hook_qpc as *const () as usize, Group::Speed),
        (b"GetTickCount", hook_tick as *const () as usize, Group::Speed),
        (b"GetTickCount64", hook_tick64 as *const () as usize, Group::Speed),
        (b"timeGetTime", hook_time as *const () as usize, Group::Speed),
        (b"GetProcAddress", hook_proc_address as *const () as usize, Group::Always),
        (b"LoadLibraryA", hook_load_a as *const () as usize, Group::Always),
        (b"LoadLibraryW", hook_load_w as *const () as usize, Group::Always),
        (b"LoadLibraryExA", hook_load_ex_a as *const () as usize, Group::Always),
        (b"LoadLibraryExW", hook_load_ex_w as *const () as usize, Group::Always),
        (b"GetACP", hook_cp as *const () as usize, Group::Ja),
        (b"GetOEMCP", hook_cp as *const () as usize, Group::Ja),
        (b"MultiByteToWideChar", hook_mb2wc as *const () as usize, Group::Ja),
        (b"WideCharToMultiByte", hook_wc2mb as *const () as usize, Group::Ja),
        (b"GetCPInfo", hook_cp_info as *const () as usize, Group::Ja),
        (b"IsDBCSLeadByte", hook_lead_byte as *const () as usize, Group::Ja),
        (b"GetUserDefaultLCID", hook_lcid as *const () as usize, Group::Ja),
        (b"GetSystemDefaultLCID", hook_lcid as *const () as usize, Group::Ja),
        (b"GetThreadLocale", hook_lcid as *const () as usize, Group::Ja),
        (b"GetUserDefaultLangID", hook_langid as *const () as usize, Group::Ja),
        (b"GetSystemDefaultLangID", hook_langid as *const () as usize, Group::Ja),
        (b"GetUserDefaultUILanguage", hook_langid as *const () as usize, Group::Ja),
        (b"GetSystemDefaultUILanguage", hook_langid as *const () as usize, Group::Ja),
        (b"CreateFontIndirectA", hook_font_ind_a as *const () as usize, Group::Ja),
        (b"CreateFontIndirectW", hook_font_ind_w as *const () as usize, Group::Ja),
        (b"CreateFontA", hook_font_a as *const () as usize, Group::Ja),
        (b"CreateFontW", hook_font_w as *const () as usize, Group::Ja),
    ]
}

/// (index, hook) for a function name, when its group is switched on.
fn hook_for(name: &[u8]) -> Option<(usize, usize)> {
    let on = |g| match g {
        Group::Always => true,
        Group::Speed => SPEED.load(Ordering::Relaxed),
        Group::Ja => JA.load(Ordering::Relaxed),
    };
    hooks().iter().enumerate().find(|(_, (n, _, g))| *n == name && on(*g)).map(|(i, (_, h, _))| (i, *h))
}

fn remember(i: usize, real: usize) {
    let _ = REAL[i].compare_exchange(0, real, Ordering::SeqCst, Ordering::SeqCst);
}

unsafe fn real<T: Copy>(i: usize) -> T {
    unsafe { std::mem::transmute_copy(&REAL[i].load(Ordering::Relaxed)) }
}

// ---------------------------------------------------------------------------------------------------- speed

/// The fast clock: from `real0` on, fake time = `fake0` + real time passed × `speed`.
struct Clock {
    real0: i64,
    fake0: i64,
    speed: i64,
    /// QueryPerformanceCounter at install, its counts per second, and the millisecond clocks at install.
    start: i64,
    freq: i64,
    tick0: u64,
    time0: u32,
}

static CLOCK: Mutex<Option<Clock>> = Mutex::new(None);

fn real_qpc() -> i64 {
    let f = REAL[QPC].load(Ordering::Relaxed);
    let mut v = 0i64;
    if f != 0 {
        unsafe { std::mem::transmute::<usize, Qpc>(f)(&mut v) };
    }
    v
}

fn fake_qpc() -> i64 {
    let now = real_qpc();
    let guard = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(c) => c.fake0 + (now - c.real0) * c.speed,
        None => now,
    }
}

/// Milliseconds of fake time since install.
fn fake_ms() -> (u64, u32) {
    let fake = fake_qpc();
    let guard = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(c) => {
            let ms = ((fake - c.start).max(0) as i128 * 1000 / c.freq.max(1) as i128) as u64;
            (c.tick0.wrapping_add(ms), c.time0.wrapping_add(ms as u32))
        }
        None => (0, 0),
    }
}

unsafe extern "system" fn hook_qpc(out: *mut i64) -> BOOL {
    if out.is_null() {
        return 0;
    }
    unsafe { *out = fake_qpc() };
    1
}

unsafe extern "system" fn hook_tick() -> u32 {
    fake_ms().0 as u32
}

unsafe extern "system" fn hook_tick64() -> u64 {
    fake_ms().0
}

unsafe extern "system" fn hook_time() -> u32 {
    fake_ms().1
}

// ---------------------------------------------------------------------------------------------------- Japanese

/// CP_ACP (0), CP_OEMCP (1) and CP_THREAD_ACP (3) mean Japanese.
fn japanese(cp: u32) -> u32 {
    if matches!(cp, 0 | 1 | 3) { JAPANESE_CP } else { cp }
}

unsafe extern "system" fn hook_cp() -> u32 {
    JAPANESE_CP
}

unsafe extern "system" fn hook_lcid() -> u32 {
    JAPANESE_LCID
}

unsafe extern "system" fn hook_langid() -> u16 {
    JAPANESE_LCID as u16
}

unsafe extern "system" fn hook_lead_byte(b: u8) -> BOOL {
    unsafe { IsDBCSLeadByteEx(JAPANESE_CP, b) }
}

type Mb2Wc = unsafe extern "system" fn(u32, u32, *const u8, i32, *mut u16, i32) -> i32;
unsafe extern "system" fn hook_mb2wc(cp: u32, flags: u32, s: *const u8, n: i32, out: *mut u16, size: i32) -> i32 {
    unsafe { real::<Mb2Wc>(MB2WC)(japanese(cp), flags, s, n, out, size) }
}

type Wc2Mb = unsafe extern "system" fn(u32, u32, *const u16, i32, *mut u8, i32, *const u8, *mut BOOL) -> i32;
unsafe extern "system" fn hook_wc2mb(
    cp: u32,
    flags: u32,
    s: *const u16,
    n: i32,
    out: *mut u8,
    size: i32,
    default: *const u8,
    used: *mut BOOL,
) -> i32 {
    unsafe { real::<Wc2Mb>(WC2MB)(japanese(cp), flags, s, n, out, size, default, used) }
}

type CpInfo = unsafe extern "system" fn(u32, *mut c_void) -> BOOL;
unsafe extern "system" fn hook_cp_info(cp: u32, info: *mut c_void) -> BOOL {
    unsafe { real::<CpInfo>(CP_INFO)(japanese(cp), info) }
}

/// A LOGFONT asking for the default character set asks for Shift-JIS (lfCharSet is byte 23 of LOGFONTA and LOGFONTW):
/// the text drawing calls pick the code page from it.
unsafe fn japanese_font<const N: usize>(lf: *const u8) -> Option<[u8; N]> {
    if lf.is_null() {
        return None;
    }
    let mut copy = unsafe { std::ptr::read_unaligned(lf as *const [u8; N]) };
    if copy[23] == DEFAULT_CHARSET {
        copy[23] = SHIFTJIS_CHARSET;
    }
    Some(copy)
}

type FontInd = unsafe extern "system" fn(*const u8) -> *mut c_void;
unsafe extern "system" fn hook_font_ind_a(lf: *const u8) -> *mut c_void {
    unsafe {
        let copy = japanese_font::<60>(lf);
        real::<FontInd>(FONT_IND_A)(copy.as_ref().map_or(lf, |c| c.as_ptr()))
    }
}
unsafe extern "system" fn hook_font_ind_w(lf: *const u8) -> *mut c_void {
    unsafe {
        let copy = japanese_font::<92>(lf);
        real::<FontInd>(FONT_IND_W)(copy.as_ref().map_or(lf, |c| c.as_ptr()))
    }
}

type Font = unsafe extern "system" fn(
    i32,
    i32,
    i32,
    i32,
    i32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    u32,
    *const c_void,
) -> *mut c_void;
macro_rules! font_hook {
    ($name:ident, $index:expr) => {
        unsafe extern "system" fn $name(
            h: i32,
            w: i32,
            esc: i32,
            orient: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strike: u32,
            charset: u32,
            out_prec: u32,
            clip_prec: u32,
            quality: u32,
            pitch: u32,
            face: *const c_void,
        ) -> *mut c_void {
            let charset = if charset == DEFAULT_CHARSET as u32 { SHIFTJIS_CHARSET as u32 } else { charset };
            unsafe {
                real::<Font>($index)(
                    h, w, esc, orient, weight, italic, underline, strike, charset, out_prec, clip_prec, quality, pitch,
                    face,
                )
            }
        }
    };
}
font_hook!(hook_font_a, FONT_A);
font_hook!(hook_font_w, FONT_W);

/// The code page 932 table (CPTABLEINFO from C_932.NLS) Windows' own conversions use instead of this PC's.
static CP932: AtomicUsize = AtomicUsize::new(0);

type CustomToUnicode = unsafe extern "system" fn(usize, *mut u16, u32, *mut u32, *const u8, u32) -> i32;
type UnicodeToCustom = unsafe extern "system" fn(usize, *mut u8, u32, *mut u32, *const u16, u32) -> i32;
static TO_UNICODE: AtomicUsize = AtomicUsize::new(0);
static FROM_UNICODE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn nt_mb2u(out: *mut u16, max: u32, done: *mut u32, s: *const u8, n: u32) -> i32 {
    unsafe {
        let f = std::mem::transmute::<usize, CustomToUnicode>(TO_UNICODE.load(Ordering::Relaxed));
        f(CP932.load(Ordering::Relaxed), out, max, done, s, n)
    }
}

unsafe extern "system" fn nt_u2mb(out: *mut u8, max: u32, done: *mut u32, s: *const u16, n: u32) -> i32 {
    unsafe {
        let f = std::mem::transmute::<usize, UnicodeToCustom>(FROM_UNICODE.load(Ordering::Relaxed));
        f(CP932.load(Ordering::Relaxed), out, max, done, s, n)
    }
}

/// Bytes the UTF-16 of a Shift-JIS string takes: one character per lead byte + trail byte, or per single byte.
unsafe extern "system" fn nt_mb2u_size(size: *mut u32, s: *const u8, n: u32) -> i32 {
    unsafe {
        let bytes = std::slice::from_raw_parts(s, n as usize);
        let (mut i, mut chars) = (0usize, 0u32);
        while i < bytes.len() {
            i += if IsDBCSLeadByteEx(JAPANESE_CP, bytes[i]) != 0 { 2 } else { 1 };
            chars += 1;
        }
        *size = chars * 2;
    }
    0
}

/// Bytes the Shift-JIS of a UTF-16 string takes: converted a piece at a time into a scratch buffer.
unsafe extern "system" fn nt_u2mb_size(size: *mut u32, s: *const u16, n: u32) -> i32 {
    unsafe {
        let units = std::slice::from_raw_parts(s, n as usize / 2);
        let mut scratch = [0u8; 512];
        let mut total = 0u32;
        for piece in units.chunks(256) {
            let mut done = 0u32;
            nt_u2mb(scratch.as_mut_ptr(), 512, &mut done, piece.as_ptr(), piece.len() as u32 * 2);
            total += done;
        }
        *size = total;
    }
    0
}

/// UNICODE_STRING / ANSI_STRING on 32-bit.
#[repr(C)]
struct Counted<T> {
    len: u16,
    max: u16,
    buf: *mut T,
}

const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;
const STATUS_NO_MEMORY: i32 = 0xC000_0017u32 as i32;
const STATUS_INVALID_PARAMETER_2: i32 = 0xC000_00F0u32 as i32;

/// RtlAnsiStringToUnicodeString with Shift-JIS (what CreateFileA & co. convert file names with). A buffer it makes comes
/// from the process heap, like Windows' own, so RtlFreeUnicodeString frees it.
unsafe extern "system" fn nt_ansi2u(dest: *mut Counted<u16>, src: *const Counted<u8>, alloc: u32) -> i32 {
    unsafe {
        let (src, dest) = (&*src, &mut *dest);
        let mut size = 0u32;
        nt_mb2u_size(&mut size, src.buf, src.len as u32);
        let full = size + 2;
        if full > 0xFFFE {
            return STATUS_INVALID_PARAMETER_2;
        }
        if alloc & 0xFF != 0 {
            dest.buf = HeapAlloc(GetProcessHeap(), 0, full as usize).cast();
            if dest.buf.is_null() {
                return STATUS_NO_MEMORY;
            }
            dest.max = full as u16;
        } else if full > dest.max as u32 {
            return STATUS_BUFFER_OVERFLOW;
        }
        let mut done = 0u32;
        let st = nt_mb2u(dest.buf, size, &mut done, src.buf, src.len as u32);
        dest.len = done as u16;
        *dest.buf.add(done as usize / 2) = 0;
        st
    }
}

/// RtlUnicodeStringToAnsiString with Shift-JIS (file names FindFirstFileA & co. hand back).
unsafe extern "system" fn nt_u2ansi(dest: *mut Counted<u8>, src: *const Counted<u16>, alloc: u32) -> i32 {
    unsafe {
        let (src, dest) = (&*src, &mut *dest);
        let mut size = 0u32;
        nt_u2mb_size(&mut size, src.buf, src.len as u32);
        let full = size + 1;
        if full > 0xFFFF {
            return STATUS_INVALID_PARAMETER_2;
        }
        if alloc & 0xFF != 0 {
            dest.buf = HeapAlloc(GetProcessHeap(), 0, full as usize).cast();
            if dest.buf.is_null() {
                return STATUS_NO_MEMORY;
            }
            dest.max = full as u16;
        } else if full > dest.max as u32 {
            // Windows converts what fits and says so
            let room = dest.max.saturating_sub(1) as u32;
            let mut done = 0u32;
            nt_u2mb(dest.buf, room, &mut done, src.buf, src.len as u32);
            dest.len = done as u16;
            if dest.max > 0 {
                *dest.buf.add(done as usize) = 0;
            }
            return STATUS_BUFFER_OVERFLOW;
        }
        let mut done = 0u32;
        let st = nt_u2mb(dest.buf, size, &mut done, src.buf, src.len as u32);
        dest.len = done as u16;
        *dest.buf.add(done as usize) = 0;
        st
    }
}

/// Overwrites the start of an ntdll function with a jump to `to` (they all begin with a 5-byte hot-patch prologue).
unsafe fn jump(from: usize, to: usize) -> bool {
    unsafe {
        let start = std::slice::from_raw_parts(from as *const u8, 5);
        if from == 0 || start[..2] != [0x8B, 0xFF] {
            return false; // not the expected start: leave the function alone
        }
        let mut code = [0xE9u8, 0, 0, 0, 0];
        code[1..].copy_from_slice(&(to.wrapping_sub(from + 5) as u32).to_le_bytes());
        let mut old = 0;
        if VirtualProtect(from as *const c_void, 5, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), from as *mut u8, 5);
        VirtualProtect(from as *const c_void, 5, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), from as *const c_void, 5);
        true
    }
}

/// Windows' own conversions (ntdll: file names of the A calls, window titles, …) read and write Shift-JIS, as on a
/// Japanese PC. Windows 11 no longer lets a running program swap its code page tables, so ntdll's four ANSI conversion
/// functions (and the two string ones built on them) jump to ones that convert with the 932 table (RtlCustomCPToUnicodeN / RtlUnicodeToCustomCPN).
unsafe fn use_japanese_tables() {
    type InitCp = unsafe extern "system" fn(*mut u16, *mut u8);
    unsafe {
        let nt = |name: &std::ffi::CStr| proc_in("ntdll.dll", name);
        let init = nt(c"RtlInitCodePageTable");
        TO_UNICODE.store(nt(c"RtlCustomCPToUnicodeN"), Ordering::SeqCst);
        FROM_UNICODE.store(nt(c"RtlUnicodeToCustomCPN"), Ordering::SeqCst);
        if init == 0 || TO_UNICODE.load(Ordering::SeqCst) == 0 || FROM_UNICODE.load(Ordering::SeqCst) == 0 {
            return;
        }
        let mut buf = [0u16; 260];
        let n = GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
        let windows = String::from_utf16_lossy(&buf[..n.min(260)]);
        let n = GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
        let system = String::from_utf16_lossy(&buf[..n.min(260)]);
        // a 32-bit program's System32 is SysWOW64, which has no C_932.NLS on 64-bit Windows: Sysnative is the real one
        let Ok(bytes) = std::fs::read(format!("{windows}\\Sysnative\\C_932.NLS"))
            .or_else(|_| std::fs::read(format!("{system}\\C_932.NLS")))
        else {
            return;
        };
        // kept for the whole run (u16s: the table is read as such)
        let table: &mut [u16] = Vec::leak(bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect());
        let info: &mut [u8] = Vec::leak(vec![0u8; 64]); // CPTABLEINFO: 44 bytes on 32-bit
        std::mem::transmute::<usize, InitCp>(init)(table.as_mut_ptr(), info.as_mut_ptr());
        if u16::from_le_bytes([info[0], info[1]]) != JAPANESE_CP as u16 {
            return; // not the layout expected: leave Windows' conversions alone
        }
        CP932.store(info.as_ptr() as usize, Ordering::SeqCst);
        jump(nt(c"RtlMultiByteToUnicodeN"), nt_mb2u as *const () as usize);
        jump(nt(c"RtlUnicodeToMultiByteN"), nt_u2mb as *const () as usize);
        jump(nt(c"RtlMultiByteToUnicodeSize"), nt_mb2u_size as *const () as usize);
        jump(nt(c"RtlUnicodeToMultiByteSize"), nt_u2mb_size as *const () as usize);
        jump(nt(c"RtlAnsiStringToUnicodeString"), nt_ansi2u as *const () as usize);
        jump(nt(c"RtlUnicodeStringToAnsiString"), nt_u2ansi as *const () as usize);
        SetThreadLocale(JAPANESE_LCID);
    }
}

// ---------------------------------------------------------------------------------------------------- redirecting

/// Clock and language functions the game looks up by name get the redirected ones too.
unsafe extern "system" fn hook_proc_address(module: HMODULE, name: *const u8) -> *const c_void {
    let found = unsafe { real::<ProcAddress>(PROC_ADDRESS)(module, name) };
    if found.is_null() || (name as usize) <= 0xFFFF {
        return found; // not found, or asked for by number
    }
    let wanted = unsafe { std::ffi::CStr::from_ptr(name.cast()) }.to_bytes();
    match hook_for(wanted) {
        Some((i, h)) if i != PROC_ADDRESS => {
            remember(i, found as usize);
            h as *const c_void
        }
        _ => found,
    }
}

macro_rules! load_hook {
    ($name:ident, $index:expr, ($($arg:ident: $t:ty),*)) => {
        unsafe extern "system" fn $name($($arg: $t),*) -> HMODULE {
            let m = unsafe { real::<unsafe extern "system" fn($($t),*) -> HMODULE>($index)($($arg),*) };
            if !m.is_null() {
                unsafe { patch_all() };
            }
            m
        }
    };
}
load_hook!(hook_load_a, LOAD_A, (name: *const u8));
load_hook!(hook_load_w, LOAD_W, (name: *const u16));
load_hook!(hook_load_ex_a, LOAD_EX_A, (name: *const u8, file: HANDLE, flags: u32));
load_hook!(hook_load_ex_w, LOAD_EX_W, (name: *const u16, file: HANDLE, flags: u32));

unsafe fn read<T: Copy>(at: usize) -> T {
    unsafe { std::ptr::read_unaligned(at as *const T) }
}

/// Points a module's imports of the hooked functions at the hooks (its import address table).
unsafe fn patch_imports(base: usize) {
    unsafe {
        if read::<u16>(base) != 0x5A4D {
            return;
        }
        let nt = base + read::<u32>(base + 0x3C) as usize;
        if read::<u32>(nt) != 0x4550 {
            return;
        }
        let optional = nt + 24;
        if read::<u16>(optional) != 0x10B {
            return; // not a 32-bit program
        }
        let imports = read::<u32>(optional + 96 + 8) as usize;
        if imports == 0 {
            return;
        }
        let mut desc = base + imports;
        loop {
            let names = read::<u32>(desc) as usize;
            let thunks = read::<u32>(desc + 16) as usize;
            if names == 0 && thunks == 0 {
                break;
            }
            if names != 0 && thunks != 0 {
                let mut i = 0;
                loop {
                    let entry = read::<u32>(base + names + i * 4) as usize;
                    if entry == 0 {
                        break;
                    }
                    if entry & 0x8000_0000 == 0 {
                        let name = std::ffi::CStr::from_ptr((base + entry + 2) as *const _).to_bytes();
                        let slot = (base + thunks + i * 4) as *mut usize;
                        if let Some((index, hook)) = hook_for(name)
                            && *slot != hook
                        {
                            remember(index, *slot);
                            let mut old = 0;
                            if VirtualProtect(slot.cast(), 4, PAGE_READWRITE, &mut old) != 0 {
                                *slot = hook;
                                VirtualProtect(slot.cast(), 4, old, &mut old);
                            }
                        }
                    }
                    i += 1;
                }
            }
            desc += 20;
        }
    }
}

/// The game's own modules: everything loaded but Windows' DLLs and this one.
unsafe fn patch_all() {
    let _guard = PATCHING.lock().unwrap_or_else(|e| e.into_inner());
    let windows = WINDOWS_DIR.get().map_or("", String::as_str);
    unsafe {
        let mut modules = vec![std::ptr::null_mut(); 1024];
        let mut needed = 0u32;
        let size = (modules.len() * size_of::<HMODULE>()) as u32;
        if K32EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), size, &mut needed) == 0 {
            return;
        }
        modules.truncate((needed as usize / size_of::<HMODULE>()).min(modules.len()));
        for m in modules {
            if m as usize == ME.load(Ordering::Relaxed) {
                continue;
            }
            let mut buf = [0u16; 1024];
            let n = GetModuleFileNameW(m, buf.as_mut_ptr(), buf.len() as u32) as usize;
            let path = String::from_utf16_lossy(&buf[..n.min(buf.len())]).to_lowercase();
            if windows.is_empty() || !path.starts_with(windows) {
                patch_imports(m as usize);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe fn proc_in(module: &str, name: &std::ffi::CStr) -> usize {
    unsafe {
        let m = GetModuleHandleW(wide(module).as_ptr());
        if m.is_null() {
            return 0;
        }
        GetProcAddress(m, name.as_ptr().cast()).map_or(0, |f| f as usize)
    }
}

unsafe fn install() {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let wanted = std::env::var("GAMETL_HOOKS").unwrap_or_else(|_| "speed".to_string());
    let wanted: Vec<&str> = wanted.split(',').map(str::trim).collect();
    unsafe {
        let mut buf = [0u16; 260];
        let n = GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
        let mut dir = String::from_utf16_lossy(&buf[..n.min(260)]).to_lowercase();
        if !dir.is_empty() && !dir.ends_with('\\') {
            dir.push('\\');
        }
        let _ = WINDOWS_DIR.set(dir);
        REAL[QPC].store(proc_in("kernel32.dll", c"QueryPerformanceCounter"), Ordering::SeqCst);
        REAL[PROC_ADDRESS].store(proc_in("kernel32.dll", c"GetProcAddress"), Ordering::SeqCst);
        if REAL[QPC].load(Ordering::SeqCst) == 0 || REAL[PROC_ADDRESS].load(Ordering::SeqCst) == 0 {
            return;
        }
        if wanted.contains(&"ja") {
            JA.store(true, Ordering::SeqCst);
            use_japanese_tables();
        }
        if wanted.contains(&"speed") {
            let tick64 = proc_in("kernel32.dll", c"GetTickCount64");
            let tick0 = if tick64 != 0 { std::mem::transmute::<usize, Tick64>(tick64)() } else { 0 };
            let time = proc_in("winmm.dll", c"timeGetTime");
            let time0 = if time != 0 { std::mem::transmute::<usize, Tick>(time)() } else { tick0 as u32 };
            let mut freq = 0i64;
            QueryPerformanceFrequency(&mut freq);
            let now = real_qpc();
            *CLOCK.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(Clock { real0: now, fake0: now, speed: 1, start: now, freq, tick0, time0 });
            SPEED.store(true, Ordering::SeqCst);
            std::thread::spawn(watch_keys);
        }
        patch_all();
    }
}

fn set_speed(speed: i64) {
    let now = real_qpc();
    let mut guard = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(c) = guard.as_mut() {
        c.fake0 += (now - c.real0) * c.speed;
        c.real0 = now;
        c.speed = speed;
    }
}

fn speed() -> i64 {
    CLOCK.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(1, |c| c.speed)
}

/// The game's window title with the speed after it (nothing at ×1).
unsafe fn show(window: windows_sys::Win32::Foundation::HWND, speed: i64) {
    unsafe {
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(window, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        let base = title.split(TITLE_MARK).next().unwrap_or("").to_string();
        let new = if speed > 1 { format!("{base}{TITLE_MARK}{speed}]") } else { base };
        if new != title {
            SetWindowTextW(window, wide(&new).as_ptr());
        }
    }
}

/// F6 while the game is in front: the next speed. The game rewrites its own title (WOLF's F8 info), so the speed is
/// put back into it twice a second.
fn watch_keys() {
    let me = unsafe { GetCurrentProcessId() };
    let mut was_down = false;
    let mut window: windows_sys::Win32::Foundation::HWND = std::ptr::null_mut();
    let mut round = 0u32;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(25));
        round = round.wrapping_add(1);
        unsafe {
            let front = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(front, &mut pid);
            if pid == me {
                window = front;
            }
            let down = pid == me && (GetAsyncKeyState(VK_F6 as i32) as u16 & 0x8000) != 0;
            if down && !was_down {
                let next = speed() % MAX_SPEED + 1;
                set_speed(next);
                show(front, next);
            } else if round.is_multiple_of(20) && !window.is_null() && speed() > 1 {
                show(window, speed());
            }
            was_down = down;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, _reserved: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        ME.store(module as usize, Ordering::SeqCst);
        unsafe { install() };
    }
    1
}
