# termicrab — scaffold

A starting point for a desktop host manager + encrypted vault + SFTP
browser, built on [GPUI](https://www.gpui.rs/) (Zed's UI framework) and
[gpui-component](https://github.com/longbridge/gpui-component) for widgets.

## What's actually implemented vs. sketched

| Piece | Status |
|---|---|
| `src/vault/` — Argon2id + AES-256-GCM encrypted vault, CRUD on hosts | **Fully implemented.** No GPUI dependency — you can `cargo test` the crypto round-trip independent of the UI. |
| `src/host.rs` — host data model | **Fully implemented.** |
| `src/ssh/sftp.rs` — connect, list dir, upload, download | **Implemented, not verified by compiling** (see below). Host-key checking is a stub (`Ok(true)`) — read the comment above `check_server_key`. |
| `src/ui/` — unlock screen, host list + add-host form, kick off an SFTP connect | **Scaffold.** Wiring (events, async spawn, state transitions) is the real content here; exact `gpui-component` widget method names need a pass once you can compile against it. |
| SFTP file-browser panel (actually browsing files after connecting) | **Not built.** `HostListView::connect_sftp` gets you a live `SftpConnection` and then drops it — that's the extension point. |

## Why "not verified by compiling" — please run this yourself

This was drafted in a sandbox whose only available Rust toolchain was
**1.75.0 (Dec 2023)**, installed via `apt`, with no path to a newer one
(no access to `static.rust-lang.org` for `rustup`, no system graphics libs
for linking a GPU-accelerated UI anyway). `gpui`'s dependency tree needs a
2024-edition-capable toolchain, so `cargo check` failed immediately on a
transitive dependency, before it ever got near this code. First thing to
do on your machine:

```sh
rustup update stable   # need something recent, 1.85+ for edition2024
cargo check
```

Expect some errors on first try, concentrated in `src/ui/*.rs` and the
`main.rs` entry point — those are marked with `// NOTE on verification`
comments explaining exactly what to check against `gpui-component`'s docs
(`cargo doc --open -p gpui-component`) or its `examples/` directory. The
pure-Rust logic (`vault/`, `host.rs`) has no such caveat — it only depends
on well-established crates (`aes-gcm`, `argon2`, `serde`) whose APIs are
stable, so that part should just work.

## Architecture

```
main.rs          -- opens the window, owns RootView
ui/
  unlock.rs       -- password screen; emits UnlockEvent::Unlocked(Vault)
  host_list.rs     -- host CRUD + "Open SFTP" button
vault/
  mod.rs          -- Vault: load/save the encrypted file, host CRUD
  crypto.rs       -- Argon2id key derivation + AES-256-GCM encrypt/decrypt
ssh/
  sftp.rs         -- SftpConnection: connect/list_dir/upload/download
host.rs           -- Host, AuthMethod data model
```

Data flow: `RootView` starts showing `UnlockView`. On successful
unlock/create, `UnlockView` emits `UnlockEvent::Unlocked(vault)`;
`RootView` subscribes to that and swaps in `HostListView`, handing it
ownership of the now-decrypted `Vault`. `HostListView` reads/writes hosts
straight through `Vault`'s methods (each mutation re-encrypts and
re-saves the whole file — fine at the scale of a personal host list;
revisit if you ever store thousands of hosts). Clicking "Open SFTP" spawns
an async task (`cx.spawn`) that calls `SftpConnection::connect`, so the
handshake doesn't block the UI thread.

## Known gaps worth fixing before this is daily-driver-safe

1. **Host-key verification is a stub.** `ssh/sftp.rs`'s `check_server_key`
   accepts anything — add a known_hosts-style store (fingerprint pinned on
   first connect, like OpenSSH) before pointing this at a real server.
2. **No file-browser view yet.** `SftpConnection` has `list_dir`,
   `download`, `upload`; nothing in `ui/` calls them yet beyond the
   initial `connect`.
3. **Private-key passphrases and the master password both live as
   `String`s in memory** without zeroizing on drop. For a vault app,
   consider the `zeroize` crate on sensitive fields.
4. **Port is hard-coded to 22** in the add-host form — trivial to expose,
   just didn't want to bloat the scaffold.

## Next step

Pick one and I can flesh it out further:
- the SFTP file-browser panel (the actual missing feature)
- real host-key pinning (`known_hosts` style)
- an edit/delete flow for saved hosts (currently add-only)
