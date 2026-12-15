//! Application assets: Zed-style file icons plus gpui-kit's default bundle.

use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::assets::AllAssets;
use gpui_kit::gpui::{AssetSource, Result, SharedString};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "assets/file_icons/"]
#[prefix = "file_icons/"]
struct FileIconEmbed;

/// Resolves `file_icons/*` from the embedded Zed SVG set; everything else from
/// [`AllAssets`].
pub struct TermicrabAssets;

impl AssetSource for TermicrabAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(file) = FileIconEmbed::get(path) {
            return Ok(Some(Cow::Owned(file.data.into_owned())));
        }
        if path.starts_with("file_icons/") {
            let key = path.trim_start_matches("file_icons/");
            if let Some(file) = FileIconEmbed::get(key) {
                return Ok(Some(Cow::Owned(file.data.into_owned())));
            }
        }
        AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = AllAssets.list(path)?;
        if path.is_empty() || path == "file_icons" || path == "file_icons/" {
            for entry in FileIconEmbed::iter() {
                paths.push(SharedString::from(format!("file_icons/{entry}")));
            }
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Window/taskbar icon (X11 and some compositors). PNG is baked in at build time.
pub fn window_icon() -> Option<Arc<image::RgbaImage>> {
    const BYTES: &[u8] = include_bytes!("../packaging/termicrab-128.png");
    let decoded = image::load_from_memory(BYTES).ok()?.into_rgba8();
    Some(Arc::new(decoded))
}

/// Horizontal brand logo for the empty workspace state; the wordmark
/// follows the theme's text color.
pub fn splash_logo() -> &'static str {
    include_str!("../assets/brand/horizontal_logo.svg")
}
