use std::sync::Arc;

use gpui_kit::gpui::{Action, KeyBinding, SharedString};

gpui_kit::gpui::actions!(
    editor,
    [
        EditorFocusSearch,
        EditorClearSearch,
        EditorPageUp,
        EditorPageDown,
        EditorCopySelection,
        EditorSelectAll,
        EditorAddNextOccurrence,
        EditorSelectAllOccurrences,
        EditorAddCursorAbove,
        EditorAddCursorBelow,
        ToggleSoftWrap,
        EditorZoomIn,
        EditorZoomOut,
    ]
);

/// Key bindings shared by the file viewer and the JSON viewer. The file
/// viewer also handles the search-box bindings.
pub fn editor_key_bindings(search: bool) -> Vec<KeyBinding> {
    let mut bindings = Vec::new();
    if search {
        bindings.push(KeyBinding::new("ctrl-f", EditorFocusSearch, Some("Editor")));
        bindings.push(KeyBinding::new("escape", EditorClearSearch, Some("Editor")));
    }
    bindings.extend([
        KeyBinding::new("pageup", EditorPageUp, Some("Editor")),
        KeyBinding::new("pagedown", EditorPageDown, Some("Editor")),
        KeyBinding::new("ctrl-c", EditorCopySelection, Some("Editor")),
        KeyBinding::new("cmd-c", EditorCopySelection, Some("Editor")),
        KeyBinding::new("ctrl-a", EditorSelectAll, Some("Editor")),
        KeyBinding::new("cmd-a", EditorSelectAll, Some("Editor")),
        KeyBinding::new(
            "ctrl-d",
            EditorAddNextOccurrence,
            Some("Editor"),
        ),
        KeyBinding::new("cmd-d", EditorAddNextOccurrence, Some("Editor")),
        KeyBinding::new(
            "ctrl-shift-l",
            EditorSelectAllOccurrences,
            Some("Editor"),
        ),
        KeyBinding::new(
            "cmd-shift-l",
            EditorSelectAllOccurrences,
            Some("Editor"),
        ),
        KeyBinding::new("ctrl-alt-up", EditorAddCursorAbove, Some("Editor")),
        KeyBinding::new("cmd-alt-up", EditorAddCursorAbove, Some("Editor")),
        KeyBinding::new("ctrl-alt-down", EditorAddCursorBelow, Some("Editor")),
        KeyBinding::new("cmd-alt-down", EditorAddCursorBelow, Some("Editor")),
        KeyBinding::new("alt-z", ToggleSoftWrap, Some("Editor")),
        KeyBinding::new("ctrl-=", EditorZoomIn, Some("Editor")),
        KeyBinding::new("ctrl-+", EditorZoomIn, Some("Editor")),
        KeyBinding::new("ctrl--", EditorZoomOut, Some("Editor")),
    ]);
    bindings
}

/// Workspace handles this when dispatched from a focused log viewer row.
#[derive(Clone, PartialEq, Action)]
#[action(no_json)]
pub struct OpenJsonPreview {
    pub title: SharedString,
    pub source: Arc<str>,
}
