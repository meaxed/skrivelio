#!/usr/bin/env bash
# Download prebuilt libpdfium.so for Linux x86_64 from bblanchon/pdfium-binaries.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ARCH="$(uname -m)"

case "$ARCH" in
  x86_64)  ASSET="pdfium-linux-x64.tgz" ;;
  aarch64) ASSET="pdfium-linux-arm64.tgz" ;;
  *)
    echo "Unsupported architecture: $ARCH" >&2
    exit 1
    ;;
esac

mkdir -p "$ROOT/lib"
URL="https://github.com/bblanchon/pdfium-binaries/releases/latest/download/$ASSET"
echo "Downloading $URL ..."
curl -fL "$URL" | tar -xz -C "$ROOT/lib" --strip-components=1 lib/libpdfium.so
echo "Installed $ROOT/lib/libpdfium.so"
