//! File-type detection for the SFTP tree and preview window: which bundled
//! Lucide icon a name gets, how it is tinted, and whether the text viewer can
//! show it.

use std::collections::HashMap;
use std::sync::LazyLock;

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{Hsla, SharedString, rgb, svg, px};

use crate::editor::document::MAX_MEMORY;

#[path = "zed_icon_data.rs"]
mod zed_icon_data;

/// Cap for files whose extension is unknown: they might be binary, so they are
/// never handed to the text viewer above this size and cannot be pulled over
/// SFTP line by line.
pub const MAX_TEXT_PREVIEW: u64 = 8 * 1024 * 1024;

/// Coarse categories: enough to pick an icon and a preview strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Folder,
    Text,
    Code,
    Data,
    Config,
    Spreadsheet,
    Image,
    Video,
    Audio,
    Pdf,
    Archive,
    Binary,
    Unknown,
}

/// Names that carry no useful extension.
const NAMES: &[(&str, FileKind)] = &[
    ("dockerfile", FileKind::Code),
    ("makefile", FileKind::Code),
    ("justfile", FileKind::Code),
    ("cmakelists.txt", FileKind::Code),
    ("cargo.toml", FileKind::Config),
    ("cargo.lock", FileKind::Config),
    ("package.json", FileKind::Data),
    ("package-lock.json", FileKind::Data),
    (".gitignore", FileKind::Config),
    (".gitattributes", FileKind::Config),
    (".gitmodules", FileKind::Config),
    (".env", FileKind::Config),
    (".bashrc", FileKind::Code),
    (".zshrc", FileKind::Code),
    (".profile", FileKind::Code),
    ("license", FileKind::Text),
    ("license.md", FileKind::Text),
    ("readme", FileKind::Text),
    ("readme.md", FileKind::Text),
];

const CODE: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "c", "h", "cc", "cpp",
    "hpp", "cs", "rb", "php", "swift", "kt", "kts", "lua", "pl", "scala", "ex", "exs", "erl",
    "hs", "clj", "dart", "zig", "nim", "vue", "svelte", "sql",
];

const SHELL: &[&str] = &["sh", "bash", "zsh", "fish", "ksh", "ps1", "bat", "cmd"];

const DATA: &[&str] = &["json", "jsonc", "ndjson", "xml", "yaml", "yml", "toml"];

const CONFIG: &[&str] = &["ini", "conf", "cfg", "env", "properties", "service", "desktop"];

const SPREADSHEET: &[&str] = &["csv", "tsv", "xls", "xlsx", "ods"];

const TEXT: &[&str] = &["txt", "md", "markdown", "log", "rst", "adoc", "org"];

const IMAGE: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "tiff", "tif", "ico", "avif", "heic",
];

const VIDEO: &[&str] = &[
    "mp4", "mkv", "mov", "avi", "webm", "m4v", "wmv", "flv", "mpg", "mpeg", "ts",
];

const AUDIO: &[&str] = &[
    "mp3", "wav", "flac", "ogg", "opus", "m4a", "aac", "wma", "wv", "mka", "mid", "midi",
];

const ARCHIVE: &[&str] = &[
    "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "zst", "lz", "lzma", "jar", "war",
];

const BINARY: &[&str] = &[
    "so", "dll", "dylib", "exe", "bin", "o", "a", "lib", "class", "pyc", "wasm", "deb", "rpm",
    "appimage", "iso", "img", "dat", "db", "sqlite", "sqlite3",
];

/// Category of a name. Directories win over any extension.
pub fn file_kind(name: &str, is_dir: bool) -> FileKind {
    if is_dir {
        return FileKind::Folder;
    }
    let lower = name.to_ascii_lowercase();
    if let Some((_, kind)) = NAMES.iter().find(|(known, _)| *known == lower) {
        return *kind;
    }
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return FileKind::Unknown;
    };
    kind_for_ext(ext)
}

