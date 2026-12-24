# Release Notes / Change Log

## Version: v0.1.8

**Release Date:** 2026-12-24

---

## New Features

* File viewer and JSON viewer: editor keyboard shortcuts - `Ctrl+C` / `Cmd+C` copies the current line when nothing is selected, `Ctrl+D` / `Cmd+D` adds the next occurrence, `Ctrl+Shift+L` / `Cmd+Shift+L` selects all occurrences, `Alt+Click` adds a cursor, and `Ctrl+Alt+Up/Down` / `Cmd+Alt+Up/Down` adds a cursor above or below
* Multi-cursor selections in the file and JSON viewers: navigation keys move every cursor, every selection and caret is rendered, and multiple copied selections are joined by newlines

## Improvements

* File viewer and JSON viewer: wrapped rows are measured exactly so scrolling, scrollbar sizing and reveal actions stay stable as row heights change
* File viewer: tail appends in soft-wrap mode splice and remeasure only the affected trailing rows

## Bug Fixes

* File viewer and JSON viewer: soft-wrap scrolling no longer flickers or stops short of the end of the file
* File viewer and JSON viewer: `Ctrl+End` / `Cmd+End` reveals the last line immediately, including after a window width change

## Database Changes

* None

## Known Issues

* Dragging files out of the SFTP view is not supported on Windows yet (the GPUI Windows backend has no external drag source)
* Windows self-update only covers the NSIS setup install; the portable exe and MSI are updated by downloading the release
* macOS and Windows builds are not fully verified
* File viewer is read-only; authentication is password and private key only (no keyboard-interactive/2FA, jump hosts, agent or port forwarding)

---

## Version: v0.1.7

**Release Date:** 2026-12-23

---

## New Features

* Sidebar history: the 10 most recently opened files at the bottom of the left sidebar, with host, shortened path and relative time; the section collapses to its header, clicking an entry reopens the file as a tab directly, and the header's Clear button empties the list
* Recent files are stored in the encrypted vault, so the history survives restarts
* Command palette: now opens anywhere in the app, not only from a terminal tab - the 3 most recent files show by default and typing filters the whole history, `>` lists commands, and `>terminal` / `>sftp` pick a host and open its tab
* Log out from the sidebar footer or the command palette returns to the lock screen; logging out also forgets the saved password, so auto-unlock only returns after "Remember password" is ticked again

## Improvements

* SFTP preview popups and "open in tab" report the file path to the workspace so history entries point at the right file
* Settings: the macro editor and the "Run macro" palette action are hidden when the terminal action is off

## Bug Fixes

* Keyboard shortcuts (including the command palette) work immediately after unlocking instead of only after clicking somewhere in the workspace
* Terminal: double-click selects the word under the cursor and triple-click selects the line

## Database Changes

* Vault: new optional `recent_files` field (old vaults load unchanged)

## Known Issues

* Dragging files out of the SFTP view is not supported on Windows yet (the GPUI Windows backend has no external drag source)
* Windows self-update only covers the NSIS setup install; the portable exe and MSI are updated by downloading the release
* macOS and Windows builds are not fully verified
* File viewer is read-only; authentication is password and private key only (no keyboard-interactive/2FA, jump hosts, agent or port forwarding)

---

## Version: v0.1.6

**Release Date:** 2026-12-22

---

## New Features

* Workspace: every tab is a dock panel - drag a tab to a pane's edge to split the pane, onto another pane's center to move it, and resize the dividers between panes
* File viewer: Ctrl + and Ctrl - zoom the editor and JSON text size (per open view, not persisted)
* File viewer: several file popups can be open at once - each new popup cascades from the last, clicking a popup brings it to the front, and closing it or moving it to a tab only affects that popup

## Improvements

* Workspace: the old tab strip is replaced by the dock tab bar with rich tab titles; Ctrl+W closes the active tab, and focus follows tab switches and new panels
* Inline insert buttons are hidden at the very top and bottom of the host list and macro steps (the drag-to-reorder drop zones still work there)
* The file popup resize corner shows a diagonal resize cursor instead of a pointer

## Bug Fixes

* File viewer: the log level filter chips only appear for log files, not every text file
* File viewer: double-clicking a line selects the word under the cursor

## Database Changes

* None

## Known Issues

* Dragging files out of the SFTP view is not supported on Windows yet (the GPUI Windows backend has no external drag source)
* Windows self-update only covers the NSIS setup install; the portable exe and MSI are updated by downloading the release
* macOS and Windows builds are not fully verified
* File viewer is read-only; authentication is password and private key only (no keyboard-interactive/2FA, jump hosts, agent or port forwarding)

---

## Version: v0.1.5

**Release Date:** 2026-12-19

---

## New Features

* Macros list: search macros by name and filter by host scope (All hosts / Global only / one host), with a "No macros match your search or filter" empty state
* Macro scope is now a searchable multi-select combobox: pick Global or any set of hosts, selected hosts show as removable pills, Global stays exclusive with host selection and the scope is never empty
* File viewer: filter log lines by level (trace…error)
* File viewer: stack traces collapse into one row with a line-count badge, click to expand or collapse

## Improvements

