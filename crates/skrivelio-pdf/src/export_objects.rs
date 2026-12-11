//! Vector export of every persisted object type into a `krilla` overlay page.
//!
//! Text and inline/equation MathJax SVGs stay vector (no raster Image XObjects). Raster images are
//! embedded losslessly after crop.

use crate::error::PdfError;
use crate::overlay::{font_paths_for_style, Overlay, StrokeStyle};
use image::GenericImageView;
use skrivelio_core::equations::{effective_tags, padded_rows};
use skrivelio_core::model::{
    EquationBlockObject, ImageObject, LineObject, Object, Page, ShapeObject, StrokeObject,
    TextBoxObject,
};
use skrivelio_core::text_model::{Run, RunStyle};
use skrivelio_core::Asset;
use skrivelio_math::MathClient;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone)]
struct TextStyle {
    size: f64,
    color: [u8; 3],
    underline: bool,
    baseline: String,
    family: String,
    bold: bool,
    italic: bool,
}

impl TextStyle {
    fn resolve(base: &RunStyle, run: &RunStyle) -> Self {
        Self {
            size: run.size_pt.or(base.size_pt).unwrap_or(12.0),
            color: parse_color(
                run.color
                    .as_deref()
                    .or(base.color.as_deref())
                    .unwrap_or("#000000"),
            ),
            underline: run.underline.or(base.underline).unwrap_or(false),
            baseline: run
                .baseline
                .clone()
                .or_else(|| base.baseline.clone())
                .unwrap_or_else(|| "normal".to_string()),
            family: run
                .family
                .clone()
                .or_else(|| base.family.clone())
                .unwrap_or_else(|| "DejaVu Serif".to_string()),
            bold: run.bold.or(base.bold).unwrap_or(false),
            italic: run.italic.or(base.italic).unwrap_or(false),
        }
    }

    fn is_monospace(&self) -> bool {
        let family = self.family.to_ascii_lowercase();
        family.contains("mono") || family.contains("courier") || family.contains("code")
    }
}

fn approximate_char_width(ch: char, style: &TextStyle) -> f64 {
    if style.is_monospace() {
        return style.size * 0.60;
    }
    let factor = match ch {
        ' ' => 0.28,
        'i' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 0.30,
        'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' => 0.38,
        'm' | 'w' | 'M' | 'W' => 0.82,
        'A'..='Z' => 0.66,
        '0'..='9' => 0.58,
        _ => 0.52,
    };
    style.size * factor
}

#[derive(Clone)]
struct Token {
    text: String,
    math: Option<skrivelio_math::MathExpression>,
    width: f64,
    style: TextStyle,
}

impl Token {
    fn text_width(&self) -> f64 {
        self.width
    }
}

fn parse_color(value: &str) -> [u8; 3] {
    let value = value.trim_start_matches('#');
    if value.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&value[0..2], 16),
            u8::from_str_radix(&value[2..4], 16),
            u8::from_str_radix(&value[4..6], 16),
        ) {
            return [r, g, b];
        }
    }
    [0, 0, 0]
}

fn dash_array(dash: &str) -> Option<Vec<f64>> {
    match dash {
        "dash" => Some(vec![6.0, 4.0]),
        "dot" => Some(vec![1.0, 3.0]),
        _ => None,
    }
}

fn push_object_transform(overlay: &mut Overlay, rotation: f64, cx: f64, cy: f64) {
    if rotation.abs() <= 1e-9 {
        return;
    }
    let theta = rotation.to_radians();
    let (sin, cos) = theta.sin_cos();
    let a = cos;
    let b = sin;
    let c = -sin;
    let d = cos;
    let e = cx - a * cx - c * cy;
    let f = cy - b * cx - d * cy;
    overlay.push_transform([a as f32, b as f32, c as f32, d as f32, e as f32, f as f32]);
}

fn with_object_context(
    overlay: &mut Overlay,
    object: &Object,
    draw: impl FnOnce(&mut Overlay) -> Result<(), PdfError>,
) -> Result<(), PdfError> {
    let opacity = object.opacity().clamp(0.0, 1.0);
    let opacity_pushed = opacity < 1.0 - 1e-9;
    if opacity_pushed {
        overlay.push_opacity(opacity as f32);
    }
    let transform_pushed = object.box_geometry().is_some_and(|geometry| {
        push_object_transform(
            overlay,
            geometry.rotation,
            geometry.rect.x + geometry.rect.w / 2.0,
            geometry.rect.y + geometry.rect.h / 2.0,
        );
        geometry.rotation.abs() > 1e-9
    });
    draw(overlay)?;
    if transform_pushed {
        overlay.pop();
    }
    if opacity_pushed {
        overlay.pop();
    }
    Ok(())
}