fn kind_for_ext(ext: &str) -> FileKind {
    if CODE.contains(&ext) || SHELL.contains(&ext) {
        FileKind::Code
    } else if DATA.contains(&ext) {
        FileKind::Data
    } else if CONFIG.contains(&ext) {
        FileKind::Config
    } else if SPREADSHEET.contains(&ext) {
        FileKind::Spreadsheet
    } else if TEXT.contains(&ext) {
        FileKind::Text
    } else if IMAGE.contains(&ext) {
        FileKind::Image
    } else if VIDEO.contains(&ext) {
        FileKind::Video
    } else if AUDIO.contains(&ext) {
        FileKind::Audio
    } else if ext == "pdf" {
        FileKind::Pdf
    } else if ARCHIVE.contains(&ext) {
        FileKind::Archive
    } else if BINARY.contains(&ext) {
        FileKind::Binary
    } else {
        FileKind::Unknown
    }
}

static SUFFIX_KEYS: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for (icon_key, suffixes) in zed_icon_data::FILE_SUFFIXES_BY_ICON_KEY {
        for suffix in *suffixes {
            map.insert(suffix.to_ascii_lowercase(), *icon_key);
        }
    }
    for (icon_key, stems) in zed_icon_data::FILE_STEMS_BY_ICON_KEY {
        for stem in *stems {
            map.insert(stem.to_ascii_lowercase(), *icon_key);
        }
    }
    map
});

static TYPE_PATHS: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| zed_icon_data::FILE_ICONS.iter().copied().collect());

fn path_for_type(typ: &str) -> &'static str {
    TYPE_PATHS
        .get(typ)
        .copied()
        .unwrap_or("file_icons/file.svg")
}

fn zed_icon_key_for_name(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if let Some(typ) = SUFFIX_KEYS.get(&lower) {
        return typ;
    }
    let mut slice = lower.as_str();
    let mut first_prefix = None;
    while let Some((prefix, suffix)) = slice.split_once('.') {
        first_prefix.get_or_insert(prefix);
        if let Some(typ) = SUFFIX_KEYS.get(suffix) {
            return typ;
        }
        slice = suffix;
    }
    if let Some(prefix) = first_prefix.and_then(|p| SUFFIX_KEYS.get(p)) {
        return prefix;
    }
    if let Some((_, ext)) = lower.rsplit_once('.') {
        if let Some(typ) = SUFFIX_KEYS.get(ext) {
            return typ;
        }
    }
    "default"
}

/// Asset path for the Zed file-icon set (see [`file_icon`]).
pub fn icon_path(name: &str, is_dir: bool, expanded: bool) -> SharedString {
    if is_dir {
        SharedString::from(if expanded {
            zed_icon_data::FOLDER_EXPANDED
        } else {
            zed_icon_data::FOLDER_COLLAPSED
        })
    } else {
        SharedString::from(path_for_type(zed_icon_key_for_name(name)))
    }
}

pub fn file_icon(path: SharedString, tint: Hsla) -> impl IntoElement {
    svg()
        .path(path)
        .size(px(16.))
        .flex_shrink_0()
        .text_color(tint)
}

/// Icon tint: folders follow the theme foreground, media and archives get a hue so
/// they read at a glance, plain text stays muted.
pub fn icon_color(kind: FileKind, foreground: Hsla, muted: Hsla) -> Hsla {
    match kind {
        FileKind::Folder => foreground,
        FileKind::Image => tint(0x22c55e),
        FileKind::Video => tint(0xa855f7),
        FileKind::Audio => tint(0xec4899),
        FileKind::Pdf => tint(0xef4444),
        FileKind::Archive => tint(0xf59e0b),
        FileKind::Code => tint(0x3b82f6),
        FileKind::Data | FileKind::Config | FileKind::Spreadsheet => tint(0x14b8a6),
        FileKind::Binary => tint(0x94a3b8),
        FileKind::Text | FileKind::Unknown => muted,
    }
}

