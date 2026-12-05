//! Non-secret application settings. Kept as plain JSON in the config
//! directory so the theme can be loaded before the vault is unlocked.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use gpui_kit::component::ThemeMode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub theme: ThemeMode,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
        }
    }
}

impl Settings {
    pub fn path() -> Result<PathBuf> {
        let dirs = directories::ProjectDirs::from("dev", "termicrab", "termicrab")
            .context("could not resolve a config directory for this OS")?;
        Ok(dirs.config_dir().join("settings.json"))
    }

    /// Read settings from disk. A missing or unreadable file is not an error:
    /// the defaults (dark theme) apply on first run.
    pub fn load() -> Self {
        Self::path()
            .map(Self::load_from)
            .unwrap_or_default()
    }

    pub fn load_from(path: impl AsRef<Path>) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(Self::path()?)
    }

    pub fn save_to(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        fs::write(path, text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "termicrab-settings-{name}-{}.json",
            std::process::id()
        ))
    }

    #[tokio::test]
    async fn theme_change_applies_the_saved_mode() {
        let cx = gpui_kit::gpui::TestAppContext::single();
        cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::component::Theme::change(
                gpui_kit::component::ThemeMode::Dark,
                None,
                cx,
            );
            let theme = gpui_kit::component::ActiveTheme::theme(cx);
            assert!(theme.mode.is_dark());
            assert!(
                theme.background.l < 0.1,
                "dark theme background should be near-black, got {:?}",
                theme.background
            );
            assert!(
                theme.foreground.l > 0.9,
                "dark theme foreground should be near-white, got {:?}",
                theme.foreground
            );
        });
    }

    #[test]
    fn settings_round_trip() {
        let path = temp_path("round-trip");
        let settings = Settings {
            theme: ThemeMode::Light,
        };
        settings.save_to(&path).expect("save settings");
        assert_eq!(Settings::load_from(&path), settings);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn missing_or_corrupt_file_falls_back_to_dark() {
        let missing = temp_path("missing");
        let _ = fs::remove_file(&missing);
        assert_eq!(Settings::load_from(&missing).theme, ThemeMode::Dark);

        let corrupt = temp_path("corrupt");
        fs::write(&corrupt, "{not json").expect("write corrupt settings");
        assert_eq!(Settings::load_from(&corrupt).theme, ThemeMode::Dark);
        let _ = fs::remove_file(corrupt);
    }
}
