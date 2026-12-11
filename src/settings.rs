//! Non-secret application settings. Kept as plain JSON in the config
//! directory so the theme can be loaded before the vault is unlocked.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use gpui_kit::gpui::FontWeight;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Built-in colour themes. Persisted as a snake_case key (`"nord"`,
/// `"catppuccin_mocha"`, ...); any unknown value, including the pre-ThemeId
/// `"dark"` / `"light"`, reads back as [`ThemeId::Nord`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ThemeId {
    #[default]
    Nord,
    Dracula,
    GruvboxDark,
    SolarizedDark,
    CatppuccinMocha,
    CatppuccinFrappe,
    CatppuccinMacchiato,
    CatppuccinLatte,
    TokyoNight,
    OneDark,
}

impl ThemeId {
    pub const ALL: [ThemeId; 10] = [
        ThemeId::Nord,
        ThemeId::Dracula,
        ThemeId::GruvboxDark,
        ThemeId::SolarizedDark,
        ThemeId::CatppuccinMocha,
        ThemeId::CatppuccinFrappe,
        ThemeId::CatppuccinMacchiato,
        ThemeId::CatppuccinLatte,
        ThemeId::TokyoNight,
        ThemeId::OneDark,
    ];

    /// Stable key written to `settings.json`.
    pub fn key(self) -> &'static str {
        match self {
            ThemeId::Nord => "nord",
            ThemeId::Dracula => "dracula",
            ThemeId::GruvboxDark => "gruvbox_dark",
            ThemeId::SolarizedDark => "solarized_dark",
            ThemeId::CatppuccinMocha => "catppuccin_mocha",
            ThemeId::CatppuccinFrappe => "catppuccin_frappe",
            ThemeId::CatppuccinMacchiato => "catppuccin_macchiato",
            ThemeId::CatppuccinLatte => "catppuccin_latte",
            ThemeId::TokyoNight => "tokyo_night",
            ThemeId::OneDark => "one_dark",
        }
    }

    /// Human-readable name, also the registered gpui-kit theme name.
    pub fn label(self) -> &'static str {
        match self {
            ThemeId::Nord => "Nord",
            ThemeId::Dracula => "Dracula",
            ThemeId::GruvboxDark => "Gruvbox Dark",
            ThemeId::SolarizedDark => "Solarized Dark",
            ThemeId::CatppuccinMocha => "Catppuccin Mocha",
            ThemeId::CatppuccinFrappe => "Catppuccin Frappé",
            ThemeId::CatppuccinMacchiato => "Catppuccin Macchiato",
            ThemeId::CatppuccinLatte => "Catppuccin Latte",
            ThemeId::TokyoNight => "Tokyo Night",
            ThemeId::OneDark => "One Dark",
        }
    }

    /// Parse a stored key; unknown keys fall back to the default theme.
    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|id| id.key() == key)
            .unwrap_or_default()
    }

    /// Whether this is the app light theme (all other built-ins are dark).
    pub fn is_light(self) -> bool {
        matches!(self, Self::CatppuccinLatte)
    }
}

impl Serialize for ThemeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.key())
    }
}

impl<'de> Deserialize<'de> for ThemeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Tolerate any JSON shape (old files stored a different enum).
        Ok(match serde_json::Value::deserialize(deserializer)? {
            serde_json::Value::String(key) => Self::from_key(&key),
            _ => Self::default(),
        })
    }
}

/// UI / terminal font weight stored in `settings.json`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FontWeightSetting {
    #[default]
    Normal,
    Medium,
    Semibold,
    Bold,
}

impl FontWeightSetting {
    pub const ALL: [Self; 4] = [
        Self::Normal,
        Self::Medium,
        Self::Semibold,
        Self::Bold,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Medium => "Medium",
            Self::Semibold => "Semibold",
            Self::Bold => "Bold",
        }
    }

    pub fn to_gpui(self) -> FontWeight {
        match self {
            Self::Normal => FontWeight::NORMAL,
            Self::Medium => FontWeight::MEDIUM,
            Self::Semibold => FontWeight::SEMIBOLD,
            Self::Bold => FontWeight::BOLD,
        }
    }
}

