//! Exact-size floating-point vector PDF overlay generation with `krilla`.
//!
//! Overlays use top-left, y-down page coordinates (identical to `skrivelio-core` and the `krilla`
//! `Surface` API): `y = 0` is the top edge and `y = height` the bottom edge. MathJax SVGs are
//! converted to vector paths (no raster Image XObjects).

use crate::error::PdfError;
use krilla::color::rgb;
use krilla::geom::{PathBuilder, Point, Size, Transform};

use krilla::image::Image;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, FillRule, LineCap, LineJoin, Stroke, StrokeDash};
use krilla::surface::Surface;
use krilla::text::{Font, TextDirection};
use krilla::Document;
use krilla_svg::{SurfaceExt, SvgSettings};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Default embedded-text font on Linux Mint.
const DEFAULT_FONT_PATH: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf";
/// Fallback sans font.
const FALLBACK_FONT_PATH: &str = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf";

/// Stroke styling for an exported vector path.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
    /// RGB stroke colour.
    pub color: [u8; 3],
    /// Stroke width in points.
    pub width: f64,
    /// Optional dash array in points.
    pub dash: Option<Vec<f64>>,
    /// Round caps and joins for freehand strokes.
    pub round: bool,
}

#[derive(Clone, Debug)]
enum Op {
    PushTransform([f32; 6]),
    PushOpacity(f32),
    Pop,
    Path {
        points: Vec<(f64, f64)>,
        close: bool,
        stroke: Option<StrokeStyle>,
        fill: Option<[u8; 3]>,
    },
    Line {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        color: [u8; 3],
        width: f64,
    },
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        stroke: Option<[u8; 3]>,
        fill: Option<[u8; 3]>,
        line_width: f64,
    },
    Text {
        x: f64,
        y: f64,
        text: String,
        size: f64,
        color: [u8; 3],
        family: String,
        bold: bool,
        italic: bool,
    },
    Svg {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        svg: String,
    },
    Image {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        width_px: u32,
        height_px: u32,
        rgba: Vec<u8>,
    },
    EncodedImage {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        image: Image,
    },
}

/// A vector overlay page.
#[derive(Clone, Debug)]
pub struct Overlay {
    width_pt: f64,
    height_pt: f64,
    font_path: Option<PathBuf>,
    ops: Vec<Op>,
}

impl Overlay {
    /// Create a new overlay with the exact visual page size in points.
    pub fn new(width_pt: f64, height_pt: f64) -> Result<Self, PdfError> {
        if !width_pt.is_finite() || !height_pt.is_finite() || width_pt <= 0.0 || height_pt <= 0.0 {
            return Err(PdfError::Invalid(format!(
                "invalid overlay size {width_pt}x{height_pt} pt"
            )));
        }
        Ok(Self {
            width_pt,
            height_pt,
            font_path: None,
            ops: Vec::new(),
        })
    }

    /// Exact overlay width in points.
    #[must_use]
    pub fn width_pt(&self) -> f64 {
        self.width_pt
    }

    /// Exact overlay height in points.
    #[must_use]
    pub fn height_pt(&self) -> f64 {
        self.height_pt
    }