/// Render one page's objects into a vector overlay PDF at its exact visual size.
pub fn export_page_overlay(
    page: &Page,
    assets: &BTreeMap<String, Asset>,
    math: &mut MathClient,
) -> Result<Vec<u8>, PdfError> {
    export_page_overlay_sized(page, assets, math, page.size_pt())
}

/// Render one page's objects into a vector overlay PDF at an explicit visual size in points.
pub fn export_page_overlay_sized(
    page: &Page,
    assets: &BTreeMap<String, Asset>,
    math: &mut MathClient,
    (width, height): (f64, f64),
) -> Result<Vec<u8>, PdfError> {
    let mut overlay = Overlay::new(width, height)?;
    for object in &page.objects {
        with_object_context(&mut overlay, object, |overlay| match object {
            Object::Rect(shape) => {
                export_shape(overlay, shape, false);
                Ok(())
            }
            Object::Ellipse(shape) => {
                export_shape(overlay, shape, true);
                Ok(())
            }
            Object::Line(line) => {
                export_line(overlay, line);
                Ok(())
            }
            Object::Arrow(line) => {
                export_line(overlay, line);
                Ok(())
            }
            Object::Stroke(stroke) => {
                export_stroke(overlay, stroke);
                Ok(())
            }
            Object::Image(image) => export_image(overlay, image, assets),
            Object::TextBox(text) => export_text_box(overlay, text, math),
            Object::EquationBlock(block) => export_equation_block(overlay, block, math),
        })?;
    }
    overlay.finish()
}

fn export_shape(overlay: &mut Overlay, shape: &ShapeObject, ellipse: bool) {
    let rect = shape.geometry.rect;
    let y = rect.y;
    let stroke = (shape.stroke_width_pt > 0.0).then(|| StrokeStyle {
        color: parse_color(&shape.stroke_color),
        width: shape.stroke_width_pt,
        dash: dash_array(&shape.dash),
        round: false,
    });
    let fill = (shape.fill != "none").then(|| parse_color(&shape.fill));
    if ellipse {
        let mut points = Vec::with_capacity(64);
        let cx = rect.x + rect.w / 2.0;
        let cy = rect.y + rect.h / 2.0;
        let rx = rect.w / 2.0;
        let ry = rect.h / 2.0;
        for index in 0..64 {
            let angle = std::f64::consts::TAU * f64::from(index) / 64.0;
            points.push((cx + rx * angle.cos(), cy + ry * angle.sin()));
        }
        overlay.add_path(&points, true, stroke, fill);
    } else {
        let points = [
            (rect.x, y),
            (rect.x + rect.w, y),
            (rect.x + rect.w, y + rect.h),
            (rect.x, y + rect.h),
        ];
        overlay.add_path(&points, true, stroke, fill);
    }
}

fn arrow_head(
    overlay: &mut Overlay,
    tip: (f64, f64),
    from: (f64, f64),
    color: [u8; 3],
    width: f64,
) {
    let dx = tip.0 - from.0;
    let dy = tip.1 - from.1;
    let distance = dx.hypot(dy);
    if distance < 1e-6 {
        return;
    }
    let ux = dx / distance;
    let uy = dy / distance;
    let length = 6.0_f64.max(width * 4.0);
    let back = (tip.0 - length * ux, tip.1 - length * uy);
    let half = length * 24.0_f64.to_radians().sin();
    let left = (back.0 - uy * half, back.1 + ux * half);
    let right = (back.0 + uy * half, back.1 - ux * half);
    overlay.add_path(&[tip, left, right], true, None, Some(color));
}

fn export_line(overlay: &mut Overlay, line: &LineObject) {
    let p1 = (line.p1.x, line.p1.y);
    let p2 = (line.p2.x, line.p2.y);
    let color = parse_color(&line.color);
    let stroke = StrokeStyle {
        color,
        width: line.width_pt,
        dash: dash_array(&line.dash),
        round: false,
    };
    overlay.add_path(&[p1, p2], false, Some(stroke), None);
    if line.head_end != "none" {
        arrow_head(overlay, p2, p1, color, line.width_pt);
    }
    if line.head_start != "none" {
        arrow_head(overlay, p1, p2, color, line.width_pt);
    }
}