pub const DEFAULT_UI_FONT_SIZE: f32 = 14.0;
pub const DEFAULT_TERMINAL_FONT_SIZE: f32 = 13.0;
pub const DEFAULT_UI_FONT_FAMILY: &str = "";
pub const DEFAULT_TERMINAL_FONT_FAMILY: &str = "FiraCode Nerd Font Mono";
pub const DEFAULT_COMMAND_PALETTE_SHORTCUT: &str = "ctrl-k";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeId,
    /// Dark theme restored by the header light/dark toggle.
    pub dark_theme: ThemeId,
    pub ui_font_size: f32,
    pub ui_font_weight: FontWeightSetting,
    pub ui_font_family: String,
    pub terminal_font_size: f32,
    pub terminal_font_weight: FontWeightSetting,
    pub terminal_font_family: String,
    pub command_palette_shortcut: String,
    /// When a palette action id is missing, it is treated as enabled.
    pub palette_actions_enabled: HashMap<String, bool>,
}

impl Settings {
    pub fn palette_action_enabled(&self, id: &str) -> bool {
        self.palette_actions_enabled
            .get(id)
            .copied()
            .unwrap_or(true)
    }

    pub fn normalized_palette_shortcut(&self) -> String {
        let raw = self.command_palette_shortcut.trim();
        if raw.is_empty() {
            DEFAULT_COMMAND_PALETTE_SHORTCUT.to_string()
        } else {
            raw.to_string()
        }
    }

    pub fn terminal_font_family(&self) -> &str {
        if self.terminal_font_family.trim().is_empty() {
            DEFAULT_TERMINAL_FONT_FAMILY
        } else {
            self.terminal_font_family.trim()
        }
    }

    pub fn terminal_font_size_px(&self) -> f32 {
        if self.terminal_font_size > 0.0 {
            self.terminal_font_size
        } else {
            DEFAULT_TERMINAL_FONT_SIZE
        }
    }

    pub fn ui_font_family(&self) -> Option<&str> {
        let family = self.ui_font_family.trim();
        if family.is_empty() {
            None
        } else {
            Some(family)
        }
    }

    pub fn ui_font_size_px(&self) -> f32 {
        if self.ui_font_size > 0.0 {
            self.ui_font_size
        } else {
            DEFAULT_UI_FONT_SIZE
        }
    }

    pub fn path() -> Result<PathBuf> {
        let dirs = directories::ProjectDirs::from("dev", "termicrab", "termicrab")
            .context("could not resolve a config directory for this OS")?;
        Ok(dirs.config_dir().join("settings.json"))
    }

    /// Read settings from disk. A missing or unreadable file is not an error:
    /// the defaults (Nord theme) apply on first run.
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

    #[test]
    fn settings_round_trip() {
        let path = temp_path("round-trip");
        let mut settings = Settings {
            theme: ThemeId::CatppuccinLatte,
            dark_theme: ThemeId::Nord,
            ..Default::default()
        };
        settings.ui_font_size = 15.0;
        settings.terminal_font_family = "JetBrains Mono".into();
        settings.command_palette_shortcut = "ctrl-shift-p".into();
        settings
            .palette_actions_enabled
            .insert("run-macro".into(), false);
        settings.save_to(&path).expect("save settings");
        assert_eq!(Settings::load_from(&path), settings);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn palette_action_enabled_defaults_to_true() {
        let settings = Settings::default();
        assert!(settings.palette_action_enabled("run-macro"));
    }

    #[test]
    fn every_theme_key_round_trips() {
        for id in ThemeId::ALL {
            assert_eq!(ThemeId::from_key(id.key()), id);
            let json = serde_json::to_string(&Settings {
                theme: id,
                ..Default::default()
            })
            .unwrap();
            assert_eq!(serde_json::from_str::<Settings>(&json).unwrap().theme, id);
        }
    }

    #[test]
    fn missing_or_corrupt_file_falls_back_to_nord() {
        let missing = temp_path("missing");
        let _ = fs::remove_file(&missing);
        assert_eq!(Settings::load_from(&missing).theme, ThemeId::Nord);

        let corrupt = temp_path("corrupt");
        fs::write(&corrupt, "{not json").expect("write corrupt settings");
        assert_eq!(Settings::load_from(&corrupt).theme, ThemeId::Nord);
        let _ = fs::remove_file(corrupt);
    }

    #[test]
    fn old_or_missing_theme_field_reads_as_nord() {
        for json in [
            r#"{"theme":"dark"}"#,
            r#"{"theme":"light"}"#,
            r#"{"theme":"no_such_theme"}"#,
            r#"{"theme":42}"#,
            r#"{}"#,
        ] {
            let settings: Settings = serde_json::from_str(json).expect(json);
            assert_eq!(settings.theme, ThemeId::Nord, "{json}");
        }
    }
}