    /// Override the font used for embedded text.
    #[must_use]
    pub fn with_font_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.font_path = Some(path.into());
        self
    }

    /// Draw a vector line.
    pub fn add_line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, color: [u8; 3], width: f64) {
        self.ops.push(Op::Line {
            x1,
            y1,
            x2,
            y2,
            color,
            width,
        });
    }

    /// Draw a rectangle with optional stroke and fill.
    #[allow(clippy::too_many_arguments)]
    pub fn add_rect(
        &mut self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        stroke: Option<[u8; 3]>,
        fill: Option<[u8; 3]>,
        line_width: f64,
    ) {
        self.ops.push(Op::Rect {
            x,
            y,
            width,
            height,
            stroke,
            fill,
            line_width,
        });
    }

    /// Draw a generic vector path with optional stroke and fill.
    pub fn add_path(
        &mut self,
        points: &[(f64, f64)],
        close: bool,
        stroke: Option<StrokeStyle>,
        fill: Option<[u8; 3]>,
    ) {
        if points.len() < 2 {
            return;
        }
        self.ops.push(Op::Path {
            points: points.to_vec(),
            close,
            stroke,
            fill,
        });
    }

    /// Push a PDF affine transform `[a, b, c, d, e, f]`.
    pub fn push_transform(&mut self, matrix: [f32; 6]) {
        self.ops.push(Op::PushTransform(matrix));
    }

    /// Push a constant group opacity (`0..=1`).
    pub fn push_opacity(&mut self, opacity: f32) {
        self.ops.push(Op::PushOpacity(opacity.clamp(0.0, 1.0)));
    }

    /// Pop the most recent transform/opacity group.
    pub fn pop(&mut self) {
        self.ops.push(Op::Pop);
    }

    /// Draw embedded text at a top-left, y-down baseline position.
    pub fn add_text(&mut self, x: f64, y: f64, text: impl Into<String>, size: f64, color: [u8; 3]) {
        self.add_text_styled(x, y, text, size, color, "", false, false);
    }

    /// Draw embedded text using a font family/weight/slant variant.
    #[allow(clippy::too_many_arguments)]
    pub fn add_text_styled(
        &mut self,
        x: f64,
        y: f64,
        text: impl Into<String>,
        size: f64,
        color: [u8; 3],
        family: &str,
        bold: bool,
        italic: bool,
    ) {
        self.ops.push(Op::Text {
            x,
            y,
            text: text.into(),
            size,
            color,
            family: family.to_string(),
            bold,
            italic,
        });
    }

    /// Draw a MathJax expression at its true baseline, using the expression's metrics.
    pub fn add_math_expression(
        &mut self,
        expression: &skrivelio_math::MathExpression,
        x: f64,
        baseline_y: f64,
        em_pt: f64,
        color: [u8; 3],
    ) -> Result<(), PdfError> {
        let width = expression.metrics.width_at(em_pt);
        let ascent = expression.metrics.ascent_at(em_pt);
        let height = expression.metrics.height_at(em_pt);
        let hex = format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2]);
        let svg = expression.svg.replace("currentColor", &hex);
        self.add_svg(x, baseline_y - ascent, width, height, svg);
        Ok(())
    }

    /// Draw a MathJax SVG as vector paths in the given box (top-left, y-down origin).
    pub fn add_svg(&mut self, x: f64, y: f64, width: f64, height: f64, svg: impl Into<String>) {
        self.ops.push(Op::Svg {
            x,
            y,
            width,
            height,
            svg: svg.into(),
        });
    }

    /// Draw an RGBA image losslessly in the given box (top-left, y-down origin).
    #[allow(clippy::too_many_arguments)]
    pub fn add_image_rgba(
        &mut self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        width_px: u32,
        height_px: u32,
        rgba: Vec<u8>,
    ) -> Result<(), PdfError> {
        if width_px == 0
            || height_px == 0
            || rgba.len() != width_px as usize * height_px as usize * 4
        {
            return Err(PdfError::Image(format!(
                "invalid RGBA image {width_px}x{height_px} ({} bytes)",
                rgba.len()
            )));
        }
        self.ops.push(Op::Image {
            x,
            y,
            width,
            height,
            width_px,
            height_px,
            rgba,
        });
        Ok(())
    }

    /// Embed an original PNG stream losslessly (no RGBA re-encode).
    pub fn add_image_png(
        &mut self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        data: Vec<u8>,
    ) -> Result<(), PdfError> {
        let image = Image::from_png(data.into(), true).map_err(PdfError::Image)?;
        self.ops.push(Op::EncodedImage {
            x,
            y,
            width,
            height,
            image,
        });
        Ok(())
    }

    /// Embed an original JPEG stream losslessly (no RGBA re-encode).
    pub fn add_image_jpeg(
        &mut self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        data: Vec<u8>,
    ) -> Result<(), PdfError> {
        let image = Image::from_jpeg(data.into(), true).map_err(PdfError::Image)?;
        self.ops.push(Op::EncodedImage {
            x,
            y,
            width,
            height,
            image,
        });
        Ok(())
    }

    /// Generate the overlay PDF bytes.
    pub fn finish(self) -> Result<Vec<u8>, PdfError> {
        let mut document = Document::new();
        let settings = PageSettings::from_wh(self.width_pt as f32, self.height_pt as f32)
            .ok_or_else(|| PdfError::Invalid("invalid overlay page size".to_string()))?;
        let mut page = document.start_page_with(settings);
        let needs_font = self.ops.iter().any(|op| matches!(op, Op::Text { .. }));
        let mut fonts = if needs_font {
            Some(FontBook::new(self.font_path.as_deref()))
        } else {
            None
        };
        {
            let mut surface = page.surface();
            for op in &self.ops {
                draw_op(&mut surface, op, fonts.as_mut())?;
            }
            surface.finish();
        }
        page.finish();
        document
            .finish()
            .map_err(|error| PdfError::Krilla(error.to_string()))
    }
}

