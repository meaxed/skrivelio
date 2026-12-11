//! Equation block layout and painting.
//!
//! Rows of LaTeX cells are laid out in shared columns with a common baseline per row and a
//! right-aligned tag column. Empty cells are legal and still occupy their column width. All cells
//! are LaTeX (`\text{...}` for labels); tags are literal text drawn with Pango.

use crate::error::RenderError;
use crate::math_raster::paint_expression_at_baseline;
use crate::text_layout::{TextEngine, SCALE};
use skrivelio_core::equations::{block_tags, column_count, padded_rows};
use skrivelio_core::model::EquationBlockObject;
use skrivelio_math::{MathClient, MathExpression};

/// Inner padding in points.
pub const PADDING_PT: f64 = 6.0;
/// Gap between equation columns in points.
pub const COLUMN_GAP_PT: f64 = 19.5;
/// Gap between the last cell and the tag column in points.
pub const TAG_GAP_PT: f64 = 34.5;
/// Vertical gap between rows in points.
pub const ROW_GAP_PT: f64 = 16.5;
/// Default paint colour.
pub const DEFAULT_COLOR: &str = "#000000";

/// One laid-out cell.
#[derive(Clone, Debug)]
pub struct EquationCellLayout {
    /// Row index.
    pub row: usize,
    /// Column index.
    pub column: usize,
    /// Authoritative LaTeX source (empty for a spacer cell).
    pub source: String,
    /// Resolved expression, or `None` for an empty cell.
    pub expression: Option<MathExpression>,
    /// Left edge in block-local points.
    pub x: f64,
    /// Baseline in block-local points.
    pub baseline_y: f64,
    /// Cell width in points.
    pub width: f64,
    /// Row ascent in points.
    pub ascent: f64,
    /// Row height (ascent + descent) in points.
    pub height: f64,
}

/// One laid-out tag.
pub struct EquationTagLayout {
    /// Row index.
    pub row: usize,
    /// Literal tag text.
    pub text: String,
    /// Left edge in block-local points.
    pub x: f64,
    /// Baseline in block-local points.
    pub baseline_y: f64,
    /// Tag width in points.
    pub width: f64,
    /// Distance from the tag top to its baseline in points.
    pub ascent: f64,
    /// Pango layout for crisp vector text.
    pub layout: pango::Layout,
}

/// A complete laid-out equation block.
pub struct EquationLayout {
    /// Cells in row-major order.
    pub cells: Vec<Vec<EquationCellLayout>>,
    /// Tags in row order.
    pub tags: Vec<EquationTagLayout>,
    /// Column left edges in block-local points.
    pub columns: Vec<f64>,
    /// Column widths in points.
    pub column_widths: Vec<f64>,
    /// Row baselines in block-local points.
    pub row_baselines: Vec<f64>,
    /// Row heights in points.
    pub row_heights: Vec<f64>,
    /// Width required by content in points.
    pub natural_width: f64,
    /// Chosen layout width in points.
    pub width: f64,
    /// Height required by content in points.
    pub height: f64,
    /// Font size in points.
    pub font_size_pt: f64,
}

impl EquationLayout {
    /// Height required by the block (already includes padding).
    #[must_use]
    pub fn required_height_pt(&self) -> f64 {
        self.height
    }
}

fn alignment(block: &EquationBlockObject, column: usize) -> &'static str {
    match block.column_align.get(column).map(String::as_str) {
        Some("center") => "center",
        Some("right") => "right",
        _ => "left",
    }
}

fn tag_layout(
    engine: &TextEngine,
    block: &EquationBlockObject,
    text: &str,
) -> (pango::Layout, f64, f64) {
    let mut description = pango::FontDescription::new();
    description.set_family(&block.text_family);
    description.set_size((block.font_size_pt * f64::from(SCALE)) as i32);
    let layout = pango::Layout::new(engine.context());
    layout.set_font_description(Some(&description));
    layout.set_text(text);
    let (_, logical) = layout.extents();
    let width = layout.size().0 as f64 / f64::from(SCALE);
    let ascent = -logical.y() as f64 / f64::from(SCALE);
    (layout, width.max(0.0), ascent.max(0.0))
}

