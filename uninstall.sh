#!/usr/bin/env bash
# Uninstall CodeDeck for the current user.
# By default the config (~/.config/codedeck) is kept so a reinstall restores
# the same routes. Pass --purge to remove it too.

set -euo pipefail

PREFIX="${PREFIX:-$HOME/.local}"
SKIP_CACHE="${SKIP_CACHE:-0}"
PURGE=0
NOCTALIA_PLUGIN_DIR="${NOCTALIA_PLUGIN_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/noctalia/plugins/codedeck}"

for arg in "$@"; do
  case "$arg" in
    --purge) PURGE=1 ;;
    -h|--help)
      echo "Usage: ./uninstall.sh [--purge]"
      echo "  --purge  also delete ~/.config/codedeck/config.json"
      exit 0
      ;;
    *) echo "Unknown option: $arg" >&2; exit 1 ;;
  esac
done

rm -f "$PREFIX/bin/codedeck"
rm -rf "$NOCTALIA_PLUGIN_DIR"
rm -f "$PREFIX/share/applications/io.github.jperez.CodeDeck.desktop"
rm -f "$PREFIX/share/icons/hicolor/scalable/apps/io.github.jperez.CodeDeck.svg"

if [ "$SKIP_CACHE" != "1" ]; then
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
  fi

  if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
  elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
  fi

  if pgrep -x plasmashell >/dev/null 2>&1; then
    kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
    systemctl --user restart plasma-plasmashell.service >/dev/null 2>&1 || true
  fi
fi

echo "CodeDeck uninstalled from $PREFIX"

if [ "$PURGE" -eq 1 ]; then
  rm -rf "$HOME/.config/codedeck"
  echo "Config removed: ~/.config/codedeck"
else
  echo "Config kept: ~/.config/codedeck/config.json"
  echo "Run ./install.sh to reinstall and get the same routes back."
fi