fn draw_op(
    surface: &mut Surface<'_>,
    op: &Op,
    mut fonts: Option<&mut FontBook>,
) -> Result<(), PdfError> {
    match op {
        Op::PushTransform([a, b, c, d, e, f]) => {
            surface.push_transform(&Transform::from_row(*a, *b, *c, *d, *e, *f));
        }
        Op::PushOpacity(opacity) => {
            surface.push_opacity(NormalizedF32::new(*opacity).unwrap_or(NormalizedF32::ONE));
        }
        Op::Pop => surface.pop(),
        Op::Path {
            points,
            close,
            stroke: stroke_style,
            fill,
        } => {
            let mut builder = PathBuilder::new();
            let (first, rest) = points.split_first().expect("path has points");
            builder.move_to(first.0 as f32, first.1 as f32);
            for point in rest {
                builder.line_to(point.0 as f32, point.1 as f32);
            }
            if *close {
                builder.close();
            }
            let path = builder
                .finish()
                .ok_or_else(|| PdfError::Invalid("invalid vector path".to_string()))?;
            surface.set_fill(fill.map(fill_color));
            surface.set_stroke(stroke_style.as_ref().map(styled_stroke));
            surface.draw_path(&path);
            surface.set_fill(None);
            surface.set_stroke(None);
        }
        Op::Line {
            x1,
            y1,
            x2,
            y2,
            color,
            width,
        } => {
            let mut builder = PathBuilder::new();
            builder.move_to(*x1 as f32, *y1 as f32);
            builder.line_to(*x2 as f32, *y2 as f32);
            let path = builder
                .finish()
                .ok_or_else(|| PdfError::Invalid("invalid line path".to_string()))?;
            surface.set_fill(None);
            surface.set_stroke(Some(stroke(*color, *width)));
            surface.draw_path(&path);
            surface.set_stroke(None);
        }
        Op::Rect {
            x,
            y,
            width,
            height,
            stroke: stroke_color,
            fill,
            line_width,
        } => {
            let mut builder = PathBuilder::new();
            builder.move_to(*x as f32, *y as f32);
            builder.line_to((*x + *width) as f32, *y as f32);
            builder.line_to((*x + *width) as f32, (*y + *height) as f32);
            builder.line_to(*x as f32, (*y + *height) as f32);
            builder.close();
            let path = builder
                .finish()
                .ok_or_else(|| PdfError::Invalid("invalid rectangle path".to_string()))?;
            surface.set_fill(fill.map(fill_color));
            surface.set_stroke(stroke_color.map(|color| stroke(color, *line_width)));
            surface.draw_path(&path);
            surface.set_fill(None);
            surface.set_stroke(None);
        }
        Op::Text {
            x,
            y,
            text,
            size,
            color,
            family,
            bold,
            italic,
        } => {
            let font = fonts
                .as_mut()
                .ok_or_else(|| PdfError::Font("no font book loaded".to_string()))?
                .font(family, *bold, *italic)?;
            surface.set_fill(Some(fill_color(*color)));
            surface.set_stroke(None);
            surface.draw_text(
                Point::from_xy(*x as f32, *y as f32),
                font,
                *size as f32,
                text,
                false,
                TextDirection::Auto,
            );
            surface.set_fill(None);
        }
        Op::Svg {
            x,
            y,
            width,
            height,
            svg,
        } => {
            let options = usvg::Options::default();
            let tree = usvg::Tree::from_str(svg, &options)
                .map_err(|error| PdfError::Svg(error.to_string()))?;
            let size = Size::from_wh(*width as f32, *height as f32)
                .ok_or_else(|| PdfError::Svg("invalid SVG target size".to_string()))?;
            surface.push_transform(&Transform::from_translate(*x as f32, *y as f32));
            surface
                .draw_svg(
                    &tree,
                    size,
                    SvgSettings {
                        embed_text: false,
                        filter_scale: 1.0,
                    },
                )
                .ok_or_else(|| PdfError::Svg("krilla-svg could not draw expression".to_string()))?;
            surface.pop();
        }
        Op::Image {
            x,
            y,
            width,
            height,
            width_px,
            height_px,
            rgba,
        } => {
            let image = Image::from_rgba8(rgba.clone(), *width_px, *height_px);
            let size = Size::from_wh(*width as f32, *height as f32)
                .ok_or_else(|| PdfError::Image("invalid image size".to_string()))?;
            surface.push_transform(&Transform::from_translate(*x as f32, *y as f32));
            surface.draw_image(image, size);
            surface.pop();
        }
        Op::EncodedImage {
            x,
            y,
            width,
            height,
            image,
        } => {
            let size = Size::from_wh(*width as f32, *height as f32)
                .ok_or_else(|| PdfError::Image("invalid image size".to_string()))?;
            surface.push_transform(&Transform::from_translate(*x as f32, *y as f32));
            surface.draw_image(image.clone(), size);
            surface.pop();
        }
    }
    Ok(())
}