fn export_stroke(overlay: &mut Overlay, stroke: &StrokeObject) {
    let points: Vec<(f64, f64)> = stroke
        .points
        .iter()
        .map(|point| (point.x, point.y))
        .collect();
    overlay.add_path(
        &points,
        false,
        Some(StrokeStyle {
            color: parse_color(&stroke.color),
            width: stroke.width_pt,
            dash: None,
            round: true,
        }),
        None,
    );
}

fn export_image(
    overlay: &mut Overlay,
    image: &ImageObject,
    assets: &BTreeMap<String, Asset>,
) -> Result<(), PdfError> {
    let asset = assets
        .get(&image.asset)
        .ok_or_else(|| PdfError::Image(format!("missing asset {}", image.asset)))?;
    let rect = image.geometry.rect;
    if image.crop == [0.0, 0.0, 1.0, 1.0] {
        let extension = asset.extension.to_ascii_lowercase();
        let passed_through = match extension.as_str() {
            "png" => overlay
                .add_image_png(rect.x, rect.y, rect.w, rect.h, asset.data.clone())
                .is_ok(),
            "jpg" | "jpeg" => overlay
                .add_image_jpeg(rect.x, rect.y, rect.w, rect.h, asset.data.clone())
                .is_ok(),
            _ => false,
        };
        if passed_through {
            return Ok(());
        }
    }
    let decoded = image::load_from_memory(&asset.data)
        .map_err(|error| PdfError::Image(format!("cannot decode image: {error}")))?;
    let (width_px, height_px) = decoded.dimensions();
    let [left, top, right, bottom] = image.crop;
    let x0 = (left * f64::from(width_px))
        .round()
        .clamp(0.0, f64::from(width_px)) as u32;
    let y0 = (top * f64::from(height_px))
        .round()
        .clamp(0.0, f64::from(height_px)) as u32;
    let x1 = (right * f64::from(width_px))
        .round()
        .clamp(f64::from(x0), f64::from(width_px)) as u32;
    let y1 = (bottom * f64::from(height_px))
        .round()
        .clamp(f64::from(y0), f64::from(height_px)) as u32;
    if x1 <= x0 || y1 <= y0 {
        return Ok(());
    }
    let rgba = decoded.to_rgba8();
    let mut cropped = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 4) as usize);
    for y in y0..y1 {
        let row = &rgba.as_raw()[((y * width_px + x0) * 4) as usize..];
        cropped.extend_from_slice(&row[..((x1 - x0) * 4) as usize]);
    }
    overlay.add_image_rgba(rect.x, rect.y, rect.w, rect.h, x1 - x0, y1 - y0, cropped)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FontKey {
    family: String,
    bold: bool,
    italic: bool,
}

struct FontMetrics {
    ascent_pt: f64,
    natural_height_pt: f64,
}

struct TextMeasurer {
    font_data: HashMap<FontKey, Option<Vec<u8>>>,
    char_widths: HashMap<(FontKey, char), f64>,
    font_metrics: HashMap<FontKey, Option<(f64, f64)>>,
}

impl TextMeasurer {
    fn new() -> Self {
        Self {
            font_data: HashMap::new(),
            char_widths: HashMap::new(),
            font_metrics: HashMap::new(),
        }
    }

    /// Real TrueType ascent and natural line height (ascent + descent) for a style's size.
    fn metrics(&mut self, style: &TextStyle) -> FontMetrics {
        let key = FontKey {
            family: style.family.to_ascii_lowercase(),
            bold: style.bold,
            italic: style.italic,
        };
        if !self.font_metrics.contains_key(&key) {
            let data = self.font_data.entry(key.clone()).or_insert_with(|| {
                font_paths_for_style(&style.family, style.bold, style.italic)
                    .into_iter()
                    .find_map(|path| std::fs::read(path).ok())
            });
            let ratios = data.as_ref().and_then(|data| {
                let face = ttf_parser::Face::parse(data, 0).ok()?;
                let units = f64::from(face.units_per_em());
                if units <= 0.0 {
                    return None;
                }
                let ascent = f64::from(face.ascender());
                let descent = f64::from(face.descender());
                Some((ascent / units, (ascent - descent) / units))
            });
            self.font_metrics.insert(key.clone(), ratios);
        }
        let (ascent_ratio, natural_ratio) = self
            .font_metrics
            .get(&key)
            .copied()
            .flatten()
            .unwrap_or((0.8, 1.2));
        FontMetrics {
            ascent_pt: ascent_ratio * style.size,
            natural_height_pt: natural_ratio * style.size,
        }
    }