fn tint(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Whether the text viewer can show this file. Known text-like categories are
/// bound by the viewer's own memory ceiling ([`MAX_MEMORY`]: it loads in 1 MB
/// ranges and keeps only the tail of larger files); unknown extensions keep the
/// small [`MAX_TEXT_PREVIEW`] cap.
pub fn is_text_previewable(name: &str, len: u64) -> bool {
    let kind = file_kind(name, false);
    let limit = match kind {
        FileKind::Text
        | FileKind::Code
        | FileKind::Data
        | FileKind::Config
        | FileKind::Spreadsheet => MAX_MEMORY,
        FileKind::Unknown => MAX_TEXT_PREVIEW,
        _ => return false,
    };
    len <= limit
}

/// Whether a name looks like a log file: a `.log` segment anywhere in the
/// name (`app.log`, `auth.log.1`, `auth.log.gz`) or one of the extensionless
/// names classic loggers write, rotated or not (`syslog`, `syslog.1`).
pub fn is_log_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let mut segments = lower.split('.');
    let stem = segments.next().unwrap_or("");
    if segments.any(|segment| segment == "log") {
        return true;
    }
    matches!(
        stem,
        "log"
            | "syslog"
            | "messages"
            | "auth"
            | "secure"
            | "cron"
            | "daemon"
            | "kern"
            | "dmesg"
            | "wtmp"
            | "btmp"
            | "faillog"
            | "lastlog"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories_are_folders_whatever_their_name() {
        assert_eq!(file_kind("archive.zip", true), FileKind::Folder);
        assert_eq!(file_kind("src", true), FileKind::Folder);
    }

    #[test]
    fn common_extensions_map_to_their_category() {
        let cases = [
            ("main.rs", FileKind::Code),
            ("run.sh", FileKind::Code),
            ("notes.txt", FileKind::Text),
            ("README.md", FileKind::Text),
            ("config.toml", FileKind::Data),
            ("nginx.conf", FileKind::Config),
            ("data.csv", FileKind::Spreadsheet),
            ("photo.PNG", FileKind::Image),
            ("clip.mp4", FileKind::Video),
            ("song.flac", FileKind::Audio),
            ("manual.pdf", FileKind::Pdf),
            ("bundle.tar.gz", FileKind::Archive),
            ("libssl.so", FileKind::Binary),
            ("weird.xyzzy", FileKind::Unknown),
            ("Makefile", FileKind::Code),
            (".gitignore", FileKind::Config),
            ("no-extension", FileKind::Unknown),
        ];
        for (name, want) in cases {
            assert_eq!(file_kind(name, false), want, "name: {name}");
        }
    }

    #[test]
    fn zed_paths_for_folders_and_rust() {
        assert!(icon_path("src", true, false).as_ref().contains("folder.svg"));
        assert!(icon_path("src", true, true).as_ref().contains("folder_open.svg"));
        assert!(icon_path("main.rs", false, false).as_ref().contains("rust.svg"));
    }

    #[test]
    fn log_names_are_recognised() {
        for name in [
            "app.log",
            "auth.log.1",
            "auth.log.gz",
            "syslog",
            "syslog.1",
            "messages",
            "messages.2024",
            "dmesg",
        ] {
            assert!(is_log_file(name), "name: {name}");
        }
        for name in ["notes.txt", "main.rs", "README.md", "catalog", "logo.png"] {
            assert!(!is_log_file(name), "name: {name}");
        }
    }

    #[test]
    fn only_text_like_and_small_files_are_previewable() {
        assert!(is_text_previewable("app.log", 1024));
        assert!(is_text_previewable("main.rs", 0));
        assert!(is_text_previewable("notes", 2048));
        assert!(!is_text_previewable("photo.png", 1024));
        assert!(!is_text_previewable("bundle.zip", 1024));
        // Known text-like files may exceed the small cap: the document loads
        // them in ranges and bounds its own memory.
        assert!(is_text_previewable("big.log", 20 * 1024 * 1024));
        assert!(is_text_previewable("large.log", MAX_MEMORY));
        assert!(!is_text_previewable("large.log", MAX_MEMORY + 1));
        // Unknown extensions keep the small cap.
        assert!(is_text_previewable("weird.xyzzy", MAX_TEXT_PREVIEW));
        assert!(!is_text_previewable("weird.xyzzy", MAX_TEXT_PREVIEW + 1));
    }
}
