//! The icons the window draws (Lucide, ISC licence: `assets/icons/LICENSE`), built into the program so the packaged
//! app needs no asset folder. `crate::icon("settings")` draws `icons/settings.svg`.
use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*]
    };
}

static ICONS: &[(&str, &[u8])] = icons![
    "activity",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "circle-check",
    "download",
    "ellipsis",
    "file-text",
    "folder-open",
    "gamepad-2",
    "house",
    "image",
    "info",
    "languages",
    "layout-grid",
    "list-checks",
    "pause",
    "play",
    "plus",
    "refresh-cw",
    "rotate-ccw",
    "scan-text",
    "search",
    "settings",
    "square",
    "square-check",
    "square-stop",
    "tag",
    "upload",
    "wand-sparkles",
    "x",
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| (*name).into())
            .collect())
    }
}