* Macro cards summarise scope and size in one line ("Applies to: <hosts> · N steps") instead of a scope badge plus step count
* An expanded macro collapses when it no longer matches the search or host filter
* Settings controls (font selects, number inputs, text inputs, shortcut recorder) are borderless rounded surfaces on a secondary background; cards use the popover surface and macro step cards use the page background
* Subtler theme border colors across every theme (a hairline just off the surface color)
* Switches and interactive settings controls show a pointer cursor; the version badge is borderless
* The macro step remove button uses a circle-minus icon instead of a trash icon

## Bug Fixes

* None

## Database Changes

* None

## Known Issues

* Dragging files out of the SFTP view is not supported on Windows yet (the GPUI Windows backend has no external drag source)
* Windows self-update only covers the NSIS setup install; the portable exe and MSI are updated by downloading the release
* macOS and Windows builds are not fully verified
* File viewer is read-only; authentication is password and private key only (no keyboard-interactive/2FA, jump hosts, agent or port forwarding)

---

## Version: v0.1.4

**Release Date:** 2026-12-18

---

## New Features

* Settings can also open as a tab: a button in the popup header moves it into a tab, and only one settings tab exists at a time (the sidebar focuses it instead of opening a second one)
* Macro steps: hovering the gap between steps shows an inline insert button (Command step / Password step) that inserts the new step at that position
* Host list: hosts reorder by dragging into the gap between host cards, and the inline insert button in a gap opens the Add host dialog and inserts the new host at that position

## Improvements

* Settings now opens as a centered popup dialog with a dimmed backdrop instead of a full-screen panel; clicking outside or pressing Escape closes it, and the macro editor stacks in a single column inside the popup
* Macro step editor restyled after the design: each step is a card with a numbered badge and a grip handle, inputs are borderless, and steps are reordered by dropping into the gap between steps (the drop zone stays hidden until a step is dragged, then shows a thin line with an unfold icon)

## Bug Fixes

* None

## Database Changes

* None

## Known Issues

* Dragging files out of the SFTP view is not supported on Windows yet (the GPUI Windows backend has no external drag source)
* Windows self-update only covers the NSIS setup install; the portable exe and MSI are updated by downloading the release
* macOS and Windows builds are not fully verified
* File viewer is read-only; authentication is password and private key only (no keyboard-interactive/2FA, jump hosts, agent or port forwarding)

---

## Version: v0.1.3

**Release Date:** 2026-12-17

---

## New Features

* Startup update dialog: when a newer release is found, Termicrab offers "Update now" (Linux and Windows) or "Download", with "Later" to dismiss it
* Windows self-update: "Update now" downloads the NSIS setup, verifies it against the release SHA256SUMS, installs it silently and restarts Termicrab
* Settings shows the app version in a rounded badge, and the sidebar footer shows "Termicrab v<version>"
* CHANGELOG.md keeps the release notes for every version in one place

## Improvements

* CI workflow runs `cargo check`, `cargo clippy` and `cargo test` on every push to main and on pull requests
* macOS disk image is now a drag-and-drop installer: Termicrab.app sits next to an Applications shortcut

## Bug Fixes

* Windows self-update failed with "SHA256SUMS has no entry" because the checksum file lists names with a `./` prefix
* Windows setup.exe installs now appear in Settings > Apps with a working uninstall entry

## Database Changes

* None

## Known Issues

* Dragging files out of the SFTP view is not supported on Windows yet (the GPUI Windows backend has no external drag source)
* Windows self-update only covers the NSIS setup install; the portable exe and MSI are updated by downloading the release
* macOS and Windows builds are not fully verified
* File viewer is read-only; authentication is password and private key only (no keyboard-interactive/2FA, jump hosts, agent or port forwarding)

---

## Version: v0.1.2

**Release Date:** 2026-12-15

---

## New Features

* GitHub Actions release pipeline for Linux (x86_64, aarch64), macOS (Intel, Apple Silicon) and Windows, with SHA256 checksums
* Linux `.deb` package, macOS `.dmg`, and Windows portable exe, NSIS setup and MSI installers
* App icon on Windows

## Improvements

* Release builds hide the Windows console window
* Self-update replaces the running executable more reliably

## Bug Fixes

* CI: correct macOS runners, missing xkbcommon dev libraries on Linux, and checksums covering only release files

## Database Changes

* None

## Known Issues

* None documented

---

## Version: v0.1.1

**Release Date:** 2026-12-15

---

## New Features

* Encrypted vault (Argon2id + AES-256-GCM)
* Host management: host cards with tags and colors, active-host highlight, IP masking, action buttons
* Terminal: PTY session, sidebar toggle (Ctrl+B), macro palette (Ctrl+K)
* SFTP file explorer: keyword/regex/extension search with 300 ms debounce, download, popup preview, refresh (F5 / Ctrl+R), Ctrl+click to open a file as a tab, expandable folders that survive a refresh, drag files out to other apps
* File viewer (popup and tab): keyword/regex search, follow mode, download, close tab (Ctrl+W), switch tabs (Ctrl+Tab / Ctrl+Shift+Tab), soft wrap (Alt+Z), tab reordering by drag, path tooltip

## Improvements

* Host key verification against known_hosts, with a clear warning when a key changes (MITM protection)
* Master password and private key passphrases are zeroized in memory after use
* Keep-alive ping and automatic reconnect when the connection drops

## Bug Fixes

* None documented

## Database Changes

* None

## Known Issues

* None documented
