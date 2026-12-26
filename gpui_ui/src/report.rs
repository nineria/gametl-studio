use anyhow::Result;
#[cfg(windows)]
use anyhow::{Context, ensure};
use base64::Engine as _;
use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Capture the reporting window before opening the note form.
pub fn snapshot(window: &Window) -> Result<String> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .as_raw();
    let bytes = capture(handle)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

// shortcut: no screenshot on a Mac (needs the Screen Recording permission); add it if F12 notes need pictures.
#[cfg(not(windows))]
fn capture(_: RawWindowHandle) -> Result<Vec<u8>> {
    anyhow::bail!("not available on a Mac yet")
}

#[cfg(windows)]
fn capture(handle: RawWindowHandle) -> Result<Vec<u8>> {
    use windows_sys::Win32::{
        Foundation::RECT, Graphics::Gdi::*, Storage::Xps::PrintWindow,
        UI::WindowsAndMessaging::GetClientRect,
    };
    let RawWindowHandle::Win32(raw) = handle else {
        anyhow::bail!("Window unavailable")
    };
    let hwnd = raw.hwnd.get() as *mut _;
    let (width, height, mut pixels) = unsafe {
        let mut rect = RECT::default();
        ensure!(
            GetClientRect(hwnd, &mut rect) != 0,
            "Window size unavailable"
        );
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        ensure!(w > 0 && h > 0, "Window has no visible area");
        let len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
            .context("Image too large")?;
        let mut pixels = vec![0u8; len];
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h; // top-down BGRA
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        ensure!(!dc.is_null(), "Could not allocate a drawing context");
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        let mut ok = false;
        if !bitmap.is_null() {
            let previous = SelectObject(dc, bitmap);
            // Client area only, including DirectComposition content when supported by Windows.
            ok = PrintWindow(hwnd, dc, 1 | 2) != 0 && !bits.is_null();
            GdiFlush();
            if ok {
                std::ptr::copy_nonoverlapping(bits.cast::<u8>(), pixels.as_mut_ptr(), len);
            }
            SelectObject(dc, previous);
            DeleteObject(bitmap);
        }
        DeleteDC(dc);
        ensure!(ok, "Windows could not capture this window");
        (w as u32, h as u32, pixels)
    };
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(bytes)
}

/// A finished task while GameTL is behind other windows: its taskbar button flashes until the window is chosen.
pub fn ask_attention(window: &Window) {
    // test windows have no platform window to flash
    if cfg!(test) || window.is_window_active() {
        return;
    }
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    flash(handle.as_raw());
}

#[cfg(not(windows))]
fn flash(_: RawWindowHandle) {}

#[cfg(windows)]
fn flash(handle: RawWindowHandle) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FLASHW_ALL, FLASHW_TIMERNOFG, FLASHWINFO, FlashWindowEx,
    };
    let RawWindowHandle::Win32(raw) = handle else {
        return;
    };
    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd: raw.hwnd.get() as *mut _,
        dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
        uCount: 0,
        dwTimeout: 0,
    };
    unsafe { FlashWindowEx(&info) };
}
