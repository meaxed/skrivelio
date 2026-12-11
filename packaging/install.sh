#!/usr/bin/env bash
# Install Skrivelio for the current user on Linux Mint / freedesktop desktops.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "Building release binary..."
cargo build --release -p skrivelio-app

install -Dm755 target/release/skrivelio "$HOME/.local/bin/skrivelio"

if [[ -f "$ROOT/lib/libpdfium.so" ]]; then
  install -Dm755 "$ROOT/lib/libpdfium.so" "$HOME/.local/lib/libpdfium.so"
fi

if [[ -d "$ROOT/mathsvc" ]]; then
  if [[ ! -d "$ROOT/mathsvc/node_modules/mathjax-full" ]]; then
    echo "Installing mathsvc dependencies..."
    (cd "$ROOT/mathsvc" && npm ci)
  fi
  rm -rf "$HOME/.local/share/skrivelio/mathsvc"
  mkdir -p "$HOME/.local/share/skrivelio/mathsvc"
  cp -a "$ROOT/mathsvc/." "$HOME/.local/share/skrivelio/mathsvc/"
fi

install -Dm644 packaging/skrivelio.desktop "$HOME/.local/share/applications/skrivelio.desktop"
install -Dm644 packaging/skrivelio.svg "$HOME/.local/share/icons/hicolor/scalable/apps/skrivelio.svg"
install -Dm644 packaging/skrivelio-mime.xml "$HOME/.local/share/mime/packages/skrivelio-mime.xml"

update-mime-database "$HOME/.local/share/mime" 2>/dev/null || true
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" 2>/dev/null || true

echo "Installed Skrivelio."
echo "Ensure $HOME/.local/bin is on PATH, then run: skrivelio"
