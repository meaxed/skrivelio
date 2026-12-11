# Skrivelio

A fast Linux desktop technical-document & math editor written in Rust (GTK 4.14, Cairo, Pango, MathJax v3, PDFium, Krilla).

- **Canvas-native rich text & inline LaTeX math** (baseline-aligned via Pango `AttrShape` + MathJax v3 SVG)
- **Vector drawing & precision tools**: Pen (Chaikin + RDP smoothing), Line, Arrow, Rect, Ellipse, Equation Tables, Images (file/clipboard/drag-and-drop/crop), on-canvas calibrated **Geodreieck / set square (`G`)** with sticky edge snapping, a draw-from-zero protractor mode, live `cm`/`°` HUD and two drag-to-rotate/resize knobs, `5 mm` **Graph-Paper Grid (`Shift+G`)**, Smart **Box Select (`B`)**, Object Lock, and customizable Keybinds
- **Non-rasterizing PDF annotation & export**: imports multi-page PDFs untouched as background layers, supports page extension (`FR-DOC-13`), and exports crisp vector PDFs preserving source `MediaBox`/`CropBox`/`/Rotate`/`/Annots`
- **Safe persistence**: atomic `.skrivelio` ZIP archives (with legacy `.techdoc` open support), `.bak` backups, 30 s autosave + crash recovery, and Recent Documents

---

## Prerequisites (Linux / Debian / Ubuntu / Linux Mint)

- **Rust toolchain** (`rustup` — Rust 1.85+)
- **GTK4, Pango, and Cairo dev libraries:**
  ```bash
  sudo apt install libgtk-4-dev libpango1.0-dev libcairo2-dev
  ```
- **Node.js ≥ 20** (for offline MathJax v3 LaTeX → SVG rendering)
- **DejaVu fonts** (usually pre-installed: `sudo apt install fonts-dejavu-core`)

---

## Setup & Build

```bash
# 1. Install offline MathJax v3 dependencies
(cd mathsvc && npm ci)

# 2. Download prebuilt libpdfium.so into ./lib/
./scripts/fetch-pdfium.sh

# 3. Run in release mode
cargo run --release -p skrivelio-app

# Or install into ~/.local/bin/skrivelio + desktop entry & .skrivelio MIME type:
./packaging/install.sh
```

## Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

---

## Workspace Structure

| Crate | Role |
|---|---|
| `crates/skrivelio-core` | Pure-Rust document model, geometry, canonical v1 `.skrivelio`/`.techdoc` JSON/ZIP persistence, undo/coalescing (zero GUI deps) |
| `crates/skrivelio-math` | Persistent Node MathJax v3 stdio client, SVG baseline metrics, LRU/disk cache, `resvg` (zero GTK deps) |
| `crates/skrivelio-pdf` | `lopdf` inspection & non-rasterizing Form XObject merge, `krilla` vector export, `pdfium-render` rasterization (zero GTK deps) |
| `crates/skrivelio-render` | Cairo/Pango vector canvas layout & painting, LRU page cache, cached drag base, single-thread PDFium worker (zero GTK deps) |
| `crates/skrivelio-app` | GTK 4.14 GPU-composited `CanvasWidget`, tools, editors, sidebars, keybind editor, dialogs, CLI (`--export-pdf`, `--render-smoke`) |

---

## Default Shortcuts (Customizable via `File ▾ → Keybinds…`)

| Action | Shortcut |
|---|---|
| Select / Box Select / Text / Inline Math | `V` / `B` / `T` / `M` |
| Pen / Line / Arrow / Rect / Ellipse / Eq Table | `P` / `L` / `A` / `R` / `E` / `Q` |
| Set Square (Geodreieck) / Graph Grid | `G` / `Shift+G` |
| One-shot Set Square Draw | `Ctrl+G` |
| Insert Inline Math (in text) | `Ctrl+M` |
| Insert Image / Crop | `Ctrl+Shift+I` |
| Lock Selected Object | `Ctrl+Shift+L` |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Shift+Z` |
| New / Open / Save / Save As / Export PDF | `Ctrl+N` / `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` / `Ctrl+E` |
| Zoom In / Out / Reset | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` |
| Toggle Pages / Properties | `F9` / `F10` |

## Documentation

- [Canvas tools](docs/tools.md) — tool behavior, snapping, and the precision set square

## License

MIT — see [LICENSE](LICENSE).
