//! File-type detection for the SFTP tree and preview window: which bundled
//! Lucide icon a name gets, how it is tinted, and whether the text viewer can
//! show it.

use gpui_kit::assets::IconName;
use gpui_kit::gpui::{Hsla, rgb};

/// Files above this size are never handed to the text viewer, so an unknown
/// extension cannot pull a huge binary over SFTP line by line.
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

/// The bundled icon that stands for a category.
pub fn icon_for(kind: FileKind, expanded: bool) -> IconName {
    match kind {
        FileKind::Folder if expanded => IconName::FolderOpen,
        FileKind::Folder => IconName::Folder,
        FileKind::Text => IconName::FileText,
        FileKind::Code => IconName::FileCode,
        FileKind::Data => IconName::FileBraces,
        FileKind::Config => IconName::FileCog,
        FileKind::Spreadsheet => IconName::FileSpreadsheet,
        FileKind::Image => IconName::FileImage,
        FileKind::Video => IconName::FileVideoCamera,
        FileKind::Audio => IconName::FileMusic,
        // Lucide ships no PDF glyph, so a red text page stands in for it.
        FileKind::Pdf => IconName::FileText,
        FileKind::Archive => IconName::FileArchive,
        FileKind::Binary => IconName::FileBox,
        FileKind::Unknown => IconName::File,
    }
}

/// Icon tint: folders follow the theme accent, media and archives get a hue so
/// they read at a glance, plain text stays muted.
pub fn icon_color(kind: FileKind, accent: Hsla, muted: Hsla) -> Hsla {
    match kind {
        FileKind::Folder => accent,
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

/// Whether the text viewer can show this file. Only text-like categories, and
/// only up to [`MAX_TEXT_PREVIEW`].
pub fn is_text_previewable(name: &str, len: u64) -> bool {
    let kind = file_kind(name, false);
    let text_like = matches!(
        kind,
        FileKind::Text
            | FileKind::Code
            | FileKind::Data
            | FileKind::Config
            | FileKind::Spreadsheet
            | FileKind::Unknown
    );
    text_like && len <= MAX_TEXT_PREVIEW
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
    fn folder_icon_reflects_expansion() {
        assert_eq!(
            icon_for(FileKind::Folder, false).path().as_ref(),
            IconName::Folder.path().as_ref()
        );
        assert_eq!(
            icon_for(FileKind::Folder, true).path().as_ref(),
            IconName::FolderOpen.path().as_ref()
        );
        assert_eq!(
            icon_for(FileKind::Image, false).path().as_ref(),
            IconName::FileImage.path().as_ref()
        );
    }

    #[test]
    fn only_text_like_and_small_files_are_previewable() {
        assert!(is_text_previewable("app.log", 1024));
        assert!(is_text_previewable("main.rs", 0));
        assert!(is_text_previewable("notes", 2048));
        assert!(!is_text_previewable("photo.png", 1024));
        assert!(!is_text_previewable("bundle.zip", 1024));
        assert!(!is_text_previewable("large.log", MAX_TEXT_PREVIEW + 1));
    }
}
