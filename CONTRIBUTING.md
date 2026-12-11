# Contributing to Termicrab

Thanks for taking the time to contribute! This document covers how to build
the project, what to check before sending a change, and how to report issues.

By participating you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Prerequisites

- Rust 1.100 - pinned by `rust-toolchain.toml` (the gpui-fast macros need
  `str::trim_prefix`, stabilised after 1.99),
- `pkg-config` and a working GPU/graphics stack,
- Optional: FiraCode Nerd Font Mono for the terminal,
- Optional for integration tests: Docker (SSH lab) or a local sshd.

## Getting started

```sh
git clone https://github.com/phamhuulocforwork/termicrab
cd termicrab
cargo build
```

For a fast edit-run loop:

```sh
make dev        # cargo watch -x run (requires cargo-watch)
make dev-lint
```

## Before opening a pull request

Run the same checks CI runs:

```sh
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
```

Please also:

- Add or update tests for behaviour changes (`cargo test` must stay green).
- Keep the change focused - one concern per pull request.
- Update the README when user-facing behaviour changes.

The `ssh_integration` tests are ignored by default: they need a local sshd on
`127.0.0.1:2222` (`cargo test -- --ignored`). The Docker-based SSH lab covers
the rest:

```sh
make ssh-lab-up
make ssh-lab-test
make ssh-lab-reset ARGS=--yes
```

## Commit style

The history uses conventional commits - please follow it:

```
feat(settings): host select, gear icon, close settings on host actions
fix(sftp): keep the current path on reconnect
docs: rewrite the README in English
```

## Pull requests

1. Fork the repository and create a branch from `main`.
2. Make your change, with tests.
3. Run the checks above.
4. Open the pull request describing the problem and the solution; link the
   issue it closes if there is one. Screenshots or a short screen recording
   help a lot for UI changes.

## Reporting bugs

Open an issue at https://github.com/phamhuulocforwork/termicrab/issues with:

- the version/commit and platform (Linux distribution, display server),
- steps to reproduce, expected and actual behaviour,
- logs with `RUST_LOG=debug` if relevant (remove secrets first).

## Security issues

Do **not** open a public issue for vulnerabilities - see [SECURITY.md](SECURITY.md).
