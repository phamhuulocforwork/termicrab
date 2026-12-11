//! Application assets: Zed-style file icons plus gpui-kit's default bundle.

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use gpui_kit::assets::AllAssets;
use gpui_kit::gpui::{AssetSource, Image, ImageFormat, Result, SharedString};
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

/// Brand mark for empty workspace state (rounded PNG from packaging).
pub fn splash_logo() -> Arc<Image> {
    static LOGO: OnceLock<Arc<Image>> = OnceLock::new();
    Arc::clone(LOGO.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../packaging/termicrab-256.png").to_vec(),
        ))
    }))
}