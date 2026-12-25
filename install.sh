#!/usr/bin/env bash
# Install CodeDeck for the current user.
# Keeps any existing config at ~/.config/codedeck/config.json untouched.

set -euo pipefail
cd "$(dirname "$0")"

PREFIX="${PREFIX:-$HOME/.local}"
SKIP_CACHE="${SKIP_CACHE:-0}"

BIN_DIR="$PREFIX/bin"
APP_DIR="$PREFIX/share/applications"
ICON_DIR="$PREFIX/share/icons/hicolor/scalable/apps"
CONFIG="$HOME/.config/codedeck/config.json"

if ! pkg-config --exists gtk4-layer-shell-0; then
  echo "gtk4-layer-shell is missing. Install it and run this script again." >&2
  echo "On Arch: sudo pacman -S gtk4-layer-shell" >&2
  exit 1
fi

cargo build --release

install -Dm755 target/release/codedeck "$BIN_DIR/codedeck"
install -Dm644 data/io.github.jperez.CodeDeck.desktop \
  "$APP_DIR/io.github.jperez.CodeDeck.desktop"
install -Dm644 data/io.github.jperez.CodeDeck.Bubble.desktop \
  "$APP_DIR/io.github.jperez.CodeDeck.Bubble.desktop"
install -Dm644 data/io.github.jperez.CodeDeck.svg \
  "$ICON_DIR/io.github.jperez.CodeDeck.svg"

if [ "$SKIP_CACHE" != "1" ]; then
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
  fi

  if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
  elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
  fi

  # KDE Plasma caches application icons; refresh it if Plasma is running.
  if pgrep -x plasmashell >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    systemctl --user restart plasma-plasmashell.service >/dev/null 2>&1 || true
  fi
fi

echo "CodeDeck installed: $BIN_DIR/codedeck"

if [ -f "$CONFIG" ]; then
  echo "Existing config kept: $CONFIG"
else
  echo "No config yet. It will be created on first run with the default routes."
fi

case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) echo "Note: $BIN_DIR is not in your PATH." ;;
esac
