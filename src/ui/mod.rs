pub mod app_panel;
pub mod command_palette;
pub mod editor_actions;
pub mod macro_runner;
pub mod editor_caret;
pub mod editor_line;
pub mod editor_view;
pub mod json_view;
pub mod file_icons;
pub mod sftp_actions;
pub mod sftp_search;
pub mod file_popup;
pub mod host_dialog;
pub mod host_list;
pub mod root;
pub mod settings_view;
pub mod update_status;
pub mod sftp_view;
pub mod sidebar;
pub mod tabs;
pub mod terminal_view;
pub mod unlock;
pub mod workspace;
pub mod workspace_actions;

pub use host_list::HostListView;
pub use unlock::UnlockView;

#[cfg(test)]
mod tests {
    use gpui_kit::assets::{AllAssets, IconName};
    use gpui_kit::gpui::AssetSource;

    /// Every icon the UI names must exist in the bundled asset source,
    /// otherwise GPUI silently paints nothing.
    #[test]
    fn bundled_icons_resolve() {
        let assets = AllAssets;
        for icon in [
            IconName::ArrowDown,
            IconName::ArrowUp,
            IconName::ChevronDown,
            IconName::ChevronUp,
            IconName::CircleX,
            IconName::Close,
            IconName::Delete,
            IconName::Download,
            IconName::Eye,
            IconName::EyeOff,
            IconName::File,
            IconName::FileArchive,
            IconName::FileBox,
            IconName::FileBraces,
            IconName::FileCode,
            IconName::FileCog,
            IconName::FileImage,
            IconName::FileMusic,
            IconName::FileSpreadsheet,
            IconName::FileText,
            IconName::FileVideoCamera,
            IconName::Folder,
            IconName::FolderOpen,
            IconName::GripVertical,
            IconName::Moon,
            IconName::Palette,
            IconName::Plus,
            IconName::Replace,
            IconName::Search,
            IconName::Settings,
            IconName::SquarePen,
            IconName::SquareTerminal,
            IconName::Sun,
            IconName::Trash,
            IconName::TriangleAlert,
            IconName::Upload,
        ] {
            let path = icon.path();
            assert!(
                assets.load(path.as_ref()).expect("asset source").is_some(),
                "missing icon asset: {path}"
            );
        }
    }
}
