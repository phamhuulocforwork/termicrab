use std::sync::Arc;

use gpui_kit::gpui::{Action, SharedString};

gpui_kit::gpui::actions!(
    editor,
    [
        EditorFocusSearch,
        EditorClearSearch,
        EditorPageUp,
        EditorPageDown,
        EditorCopySelection,
        EditorSelectAll,
        ToggleSoftWrap,
        EditorZoomIn,
        EditorZoomOut,
    ]
);

/// Workspace handles this when dispatched from a focused log viewer row.
#[derive(Clone, PartialEq, Action)]
#[action(no_json)]
pub struct OpenJsonPreview {
    pub title: SharedString,
    pub source: Arc<str>,
}