    fn measure(&mut self, text: &str, style: &TextStyle) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        let key = FontKey {
            family: style.family.to_ascii_lowercase(),
            bold: style.bold,
            italic: style.italic,
        };
        let mut total = 0.0;
        for ch in text.chars() {
            let char_key = (key.clone(), ch);
            if let Some(width) = self.char_widths.get(&char_key) {
                total += *width;
                continue;
            }
            let width = self.char_width(&key, ch, style);
            self.char_widths.insert(char_key, width);
            total += width;
        }
        total
    }

    fn char_width(&mut self, key: &FontKey, ch: char, style: &TextStyle) -> f64 {
        let data = self.font_data.entry(key.clone()).or_insert_with(|| {
            font_paths_for_style(&style.family, style.bold, style.italic)
                .into_iter()
                .find_map(|path| std::fs::read(path).ok())
        });
        data.as_ref().map_or_else(
            || approximate_char_width(ch, style),
            |data| {
                let Ok(face) = ttf_parser::Face::parse(data, 0) else {
                    return approximate_char_width(ch, style);
                };
                let units = f64::from(face.units_per_em());
                if units <= 0.0 {
                    return approximate_char_width(ch, style);
                }
                let glyph = face.glyph_index(ch).unwrap_or(ttf_parser::GlyphId(0));
                f64::from(face.glyph_hor_advance(glyph).unwrap_or(0)) / units * style.size
            },
        )
    }
}

fn text_tokens(text: &str, style: &TextStyle, measurer: &mut TextMeasurer) -> Vec<Token> {
    text.split_inclusive(' ')
        .filter(|piece| !piece.is_empty())
        .map(|piece| Token {
            text: piece.to_string(),
            math: None,
            width: measurer.measure(piece, style),
            style: style.clone(),
        })
        .collect()
}

fn math_token(
    tex: &str,
    display: bool,
    style: &TextStyle,
    math: &mut MathClient,
) -> Result<Token, PdfError> {
    let expression = math
        .expression(tex, display)
        .map_err(|error| PdfError::Invalid(error.to_string()))?;
    let width = expression.metrics.width_at(style.size);
    Ok(Token {
        text: String::new(),
        math: Some(expression),
        width,
        style: style.clone(),
    })
}

#[allow(clippy::too_many_arguments)]
fn draw_text_line(
    overlay: &mut Overlay,
    tokens: &[Token],
    x_start: f64,
    y_top: f64,
    max_width: f64,
    align: &str,
    line_height: f64,
    baseline_offset: f64,
) -> Result<f64, PdfError> {
    let width: f64 = tokens.iter().map(Token::text_width).sum();
    let offset = match align {
        "center" => (max_width - width).max(0.0) / 2.0,
        "right" => (max_width - width).max(0.0),
        _ => 0.0,
    };
    let baseline_y = y_top + baseline_offset;
    let mut x = x_start + offset;
    for token in tokens {
        let (size, baseline_adjust) = match token.style.baseline.as_str() {
            "sub" => (token.style.size * 0.75, token.style.size * 0.20),
            "sup" => (token.style.size * 0.75, -token.style.size * 0.33),
            _ => (token.style.size, 0.0),
        };
        let token_baseline = baseline_y + baseline_adjust;
        if let Some(expression) = &token.math {
            overlay.add_math_expression(
                expression,
                x,
                token_baseline,
                token.style.size,
                token.style.color,
            )?;
        } else {
            overlay.add_text_styled(
                x,
                token_baseline,
                token.text.clone(),
                size,
                token.style.color,
                &token.style.family,
                token.style.bold,
                token.style.italic,
            );
            if token.style.underline {
                overlay.add_path(
                    &[
                        (x, token_baseline + 1.5),
                        (x + token.width, token_baseline + 1.5),
                    ],
                    false,
                    Some(StrokeStyle {
                        color: token.style.color,
                        width: 0.6,
                        dash: None,
                        round: false,
                    }),
                    None,
                );
            }
        }
        x += token.width;
    }
    Ok(line_height)
}