/// Lay out an equation block.
pub fn layout_equation(
    block: &EquationBlockObject,
    math: &mut MathClient,
) -> Result<EquationLayout, RenderError> {
    let engine = TextEngine::new()?;
    let mut description = pango::FontDescription::new();
    description.set_family(&block.text_family);
    description.set_size((block.font_size_pt * f64::from(SCALE)) as i32);
    let metrics = engine.context().metrics(Some(&description), None);
    let default_ascent = f64::from(metrics.ascent()) / f64::from(SCALE);
    let default_descent = f64::from(metrics.descent()) / f64::from(SCALE);

    let rows = padded_rows(&block.rows, None);
    let columns = column_count(&block.rows);
    if rows.is_empty() || columns == 0 {
        return Ok(EquationLayout {
            cells: Vec::new(),
            tags: Vec::new(),
            columns: Vec::new(),
            column_widths: Vec::new(),
            row_baselines: Vec::new(),
            row_heights: Vec::new(),
            natural_width: block.geometry.rect.w,
            width: block.geometry.rect.w,
            height: block.geometry.rect.h,
            font_size_pt: block.font_size_pt,
        });
    }

    let mut column_widths = vec![0.0_f64; columns];
    let mut rows_data = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut expressions = Vec::with_capacity(columns);
        let mut widths = Vec::with_capacity(columns);
        let mut row_ascent = default_ascent;
        let mut row_descent = default_descent;
        for (column, text) in row.cells.iter().enumerate() {
            let expression = if text.trim().is_empty() {
                None
            } else {
                Some(math.expression(text, false)?)
            };
            let width = if let Some(expression) = &expression {
                let width = expression.metrics.width_at(block.font_size_pt);
                row_ascent = row_ascent.max(expression.metrics.ascent_at(block.font_size_pt));
                row_descent = row_descent.max(expression.metrics.descent_at(block.font_size_pt));
                width
            } else {
                0.0
            };
            widths.push(width);
            column_widths[column] = column_widths[column].max(width);
            expressions.push(expression);
        }
        rows_data.push((
            row.cells.clone(),
            expressions,
            widths,
            row_ascent,
            row_descent,
        ));
    }

    let mut columns_x = Vec::with_capacity(columns);
    let mut x = PADDING_PT;
    for (column, width) in column_widths.iter().enumerate() {
        columns_x.push(x);
        x += width;
        if column + 1 < columns {
            x += COLUMN_GAP_PT;
        }
    }
    let last_column_end = x;

    let tag_texts = block_tags(block);
    let mut tags = Vec::with_capacity(tag_texts.len());
    let mut max_tag_width = 0.0_f64;
    for (index, text) in tag_texts.iter().enumerate() {
        let (layout, width, ascent) = tag_layout(&engine, block, text);
        max_tag_width = max_tag_width.max(width);
        tags.push((index, text.clone(), layout, width, ascent));
    }
    let natural_width = last_column_end + TAG_GAP_PT + max_tag_width + PADDING_PT;
    let object_width = block.geometry.rect.w;
    let width = natural_width.max(object_width);

    let mut row_heights = Vec::with_capacity(rows_data.len());
    let mut row_baselines = Vec::with_capacity(rows_data.len());
    let mut y = PADDING_PT;
    for (index, (_, _, _, ascent, descent)) in rows_data.iter().enumerate() {
        let height = ascent + descent;
        row_heights.push(height);
        row_baselines.push(y + ascent);
        y += height;
        if index + 1 < rows_data.len() {
            y += ROW_GAP_PT;
        }
    }
    let height = y + PADDING_PT;

    let mut cells = Vec::with_capacity(rows_data.len());
    for (row_index, (sources, expressions, widths, ascent, descent)) in
        rows_data.into_iter().enumerate()
    {
        let baseline = row_baselines[row_index];
        let mut placed = Vec::with_capacity(columns);
        for column in 0..columns {
            let width = widths[column];
            let offset = match alignment(block, column) {
                "center" => (column_widths[column] - width) / 2.0,
                "right" => column_widths[column] - width,
                _ => 0.0,
            };
            placed.push(EquationCellLayout {
                row: row_index,
                column,
                source: sources[column].clone(),
                expression: expressions[column].clone(),
                x: columns_x[column] + offset,
                baseline_y: baseline,
                width,
                ascent,
                height: ascent + descent,
            });
        }
        cells.push(placed);
    }

    let mut tag_layouts = Vec::with_capacity(tags.len());
    for (row, text, layout, tag_width, ascent) in tags {
        tag_layouts.push(EquationTagLayout {
            row,
            text,
            x: width - PADDING_PT - tag_width,
            baseline_y: row_baselines.get(row).copied().unwrap_or(PADDING_PT),
            width: tag_width,
            ascent,
            layout,
        });
    }

    Ok(EquationLayout {
        cells,
        tags: tag_layouts,
        columns: columns_x,
        column_widths,
        row_baselines,
        row_heights,
        natural_width,
        width,
        height,
        font_size_pt: block.font_size_pt,
    })
}

