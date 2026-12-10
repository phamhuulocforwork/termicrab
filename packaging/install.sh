#!/usr/bin/env bash
# Install Termicrab binary, desktop entry, and icon theme files under ~/.local.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"

cd "$ROOT"
cargo build --release

install -d "$PREFIX/bin" "$PREFIX/share/applications"
install -m 755 "$ROOT/target/release/termicrab" "$PREFIX/bin/termicrab"
install -m 644 "$ROOT/packaging/termicrab.desktop" "$PREFIX/share/applications/termicrab.desktop"

install -D -m 644 "$ROOT/logo.svg" "$PREFIX/share/icons/hicolor/scalable/apps/termicrab.svg"
install -D -m 644 "$ROOT/packaging/termicrab-128.png" \
	"$PREFIX/share/icons/hicolor/128x128/apps/termicrab.png"
install -D -m 644 "$ROOT/packaging/termicrab-256.png" \
	"$PREFIX/share/icons/hicolor/256x256/apps/termicrab.png"

if command -v update-desktop-database >/dev/null 2>&1; then
	update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
	gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" 2>/dev/null || true
fi

echo "Installed Termicrab to $PREFIX (run: termicrab, or launch from your app menu)."