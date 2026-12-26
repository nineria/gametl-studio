//! GameTL's look (2026-12-09, a Mac app after Apple's Human Interface Guidelines): flat neutral surfaces, a game
//! list in a sidebar, small rounded-rectangle buttons and one blue main action. White on the blue is above 4.5:1.
//!
//! The colours are written into gpui_component's theme, so every `cx.theme()` user and every built-in widget (inputs,
//! scrollbars) follows the chosen appearance without colours of its own.
use gpui::{Animation, App, Hsla, rgb};
use gpui_component::Theme;
use std::time::Duration;

fn hex(c: u32) -> Hsla {
    rgb(c).into()
}

fn alpha(c: u32, a: f32) -> Hsla {
    let mut h = hex(c);
    h.a = a;
    h
}

/// Puts GameTL's colours into the current theme (after `Theme::change`, which loads the library's defaults).
pub fn paint(cx: &mut App) {
    let theme = Theme::global_mut(cx);
    let dark = theme.mode.is_dark();
    // The rem: text_sm is then 12pt and text_xs 10.5pt, near the Mac's 13pt body and above its 10pt minimum.
    theme.font_size = gpui::px(14.);
    theme.radius = gpui::px(6.);
    theme.radius_lg = gpui::px(10.);
    let c = &mut theme.colors;
    let blue = 0x0A6CDB;
    // ink: what the see-through fills are made of; the rest are surfaces and signal colours
    let (ink, bg, fg, grey, side, card, pop) = if dark {
        let white = 0xFFFFFF;
        (
            white,
            0x1E1E1E,
            0xF2F2F2,
            0xA1A1A6,
            0x28282A,
            alpha(white, 0.05),
            0x2C2C2E,
        )
    } else {
        let white = 0xFFFFFF;
        (
            0x000000,
            0xF5F5F7,
            0x1D1D1F,
            0x636366,
            0xE9E9EB,
            hex(white),
            white,
        )
    };
    c.background = hex(bg);
    c.foreground = hex(fg);
    c.muted = card;
    c.muted_foreground = hex(grey);
    c.border = alpha(ink, 0.10);
    c.input = alpha(ink, 0.15);
    c.ring = hex(blue);
    c.secondary = alpha(ink, 0.08); // ordinary buttons
    c.secondary_hover = alpha(ink, 0.13);
    c.secondary_active = alpha(ink, 0.20);
    c.secondary_foreground = hex(fg);
    c.primary = hex(blue); // the one main button
    c.primary_hover = hex(0x0960C4);
    c.primary_active = hex(0x0854AD);
    c.primary_foreground = hex(0xFFFFFF);
    c.accent = hex(blue); // what is chosen in a list
    c.accent_foreground = hex(0xFFFFFF);
    c.sidebar = hex(side);
    c.sidebar_foreground = hex(fg);
    c.sidebar_border = alpha(ink, 0.10);
    c.sidebar_accent = alpha(ink, 0.08);
    c.sidebar_accent_foreground = hex(fg);
    c.popover = hex(pop);
    c.popover_foreground = hex(fg);
    c.overlay = alpha(0x000000, if dark { 0.5 } else { 0.25 });
    c.danger = hex(if dark { 0xFF8A80 } else { 0xC4221A });
    c.warning = hex(if dark { 0xFFB340 } else { 0x8F5200 });
    c.success = hex(if dark { 0x30D158 } else { 0x1B7A34 });
    c.link = hex(if dark { 0x4DA2FF } else { 0x0060C0 });
    c.selection = alpha(blue, if dark { 0.45 } else { 0.25 });
    c.caret = hex(fg);
    c.scrollbar = alpha(ink, 0.0);
    c.scrollbar_thumb = alpha(ink, 0.20);
    c.scrollbar_thumb_hover = alpha(ink, 0.35);
    c.list_hover = alpha(ink, 0.05);
    c.list_active = alpha(blue, if dark { 0.35 } else { 0.18 });
}

/// What is behind a picture on the Pictures page: dark, grey, white, or a green or blue screen, to see lettering on a clear background.
pub const STAGES: [&str; 5] = ["Dark", "Grey", "White", "Green", "Blue"];
static STAGE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn stage() -> Hsla {
    // green and blue are the film screens' chroma colours
    hex([0x05070F, 0x8A8A8E, 0xFFFFFF, 0x00B140, 0x0047BB][chosen_stage()])
}

pub fn chosen_stage() -> usize {
    STAGE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_stage(n: usize) {
    STAGE.store(n, std::sync::atomic::Ordering::Relaxed);
}

/// A see-through fill for small controls drawn over pictures.
pub fn glass(cx: &App) -> Hsla {
    let mut c = hex(0x000000);
    c.a = if Theme::global(cx).mode.is_dark() {
        0.45
    } else {
        0.25
    };
    c
}

/// A dialog or message coming into view, as on the Mac: a spring that settles without bouncing. Switching pages,
/// lines or pictures and opening a menu are instant. With the system's Reduce Motion on, nothing moves.
pub fn appear() -> Animation {
    let still = reduce_motion();
    Animation::new(Duration::from_millis(280))
        .with_easing(move |t| if still { 1. } else { spring(t) })
}

/// A critically damped spring from 0 to 1.
fn spring(t: f32) -> f32 {
    let settle = |t: f32| 1. - (1. + 8. * t) * (-8. * t).exp();
    (settle(t) / settle(1.)).min(1.)
}

/// The system setting, read once.
fn reduce_motion() -> bool {
    static STILL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STILL.get_or_init(system_reduce_motion)
}

#[cfg(not(windows))]
fn system_reduce_motion() -> bool {
    std::process::Command::new("defaults")
        .args(["read", "com.apple.universalaccess", "reduceMotion"])
        .output()
        .is_ok_and(|o| o.stdout.starts_with(b"1"))
}

#[cfg(windows)]
fn system_reduce_motion() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, out: *mut i32, flags: u32) -> i32;
    }
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let mut animate = 1;
    // SAFETY: this action writes one BOOL into `animate`.
    let read = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut animate, 0) };
    read != 0 && animate == 0
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_spring_goes_from_nothing_to_all_without_overshooting() {
        let steps: Vec<f32> = (0..=20).map(|i| super::spring(i as f32 / 20.)).collect();
        assert_eq!((steps[0], steps[20]), (0., 1.));
        assert!(steps.windows(2).all(|w| w[0] <= w[1]));
    }
}