fn export_text_box(
    overlay: &mut Overlay,
    text_box: &TextBoxObject,
    math: &mut MathClient,
) -> Result<(), PdfError> {
    let rect = text_box.geometry.rect;
    let padding = text_box.content.padding_pt;
    let max_width = (rect.w - 2.0 * padding).max(1.0);
    let mut measurer = TextMeasurer::new();
    let base_style = TextStyle::resolve(&text_box.content.default_style, &RunStyle::default());
    let base_metrics = measurer.metrics(&base_style);
    let mut y_top = rect.y + padding;
    for block in &text_box.content.blocks {
        let line_spacing = block.line_spacing.max(0.1);
        // Match Pango's absolute line height (`text_layout.rs`): the line box is the font's
        // natural ascent+descent scaled by `line_spacing`, with the extra leading split above and
        // below the baseline.
        let line_height = base_metrics.natural_height_pt * line_spacing;
        let baseline_offset =
            base_metrics.ascent_pt + (line_height - base_metrics.natural_height_pt) * 0.5;
        let mut logical_lines: Vec<Vec<Token>> = vec![Vec::new()];
        for run in &block.runs {
            match run {
                Run::Text(text) => {
                    let style = TextStyle::resolve(&text_box.content.default_style, &text.style);
                    let normalized = text.text.replace('\t', "    ");
                    for (index, part) in normalized.split('\n').enumerate() {
                        if index > 0 {
                            logical_lines.push(Vec::new());
                        }
                        if !part.is_empty() {
                            logical_lines
                                .last_mut()
                                .expect("line exists")
                                .extend(text_tokens(part, &style, &mut measurer));
                        }
                    }
                }
                Run::Math(math_run) => {
                    let style =
                        TextStyle::resolve(&text_box.content.default_style, &math_run.style);
                    let token = math_token(&math_run.tex, math_run.display, &style, math)?;
                    logical_lines.last_mut().expect("line exists").push(token);
                }
            }
        }
        for logical in logical_lines {
            if logical.is_empty() {
                y_top += line_height;
                continue;
            }
            let mut visual: Vec<Token> = Vec::new();
            let mut visual_width = 0.0;
            let mut visual_lines: Vec<Vec<Token>> = Vec::new();
            for token in logical {
                if token.math.is_none() && token.width > max_width {
                    for ch in token.text.chars() {
                        let width = measurer.measure(&ch.to_string(), &token.style);
                        if visual_width + width > max_width && !visual.is_empty() {
                            visual_lines.push(std::mem::take(&mut visual));
                            visual_width = 0.0;
                        }
                        visual.push(Token {
                            text: ch.to_string(),
                            math: None,
                            width,
                            style: token.style.clone(),
                        });
                        visual_width += width;
                    }
                    continue;
                }
                if visual_width + token.width > max_width && !visual.is_empty() {
                    visual_lines.push(std::mem::take(&mut visual));
                    visual_width = 0.0;
                }
                visual_width += token.width;
                visual.push(token);
            }
            if !visual.is_empty() {
                visual_lines.push(visual);
            }
            for line in visual_lines {
                let height = draw_text_line(
                    overlay,
                    &line,
                    rect.x + padding,
                    y_top,
                    max_width,
                    &block.align,
                    line_height,
                    baseline_offset,
                )?;
                y_top += height;
            }
        }
    }
    Ok(())
}

