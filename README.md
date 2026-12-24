<p align="center">
  <img src="assets/brand/horizontal_light.svg" width="320" alt="Termicrab logo" />
</p>

<p align="center">
  <a href="https://github.com/phamhuulocforwork/termicrab/stargazers"><img alt="GitHub stars" src="https://img.shields.io/github/stars/phamhuulocforwork/termicrab?style=flat-square" /></a>
  <img alt="GitHub last commit" src="https://img.shields.io/github/last-commit/phamhuulocforwork/termicrab?style=flat-square" />
  <img alt="Rust 1.100" src="https://img.shields.io/badge/rust-1.100-orange?logo=rust&style=flat-square" />
  <img alt="Built with GPUI" src="https://img.shields.io/badge/built%20with-GPUI-7c3aed?style=flat-square" />
  <img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" />
</p>

A desktop SSH client built on [GPUI](https://gpui.rs): host management, an
interactive PTY terminal, integrated SFTP, and a colored log viewer with
`tail -f`.

Linux first. macOS and Windows are untested.

[Features](#features) · [Running](#running) · [Development](#development) ·
[Architecture](#architecture) · [Testing](#testing) ·
[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) ·
[Code of Conduct](CODE_OF_CONDUCT.md) · License: [MIT](LICENSE)

## Features

### Encrypted vault
- Hosts and credentials live in an encrypted vault: Argon2id key derivation,
  AES-256-GCM encryption.
- The vault is protected by a master password that you create on first run.

### Host management
- Add, edit, delete and search hosts; tags; custom port; password or
  private-key authentication.

### Terminal (real PTY)
- One tab per host, backed by a real PTY (emulation by `alacritty_terminal`).
- ANSI/truecolor, 10,000-line scrollback, text selection, IME input, resize.
- vim/htop/tmux are expected to work, but have not been verified in the GUI yet.

### SFTP
- File tree with Zed-style chevrons, file-type icons and indent guides; hover
  actions.
- Upload/download, create directory, rename, delete (with confirmation),
  dotfile toggle, sort by name/size, path bar.
- Chunked (4 MB) parallel transfers with progress and cancel.

### File viewer
- Floating window: draggable, resizable, can become a tab.
- Binary-file notice, read-only content, virtualized lines.
- Log highlighting: timestamps, levels, modules, `key=value`, JSON, stack
  traces (Java, Python, Rust, Go, Node), ANSI colors.
- Level filtering (trace…error) and collapsible stack traces.
- Regex search (next/previous), `tail -f` with truncate/rotate detection,
  horizontal scrolling.
- Parallel range reads; files larger than 256 MB show only the last 64 MB.
- Editor shortcuts (file and JSON viewers): `Ctrl+C` / `Cmd+C` copies the current line when nothing is selected; `Ctrl+D` / `Cmd+D` adds the next occurrence; `Ctrl+Shift+L` / `Cmd+Shift+L` selects all occurrences; `Alt+Click` adds a cursor; `Ctrl+Alt+Up/Down` / `Cmd+Alt+Up/Down` adds a cursor above/below. Multiple selections copy joined by newlines.

### Workspace
- Every tab (terminal, SFTP, file, JSON, settings) is a dock panel: drag a tab
  to a pane's edge to split it, onto another pane's center to move it, and
  resize the dividers. Splitting needs a second tab open.

### Host key verification
- Trust on first use: the SHA256 fingerprint is shown in a dialog and saved to
  the app's `known_hosts`; changed host keys are rejected.

### Reconnect
- Reconnecting rebuilds all tabs for the host. The terminal is a new shell,
  not the old session.

## Running

### Requirements
- Rust 1.100 - pinned in `rust-toolchain.toml` (the gpui-fast macros need
  `str::trim_prefix`, stabilised after 1.99).
- A working GPU/graphics stack and `pkg-config`.
- Optional: FiraCode Nerd Font Mono for the terminal (13px default; the
  terminal warns when the font is missing and falls back to monospace).

### Install
```sh
make install          # or: bash packaging/install.sh
```

Or build and install manually:
```sh
cargo build --release
install -m 0755 target/release/termicrab ~/.local/bin/termicrab
```

### Run
```sh
termicrab             # after install
cargo run --release   # from a checkout
```

On Wayland the app id is `termicrab`.

### First run
Termicrab asks for a master password to create the vault. There is no
recovery - keep it safe.

### Where data is stored
`vault.bin` and `known_hosts` are stored in the platform config directory
(`ProjectDirs::from("dev", "termicrab", "termicrab")`, e.g. `~/.config/termicrab`
on Linux).

### Shortcuts
- `Ctrl+Shift+C` / `Ctrl+Shift+V`: copy / paste in the terminal.
- `Ctrl+,`: open settings.
- Command palette: configurable shortcut (see Settings). Type `>` to list
  commands; `Run macro` shows the macros that apply to the active host.
- Macros are managed in Settings and stored in the vault. Each macro applies
  either globally (every host, including new ones) or to selected hosts.
- Double-click a file in SFTP to open it in the viewer.

## Development

```sh
make dev        # cargo watch -x run (requires cargo-watch)
make dev-lint
```

- Restarting the dev instance loses in-memory state (tabs, connections).
- `RUST_LOG=warn` reduces log noise.
- `F12` opens the GPUI inspector in debug builds.
- `GPUI_VIEW_RETENTION=0` disables retained mode - useful to compare behavior.
- Do not run `make dev` while an installed `~/.local/bin/termicrab` is running:
  both use the same app id and the second instance may be redirected to the
  first.

## Architecture

```
src/
├── main.rs                 # entry point
├── lib.rs                  # library root
├── vault/                  # encrypted vault (Argon2id + AES-256-GCM)
├── host.rs                 # Host model
├── secret.rs               # secret strings
├── keystore.rs             # OS credential store (remember master password)
├── settings.rs             # app settings
├── theme.rs                # themes
├── update.rs               # self-update
├── singleton.rs            # single-instance guard
├── assets.rs               # embedded assets
├── ssh/
│   ├── session.rs          # SSH session (russh)
│   ├── known_hosts.rs      # host key verification
│   ├── pty.rs              # PTY channel
│   └── sftp.rs             # SFTP client
├── terminal/
│   ├── mod.rs              # terminal engine
│   ├── keys.rs             # key mapping
│   ├── palette.rs          # ANSI palette
│   └── element.rs          # GPUI element (text layout)
├── editor/
│   ├── document.rs         # file document
│   ├── highlighter.rs      # syntax highlighting
│   ├── log_highlighter.rs  # log highlighting
│   └── search.rs           # regex search
└── ui/
    ├── root.rs             # startup / unlock flow
    ├── workspace.rs        # main window, tabs, actions
    ├── sidebar.rs          # host list + recent file history
    ├── host_dialog.rs      # add/edit host
    ├── host_list.rs        # SFTP host list
    ├── app_panel.rs        # dock panel wrapping a tab view
    ├── terminal_view.rs    # terminal view
    ├── sftp_view.rs        # SFTP browser
    ├── editor_view.rs      # file viewer
    ├── command_palette.rs  # command palette
    ├── settings_view.rs    # settings page
    └── ...
```

### Async model
Network work runs on Tokio. `cx.spawn` waits for it and then updates the
entity on the main thread. `AsyncApp` is not `Send`.

### UI stack
- `gpui-kit` 0.12: a single dependency that re-exports gpui, gpui-base and
  gpui-component.
- The UI runs on the gpui-fast backend - an experimental Apache-2.0 GPUI fork
  with retained-mode rendering. External state changes need `cx.notify`;
  `GPUI_VIEW_RETENTION=0` compares against non-retained behavior.

## Testing

```sh
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
```

- `ssh_integration` tests are ignored by default: they need a local sshd on
  `127.0.0.1:2222`. Run them with `cargo test -- --ignored`.
- Coverage: vault encryption round-trips, host model/serde, settings, terminal
  engine, log highlighter, workspace UI flows.

### SSH Integration Lab

Docker-based lab with several SSH servers:

```sh
make ssh-lab-up
make ssh-lab-health
make ssh-lab-test
make ssh-lab-test-all
make ssh-lab-reset ARGS=--yes
```

- 26 ignored tests live in `tests/ssh_lab/`.
- In CI, set `TERMICRAB_SSH_LAB_REQUIRE=1` to fail instead of skipping when the
  lab is unavailable.
- The lab binds 127.0.0.1; the primary port comes from `LAB_PRIMARY_PORT` in
  `docker/ssh-lab/.env`. Note that `ssh_integration` also uses port 2222 -
  run one or the other if the ports conflict.

## Current limitations

- The GUI has not been fully verified.
- Authentication: password and private key only - no keyboard-interactive/2FA,
  jump hosts, agent forwarding or port forwarding.
- The file viewer is read-only.
- Secrets: vault keys and passwords are zeroized on drop, but GPUI input
  strings and copies made by SSH libraries are out of scope.
- The SFTP table does not show a permissions column.
- macOS and Windows are untested.

## Notes

- No crates from the `zed/` tree are used.
- UI: `gpui-kit` 0.12 with the gpui-fast backend (Apache-2.0 fork; toolchain
  1.100 pinned).
- crates.io GPUI 0.2.2 is no longer used.
