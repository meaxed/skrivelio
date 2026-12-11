//! SVG parsing and rasterization helpers (no GUI dependencies).
//!
//! MathJax SVGs are self-contained paths, so they can be rendered either with `resvg` at the exact
//! target device size or traversed into another vector backend. This module exposes both the parsed
//! [`usvg`] tree and a premultiplied BGRA buffer suitable for Cairo `ARGB32` surfaces.

use crate::error::MathError;
use tiny_skia::Pixmap;

/// Parse an SVG into a `usvg` tree.
pub fn svg_tree(svg: &str) -> Result<usvg::Tree, MathError> {
    let options = usvg::Options::default();
    usvg::Tree::from_str(svg, &options).map_err(|error| MathError::Svg(error.to_string()))
}

/// Render an SVG into a premultiplied RGBA pixmap at the given pixel size (aspect preserved).
pub fn render_svg_pixmap(svg: &str, width_px: u32, height_px: u32) -> Result<Pixmap, MathError> {
    let tree = svg_tree(svg)?;
    let mut pixmap = Pixmap::new(width_px.max(1), height_px.max(1))
        .ok_or_else(|| MathError::Svg("cannot allocate pixmap".to_string()))?;
    let source = tree.size();
    let source_width = f64::from(source.width());
    let source_height = f64::from(source.height());
    if source_width <= 0.0 || source_height <= 0.0 {
        return Err(MathError::Svg("empty SVG size".to_string()));
    }
    let scale = (pixmap.width() as f64 / source_width).min(pixmap.height() as f64 / source_height);
    let offset_x = (pixmap.width() as f64 - source_width * scale) / 2.0;
    let offset_y = (pixmap.height() as f64 - source_height * scale) / 2.0;
    let transform = tiny_skia::Transform::from_scale(scale as f32, scale as f32)
        .post_translate(offset_x as f32, offset_y as f32);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok(pixmap)
}

/// Render an SVG to premultiplied RGBA bytes (row-major, top-down).
pub fn render_svg_rgba(svg: &str, width_px: u32, height_px: u32) -> Result<Vec<u8>, MathError> {
    Ok(render_svg_pixmap(svg, width_px, height_px)?.data().to_vec())
}

/// Render an SVG to premultiplied BGRA bytes, the native byte order of Cairo `ARGB32` surfaces on
/// little-endian machines.
pub fn render_svg_bgra(svg: &str, width_px: u32, height_px: u32) -> Result<Vec<u8>, MathError> {
    let mut rgba = render_svg_rgba(svg, width_px, height_px)?;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(rgba)
}

/// Render an SVG to an encoded PNG.
pub fn render_svg_png(svg: &str, width_px: u32, height_px: u32) -> Result<Vec<u8>, MathError> {
    let pixmap = render_svg_pixmap(svg, width_px, height_px)?;
    pixmap
        .encode_png()
        .map_err(|error| MathError::Png(error.to_string()))
}

/// Re-exported SVG parser version used by callers that trace paths directly.
pub use usvg;

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect x="10" y="10" width="80" height="80" fill="black"/></svg>"#;
    const EMPTY_PATH_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><g fill="black"><path d=""/><rect x="10" y="10" width="80" height="80"/></g></svg>"#;

    #[test]
    fn renders_rgba_and_bgra() {
        let rgba = render_svg_rgba(SVG, 50, 50).unwrap();
        assert_eq!(rgba.len(), 50 * 50 * 4);
        assert!(rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
        let bgra = render_svg_bgra(SVG, 50, 50).unwrap();
        assert_eq!(bgra.len(), rgba.len());
    }

    #[test]
    fn empty_mathjax_path_does_not_fail() {
        let pixmap = render_svg_pixmap(EMPTY_PATH_SVG, 32, 32).unwrap();
        assert_eq!(pixmap.width(), 32);
        assert_eq!(pixmap.height(), 32);
    }

    #[test]
    fn png_encoding_works() {
        let png = render_svg_png(SVG, 16, 16).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn invalid_svg_is_an_error() {
        assert!(render_svg_rgba("<not-svg", 10, 10).is_err());
    }
}