fn export_equation_block(
    overlay: &mut Overlay,
    block: &EquationBlockObject,
    math: &mut MathClient,
) -> Result<(), PdfError> {
    let rows = padded_rows(&block.rows, None);
    if rows.is_empty() {
        return Ok(());
    }
    let tags = effective_tags(&block.rows, &block.numbering);
    let columns = rows
        .iter()
        .map(|row| row.cells.len())
        .max()
        .unwrap_or(1)
        .max(1);
    let rect = block.geometry.rect;
    let font = block.font_size_pt;
    let mut expressions: Vec<Vec<Option<skrivelio_math::MathExpression>>> = Vec::new();
    let mut col_widths = vec![0.0_f64; columns];
    for row in &rows {
        let mut cells = Vec::new();
        for (index, cell) in row.cells.iter().enumerate() {
            if cell.trim().is_empty() {
                cells.push(None);
                continue;
            }
            let expression = math
                .expression(cell, false)
                .map_err(|error| PdfError::Invalid(error.to_string()))?;
            let width = expression.metrics.width_at(font);
            if index < columns {
                col_widths[index] = col_widths[index].max(width);
            }
            cells.push(Some(expression));
        }
        expressions.push(cells);
    }
    let tag_width = tags
        .iter()
        .map(|tag| tag.chars().count() as f64 * font * 0.55)
        .fold(0.0_f64, f64::max);
    let mut y_top = rect.y + 6.0;
    for (row_index, row) in rows.iter().enumerate() {
        let row_height = expressions[row_index]
            .iter()
            .filter_map(|expression| expression.as_ref())
            .map(|expression| {
                expression.metrics.ascent_at(font) + expression.metrics.descent_at(font)
            })
            .fold(font * 1.3, f64::max)
            + 4.0;
        let baseline_top = y_top + row_height * 0.72;
        let mut x = rect.x + 6.0;
        for (column, cell_width) in col_widths.iter().copied().enumerate().take(columns) {
            if let Some(Some(expression)) = expressions[row_index].get(column) {
                let align = block
                    .column_align
                    .get(column)
                    .map_or("left", String::as_str);
                let offset = match align {
                    "center" => (cell_width - expression.metrics.width_at(font)).max(0.0) / 2.0,
                    "right" => (cell_width - expression.metrics.width_at(font)).max(0.0),
                    _ => 0.0,
                };
                overlay.add_math_expression(
                    expression,
                    x + offset,
                    baseline_top,
                    font,
                    [0, 0, 0],
                )?;
            }
            x += cell_width + 8.0;
        }
        if let Some(tag) = tags.get(row_index) {
            if !tag.trim().is_empty() {
                let tag_x = (rect.x + rect.w - 6.0 - tag_width).max(x);
                overlay.add_text(tag_x, baseline_top, tag.clone(), font * 0.9, [0, 0, 0]);
            }
        }
        let _ = row;
        y_top += row_height;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::geometry::Rect;

    #[test]
    fn image_export_crops_and_embeds_pixels() {
        let image = image::RgbaImage::from_pixel(20, 10, image::Rgba([1, 2, 3, 255]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        let asset = Asset {
            sha256: "a".repeat(64),
            extension: "png".to_string(),
            kind: "image".to_string(),
            data: cursor.into_inner(),
        };
        let assets = BTreeMap::from([(asset.sha256.clone(), asset)]);
        let object = ImageObject::new(
            "img",
            Rect::new(10.0, 20.0, 100.0, 50.0),
            "a".repeat(64),
            (20, 10),
            [0.1, 0.2, 0.9, 0.8],
        );
        let mut overlay = Overlay::new(200.0, 100.0).unwrap();
        export_image(&mut overlay, &object, &assets).unwrap();
        let bytes = overlay.finish().unwrap();
        let info = crate::inspect_pdf_bytes(&bytes).unwrap();
        assert_eq!(info.page(0).unwrap().image_xobjects.len(), 1);
    }

    #[test]
    fn uncropped_png_passes_through_and_rasterizes() {
        let image = image::RgbaImage::from_pixel(40, 30, image::Rgba([30, 120, 220, 255]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        let original = cursor.into_inner();
        let asset = Asset {
            sha256: "b".repeat(64),
            extension: "png".to_string(),
            kind: "image".to_string(),
            data: original.clone(),
        };
        let assets = BTreeMap::from([(asset.sha256.clone(), asset)]);
        let object = ImageObject::new(
            "screenshot",
            Rect::new(10.0, 20.0, 100.0, 75.0),
            "b".repeat(64),
            (40, 30),
            [0.0, 0.0, 1.0, 1.0],
        );
        let mut overlay = Overlay::new(200.0, 100.0).unwrap();
        export_image(&mut overlay, &object, &assets).unwrap();
        let bytes = overlay.finish().unwrap();
        let info = crate::inspect_pdf_bytes(&bytes).unwrap();
        assert_eq!(info.page(0).unwrap().image_xobjects.len(), 1);
        if let Ok(renderer) = crate::PdfRenderer::new() {
            let rendered = renderer.render_bytes(&bytes, 0, 200, 100, true).unwrap();
            assert!(!rendered.is_blank());
        }
    }
}