fn fill_color(color: [u8; 3]) -> Fill {
    Fill {
        paint: rgb::Color::new(color[0], color[1], color[2]).into(),
        opacity: NormalizedF32::ONE,
        rule: FillRule::NonZero,
    }
}

fn stroke(color: [u8; 3], width: f64) -> Stroke {
    styled_stroke(&StrokeStyle {
        color,
        width,
        dash: None,
        round: false,
    })
}

fn styled_stroke(style: &StrokeStyle) -> Stroke {
    let (line_cap, line_join) = if style.round {
        (LineCap::Round, LineJoin::Round)
    } else {
        (LineCap::Butt, LineJoin::Miter)
    };
    Stroke {
        paint: rgb::Color::new(style.color[0], style.color[1], style.color[2]).into(),
        width: style.width as f32,
        miter_limit: 4.0,
        line_cap,
        line_join,
        opacity: NormalizedF32::ONE,
        dash: style.dash.as_ref().map(|dash| StrokeDash {
            array: dash.iter().map(|value| *value as f32).collect(),
            offset: 0.0,
        }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FontKind {
    Serif,
    Sans,
    Mono,
}

struct FontBook {
    custom: Option<PathBuf>,
    cache: HashMap<(FontKind, bool, bool), Font>,
}

impl FontBook {
    fn new(custom: Option<&Path>) -> Self {
        Self {
            custom: custom.map(Path::to_path_buf),
            cache: HashMap::new(),
        }
    }

    fn font(&mut self, family: &str, bold: bool, italic: bool) -> Result<Font, PdfError> {
        let kind = font_kind(family);
        let key = (kind, bold, italic);
        if let Some(font) = self.cache.get(&key) {
            return Ok(font.clone());
        }
        let mut candidates = Vec::new();
        if kind == FontKind::Serif && !bold && !italic {
            if let Some(custom) = &self.custom {
                candidates.push(custom.clone());
            }
        }
        candidates.extend(font_paths_for_style(family, bold, italic));
        for candidate in candidates {
            if candidate.is_file() {
                let data = std::fs::read(&candidate)?;
                if let Some(font) = Font::new(data.into(), 0) {
                    self.cache.insert(key, font.clone());
                    return Ok(font);
                }
            }
        }
        Err(PdfError::Font(format!(
            "no DejaVu font variant found for {kind:?} bold={bold} italic={italic}"
        )))
    }
}

fn font_kind(family: &str) -> FontKind {
    let family = family.to_ascii_lowercase();
    if family.contains("mono") || family.contains("courier") || family.contains("code") {
        FontKind::Mono
    } else if family.contains("sans") {
        FontKind::Sans
    } else {
        FontKind::Serif
    }
}

pub(crate) fn font_paths_for_style(family: &str, bold: bool, italic: bool) -> Vec<PathBuf> {
    let kind = font_kind(family);
    let mut paths = font_variant_paths(kind, bold, italic);
    let default = PathBuf::from(DEFAULT_FONT_PATH);
    let fallback = PathBuf::from(FALLBACK_FONT_PATH);
    if !paths.contains(&default) {
        paths.push(default);
    }
    if !paths.contains(&fallback) {
        paths.push(fallback);
    }
    paths
}

fn font_variant_paths(kind: FontKind, bold: bool, italic: bool) -> Vec<PathBuf> {
    let dir = Path::new("/usr/share/fonts/truetype/dejavu");
    let name = match (kind, bold, italic) {
        (FontKind::Serif, false, false) => "DejaVuSerif.ttf",
        (FontKind::Serif, true, false) => "DejaVuSerif-Bold.ttf",
        (FontKind::Serif, false, true) => "DejaVuSerif-Italic.ttf",
        (FontKind::Serif, true, true) => "DejaVuSerif-BoldItalic.ttf",
        (FontKind::Sans, false, false) => "DejaVuSans.ttf",
        (FontKind::Sans, true, false) => "DejaVuSans-Bold.ttf",
        (FontKind::Sans, false, true) => "DejaVuSans-Oblique.ttf",
        (FontKind::Sans, true, true) => "DejaVuSans-BoldOblique.ttf",
        (FontKind::Mono, false, false) => "DejaVuSansMono.ttf",
        (FontKind::Mono, true, false) => "DejaVuSansMono-Bold.ttf",
        (FontKind::Mono, false, true) => "DejaVuSansMono-Oblique.ttf",
        (FontKind::Mono, true, true) => "DejaVuSansMono-BoldOblique.ttf",
    };
    let mut paths = vec![dir.join(name)];
    if bold || italic {
        let base = match kind {
            FontKind::Serif => "DejaVuSerif.ttf",
            FontKind::Sans => "DejaVuSans.ttf",
            FontKind::Mono => "DejaVuSansMono.ttf",
        };
        paths.push(dir.join(base));
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::info::{inspect_pdf_bytes, PdfPageInfo};

    #[test]
    fn overlay_page_has_exact_size_and_no_images() {
        let mut overlay = Overlay::new(300.5, 200.25).unwrap();
        overlay.add_line(10.0, 10.0, 290.0, 190.0, [255, 0, 0], 1.5);
        overlay.add_rect(20.0, 20.0, 30.0, 10.0, Some([0, 0, 0]), None, 1.0);
        overlay.add_text(40.0, 40.0, "Gate 2", 12.0, [0, 0, 0]);
        overlay.add_svg(
            80.0,
            80.0,
            60.0,
            20.0,
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 40"><path d="M0 0 L100 40 L0 40 Z" fill="black"/></svg>"#,
        );
        let bytes = overlay.finish().unwrap();
        let info = inspect_pdf_bytes(&bytes).unwrap();
        let page: &PdfPageInfo = info.page(0).unwrap();
        assert!((page.media_box.width() - 300.5).abs() < 0.001);
        assert!((page.media_box.height() - 200.25).abs() < 0.001);
        assert!(page.image_xobjects.is_empty(), "SVG/text must stay vector");
        assert!(page.content_bytes > 0);
    }
}
