#!/usr/bin/env bash
# Install Termicrab binary, desktop entry, and icon theme files under ~/.local.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"

cd "$ROOT"

ICON_128="$ROOT/packaging/termicrab-128.png"
if [[ ! -f "$ICON_128" ]]; then
	echo "error: missing $ICON_128 (place your window/menu icon PNG there)" >&2
	exit 1
fi

# Window icon is include_bytes! in src/assets.rs; touch when PNG changes so release
# rebuilds even if incremental compile misses the dependency.
BIN="$ROOT/target/release/termicrab"
if [[ ! -f "$BIN" || "$ICON_128" -nt "$BIN" ]]; then
	touch "$ROOT/src/assets.rs"
fi

cargo build --release

install -d "$PREFIX/bin" "$PREFIX/share/applications"
install -m 755 "$ROOT/target/release/termicrab" "$PREFIX/bin/termicrab"

# Drop legacy scalable SVG from older installs. Gtk/Hyprland prefer it over PNG,
# which bypasses hand-made PNGs (rounded corners, effects) in packaging/.
LEGACY_SVG="$PREFIX/share/icons/hicolor/scalable/apps/termicrab.svg"
if [[ -f "$LEGACY_SVG" ]]; then
	rm -f "$LEGACY_SVG"
fi

install -D -m 644 "$ICON_128" "$PREFIX/share/icons/hicolor/128x128/apps/termicrab.png"
if [[ -f "$ROOT/packaging/termicrab-256.png" ]]; then
	install -D -m 644 "$ROOT/packaging/termicrab-256.png" \
		"$PREFIX/share/icons/hicolor/256x256/apps/termicrab.png"
fi
if [[ -f "$ROOT/packaging/termicrab-512.png" ]]; then
	install -D -m 644 "$ROOT/packaging/termicrab-512.png" \
		"$PREFIX/share/icons/hicolor/512x512/apps/termicrab.png"
fi

# Absolute Icon= path so launchers skip theme SVG lookup (logo.svg is square).
if [[ -f "$ROOT/packaging/termicrab-512.png" ]]; then
	INSTALLED_ICON="$PREFIX/share/icons/hicolor/512x512/apps/termicrab.png"
elif [[ -f "$ROOT/packaging/termicrab-256.png" ]]; then
	INSTALLED_ICON="$PREFIX/share/icons/hicolor/256x256/apps/termicrab.png"
else
	INSTALLED_ICON="$PREFIX/share/icons/hicolor/128x128/apps/termicrab.png"
fi

DESKTOP="$PREFIX/share/applications/termicrab.desktop"
install -m 644 "$ROOT/packaging/termicrab.desktop" "$DESKTOP"
sed -i "s|^Icon=.*|Icon=$INSTALLED_ICON|" "$DESKTOP"

if command -v update-desktop-database >/dev/null 2>&1; then
	update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
	gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" 2>/dev/null || true
fi

echo "Installed Termicrab to $PREFIX (run: termicrab, or launch from your app menu)."