/// Paint a laid-out equation block at `origin_pt` in the current page-point space.
pub fn paint_equation(
    cr: &cairo::Context,
    layout: &EquationLayout,
    origin_pt: skrivelio_core::geometry::Point,
    zoom_dpr: f64,
    color: &str,
) {
    for row in &layout.cells {
        for cell in row {
            let Some(expression) = &cell.expression else {
                continue;
            };
            let _ = paint_expression_at_baseline(
                cr,
                expression,
                origin_pt.x + cell.x,
                origin_pt.y + cell.baseline_y,
                layout.font_size_pt,
                color,
                zoom_dpr,
            );
        }
    }
    let (red, green, blue) = crate::color::parse_hex_color(color);
    cr.set_source_rgb(red, green, blue);
    for tag in &layout.tags {
        if tag.text.is_empty() {
            continue;
        }
        cr.move_to(
            origin_pt.x + tag.x,
            origin_pt.y + tag.baseline_y - tag.ascent,
        );
        pangocairo::functions::show_layout(cr, &tag.layout);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::geometry::Rect;
    use skrivelio_core::model::EquationRow;

    #[test]
    fn empty_cells_and_tags_layout_without_math() {
        let block = EquationBlockObject::new(
            "eq",
            Rect::new(10.0, 20.0, 300.0, 80.0),
            vec![
                EquationRow::new(vec![String::new(), String::new()], "(1)"),
                EquationRow::new(vec![String::new(), String::new()], ""),
            ],
        );
        let mut client = MathClient::new().with_script("/nonexistent");
        let layout = layout_equation(&block, &mut client).unwrap();
        assert_eq!(layout.cells.len(), 2);
        assert_eq!(layout.cells[0].len(), 2);
        assert_eq!(layout.tags.len(), 2);
        assert_eq!(layout.tags[0].text, "(1)");
        assert!(layout.height > 0.0);
        assert!(layout.width >= 300.0);
    }

    #[test]
    fn column_alignment_offsets() {
        let mut block = EquationBlockObject::new(
            "eq",
            Rect::new(0.0, 0.0, 400.0, 60.0),
            vec![EquationRow::new(vec![String::new(), String::new()], "")],
        );
        block.column_align = vec!["center".to_string(), "right".to_string()];
        let mut client = MathClient::new().with_script("/nonexistent");
        let layout = layout_equation(&block, &mut client).unwrap();
        assert_eq!(layout.cells[0][0].x, layout.columns[0]);
        assert_eq!(layout.cells[0][1].x, layout.columns[1]);
    }
}
