//! Promoted Gate 1 rich-text and inline-math engine.
//!
//! Each canonical [`TextBlock`] becomes one Pango layout. A [`Run::Math`] becomes a single U+FFFC
//! object-replacement character with a [`pango::AttrShape`] whose rectangle carries the true
//! MathJax `(width, ascent, descent)`, so Pango reserves the correct baseline space. Text is painted
//! as vectors; math is rasterized at the exact device size (see `math_raster`).
//!
//! Caret, hit-testing and selection geometry are exposed so the M5 canvas-native editor can sit
//! directly on top of this layout without a second implementation.

use crate::error::RenderError;
use crate::math_raster::paint_expression_at_baseline;
use crate::viewport::ViewportTransform;
use skrivelio_core::geometry::{rotate_point, Point, Rect};
use skrivelio_core::text_model::{Run, RunStyle, TextBlock, TextBoxContent};
use skrivelio_math::{MathClient, MathExpression};

/// Object replacement character used for inline math atoms.
pub const MATH_CHAR: char = '\u{FFFC}';
/// Pango units per layout unit (the layout context is pinned to 72 dpi = points).
pub const SCALE: i32 = pango::SCALE;
/// Default text family.
pub const DEFAULT_FAMILY: &str = "DejaVu Serif";
/// Default text size in points.
pub const DEFAULT_SIZE_PT: f64 = 12.0;

/// Fully resolved run style (box defaults applied).
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedStyle {
    /// Font family.
    pub family: String,
    /// Font size in points.
    pub size_pt: f64,
    /// Bold flag.
    pub bold: bool,
    /// Italic flag.
    pub italic: bool,
    /// Underline flag.
    pub underline: bool,
    /// Text colour (`#rrggbb`).
    pub color: String,
    /// Baseline shift (`normal`, `sub`, `sup`).
    pub baseline: String,
}

/// Resolve a sparse run delta against the box default style.
#[must_use]
pub fn resolve_style(base: &RunStyle, delta: &RunStyle) -> ResolvedStyle {
    ResolvedStyle {
        family: delta
            .family
            .clone()
            .or_else(|| base.family.clone())
            .unwrap_or_else(|| DEFAULT_FAMILY.to_string()),
        size_pt: delta.size_pt.or(base.size_pt).unwrap_or(DEFAULT_SIZE_PT),
        bold: delta.bold.or(base.bold).unwrap_or(false),
        italic: delta.italic.or(base.italic).unwrap_or(false),
        underline: delta.underline.or(base.underline).unwrap_or(false),
        color: delta
            .color
            .clone()
            .or_else(|| base.color.clone())
            .unwrap_or_else(|| "#000000".to_string()),
        baseline: delta
            .baseline
            .clone()
            .or_else(|| base.baseline.clone())
            .unwrap_or_else(|| "normal".to_string()),
    }
}

/// A run's byte range inside a block's Pango text.
#[derive(Clone, Debug, PartialEq)]
pub struct RunSpan {
    /// Canonical run index.
    pub run_index: usize,
    /// UTF-8 start byte.
    pub start: usize,
    /// UTF-8 end byte (exclusive).
    pub end: usize,
    /// Text or math bookkeeping.
    pub kind: RunKind,
}

/// Extra data for a run span.
#[derive(Clone, Debug, PartialEq)]
pub enum RunKind {
    /// Text run length in characters.
    Text {
        /// Character count.
        chars: usize,
    },
    /// Inline math atom index.
    Math {
        /// Index into [`LaidOutTextBox::math_atoms`].
        atom_index: usize,
    },
}

/// One laid-out line inside a block, relative to the block top.
#[derive(Clone, Debug, PartialEq)]
pub struct LineInfo {
    /// UTF-8 start byte.
    pub start_byte: usize,
    /// Line length in bytes.
    pub length_bytes: usize,
    /// Top of the line (points).
    pub top_pt: f64,
    /// Distance from the block top to the baseline (points).
    pub baseline_pt: f64,
    /// Ascent derived independently from the line's logical extents (points).
    pub ascent_pt: f64,
    /// Line height (points).
    pub height_pt: f64,
}

/// One rendered inline math atom and its painted placement.
#[derive(Clone, Debug)]
pub struct MathAtomLayout {
    /// Block index.
    pub block: usize,
    /// Canonical run index.
    pub run: usize,
    /// Resolved em size in points.
    pub em_pt: f64,
    /// Text colour.
    pub color: String,
    /// UTF-8 byte index of the placeholder.
    pub byte_start: usize,
    /// Horizontal placement, block-local (points).
    pub x_pt: f64,
    /// Baseline, content-local (points).
    pub baseline_pt: f64,
    /// Baseline computed independently from `index_to_pos + line ascent`.
    pub baseline_from_pos_pt: f64,
    /// MathJax ascent (points).
    pub ascent_pt: f64,
    /// MathJax descent (points).
    pub descent_pt: f64,
    /// MathJax width (points).
    pub width_pt: f64,
    /// MathJax height (points).
    pub height_pt: f64,
    /// Rendered expression (SVG + metrics + optional error).
    pub expression: MathExpression,
}

/// One block's Pango layout and metadata.
pub struct BlockLayout {
    /// Canonical block index.
    pub index: usize,
    /// Pango layout (coordinates are points × `SCALE`).
    pub layout: pango::Layout,
    /// Full block text including U+FFFC placeholders.
    pub text: String,
    /// Run byte ranges.
    pub runs: Vec<RunSpan>,
    /// Lines after layout.
    pub lines: Vec<LineInfo>,
    /// Top of the block, content-local (points).
    pub top_pt: f64,
    /// Block height (points).
    pub height_pt: f64,
}

/// A complete laid-out text box.
pub struct LaidOutTextBox {
    /// Blocks in order.
    pub blocks: Vec<BlockLayout>,
    /// Inline math atoms in document order.
    pub math_atoms: Vec<MathAtomLayout>,
    /// Content width excluding padding (points).
    pub width_pt: f64,
    /// Total content height excluding padding (points).
    pub height_pt: f64,
    /// Inner padding in points.
    pub padding_pt: f64,
}

impl LaidOutTextBox {
    /// Height required by the object, including padding.
    #[must_use]
    pub fn required_height_pt(&self) -> f64 {
        self.height_pt + 2.0 * self.padding_pt
    }
}

/// A canonical caret position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    /// Block index.
    pub block: usize,
    /// Run index within the block.
    pub run: usize,
    /// Character offset within a text run; 0/1 for the side of a math atom.
    pub offset: usize,
}

/// A resolved canvas hit.
pub type Hit = Caret;

/// Pango layout factory pinned to one layout unit = one point.
pub struct TextEngine {
    context: pango::Context,
}

impl TextEngine {
    /// Create an engine whose layout unit is exactly one point (72 dpi).
    pub fn new() -> Result<Self, RenderError> {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1)?;
        let cr = cairo::Context::new(&surface)?;
        let context = pangocairo::functions::create_context(&cr);
        pangocairo::functions::context_set_resolution(&context, 72.0);
        Ok(Self { context })
    }

    /// Shared Pango context (resolution pinned to 72 dpi).
    #[must_use]
    pub(crate) fn context(&self) -> &pango::Context {
        &self.context
    }

    /// Lay out a box content to the given content width (padding excluded).
    pub fn build(
        &self,
        content: &TextBoxContent,
        width_pt: f64,
        math: &mut MathClient,
    ) -> Result<LaidOutTextBox, RenderError> {
        let width_pt = width_pt.max(1.0);
        let mut math_atoms = Vec::new();
        let mut blocks = Vec::with_capacity(content.blocks.len());
        let mut block_top = 0.0;
        for (block_index, block) in content.blocks.iter().enumerate() {
            let atom_offset = math_atoms.len();
            let BuiltBlock {
                layout,
                text,
                mut runs,
                atom_specs,
                empty_height,
            } = self.build_block(content, block_index, block, Some(width_pt), math)?;
            for span in &mut runs {
                if let RunKind::Math { atom_index } = &mut span.kind {
                    *atom_index += atom_offset;
                }
            }
            let (lines, mut atoms) = if text.is_empty() {
                (empty_lines(empty_height), Vec::new())
            } else {
                measure_lines(&layout, block_top, &atom_specs)?
            };
            let height_pt = if text.is_empty() {
                empty_height
            } else {
                layout.size().1 as f64 / f64::from(SCALE)
            };
            for atom in &mut atoms {
                atom.block = block_index;
            }
            math_atoms.extend(atoms);
            blocks.push(BlockLayout {
                index: block_index,
                layout,
                text,
                runs,
                lines,
                top_pt: block_top,
                height_pt,
            });
            block_top += height_pt;
        }
        Ok(LaidOutTextBox {
            blocks,
            math_atoms,
            width_pt,
            height_pt: block_top,
            padding_pt: content.padding_pt,
        })
    }

    /// Width of the widest block when laid out on one unconstrained line.
    fn natural_content_width(
        &self,
        content: &TextBoxContent,
        math: &mut MathClient,
    ) -> Result<f64, RenderError> {
        let mut widest: f64 = 0.0;
        for (block_index, block) in content.blocks.iter().enumerate() {
            let built = self.build_block(content, block_index, block, None, math)?;
            let width = f64::from(built.layout.size().0) / f64::from(SCALE);
            widest = widest.max(width);
        }
        Ok(widest)
    }

    fn build_block(
        &self,
        content: &TextBoxContent,
        block_index: usize,
        block: &TextBlock,
        width_pt: Option<f64>,
        math: &mut MathClient,
    ) -> Result<BuiltBlock, RenderError> {
        let default = resolve_style(&content.default_style, &RunStyle::default());
        let description = font_description(&default);
        let metrics = self.context.metrics(Some(&description), None);
        let natural_height = f64::from(metrics.ascent() + metrics.descent()) / f64::from(SCALE);
        let empty_height = natural_height * block.line_spacing;
        let layout = pango::Layout::new(&self.context);
        layout.set_font_description(Some(&description));
        let attributes = pango::AttrList::new();
        let mut text = String::new();
        let mut spans = Vec::new();
        let mut atom_specs = Vec::new();
        for (run_index, run) in block.runs.iter().enumerate() {
            let style = resolve_style(
                &content.default_style,
                match run {
                    Run::Text(text) => &text.style,
                    Run::Math(math) => &math.style,
                },
            );
            let start = text.len();
            match run {
                Run::Text(run) => {
                    let chars = run.text.chars().count();
                    text.push_str(&run.text);
                    let end = text.len();
                    if end > start {
                        insert_text_attributes(&attributes, &style, start, end);
                    }
                    spans.push(RunSpan {
                        run_index,
                        start,
                        end,
                        kind: RunKind::Text { chars },
                    });
                }
                Run::Math(run) => {
                    let expression = math.expression(&run.tex, run.display)?;
                    let em_pt = style.size_pt;
                    let ascent = expression.metrics.ascent_at(em_pt);
                    let descent = expression.metrics.descent_at(em_pt);
                    let width = expression.metrics.width_at(em_pt);
                    let height = expression.metrics.height_at(em_pt);
                    text.push(MATH_CHAR);
                    let end = text.len();
                    insert_shape_attribute(&attributes, start, end, ascent, descent, width);
                    set_math_color(&attributes, &style, start, end);
                    let atom_index = atom_specs.len();
                    atom_specs.push(AtomSpec {
                        run: run_index,
                        byte_start: start,
                        em_pt,
                        color: style.color.clone(),
                        ascent_pt: ascent,
                        descent_pt: descent,
                        width_pt: width,
                        height_pt: height,
                        expression,
                    });
                    spans.push(RunSpan {
                        run_index,
                        start,
                        end,
                        kind: RunKind::Math { atom_index },
                    });
                }
            }
        }
        let _ = block_index;
        if !text.is_empty() {
            let line_height =
                ((natural_height * block.line_spacing * f64::from(SCALE)).round() as i32).max(1);
            attributes.insert(ranged(
                pango::AttrInt::new_line_height_absolute(line_height),
                0,
                text.len(),
            ));
        }
        layout.set_text(&text);
        layout.set_attributes(Some(&attributes));
        if let Some(width_pt) = width_pt {
            layout.set_width((width_pt * f64::from(SCALE)) as i32);
        } else {
            layout.set_width(-1);
        }
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_justify(block.align == "justify");
        layout.set_alignment(match block.align.as_str() {
            "center" => pango::Alignment::Center,
            "right" => pango::Alignment::Right,
            _ => pango::Alignment::Left,
        });
        let _ = layout.size();
        Ok(BuiltBlock {
            layout,
            text,
            runs: spans,
            atom_specs,
            empty_height,
        })
    }
}

fn font_description(style: &ResolvedStyle) -> pango::FontDescription {
    let mut description = pango::FontDescription::new();
    description.set_family(&style.family);
    description.set_size((style.size_pt * f64::from(SCALE)) as i32);
    description.set_weight(if style.bold {
        pango::Weight::Bold
    } else {
        pango::Weight::Normal
    });
    description.set_style(if style.italic {
        pango::Style::Italic
    } else {
        pango::Style::Normal
    });
    description
}

fn empty_lines(height_pt: f64) -> Vec<LineInfo> {
    vec![LineInfo {
        start_byte: 0,
        length_bytes: 0,
        top_pt: 0.0,
        baseline_pt: height_pt,
        ascent_pt: height_pt,
        height_pt,
    }]
}

struct BuiltBlock {
    layout: pango::Layout,
    text: String,
    runs: Vec<RunSpan>,
    atom_specs: Vec<AtomSpec>,
    empty_height: f64,
}

struct AtomSpec {
    run: usize,
    byte_start: usize,
    em_pt: f64,
    color: String,
    ascent_pt: f64,
    descent_pt: f64,
    width_pt: f64,
    height_pt: f64,
    expression: MathExpression,
}

fn measure_lines(
    layout: &pango::Layout,
    block_top: f64,
    atom_specs: &[AtomSpec],
) -> Result<(Vec<LineInfo>, Vec<MathAtomLayout>), RenderError> {
    let mut lines = Vec::new();
    let mut iter = layout.iter();
    loop {
        let (_, logical) = iter.line_extents();
        let (y0, y1) = iter.line_yrange();
        let baseline = iter.baseline();
        let Some(line) = iter.line() else {
            break;
        };
        let start = line.start_index().max(0) as usize;
        let length = line.length().max(0) as usize;
        let top_pt = y0 as f64 / f64::from(SCALE);
        let ascent_pt = -logical.y() as f64 / f64::from(SCALE);
        lines.push(LineInfo {
            start_byte: start,
            length_bytes: length,
            top_pt,
            baseline_pt: baseline as f64 / f64::from(SCALE),
            ascent_pt,
            height_pt: (y1 - y0) as f64 / f64::from(SCALE),
        });
        if iter.at_last_line() || !iter.next_line() {
            break;
        }
    }
    if lines.is_empty() {
        lines.push(LineInfo {
            start_byte: 0,
            length_bytes: 0,
            top_pt: 0.0,
            baseline_pt: 0.0,
            ascent_pt: 0.0,
            height_pt: 0.0,
        });
    }
    let mut atoms = Vec::with_capacity(atom_specs.len());
    for spec in atom_specs {
        let line = lines
            .iter()
            .find(|line| {
                spec.byte_start >= line.start_byte
                    && spec.byte_start <= line.start_byte + line.length_bytes
            })
            .unwrap_or(&lines[lines.len() - 1]);
        let pos = layout.index_to_pos(spec.byte_start as i32);
        let x_pt = pos.x() as f64 / f64::from(SCALE);
        atoms.push(MathAtomLayout {
            block: 0,
            run: spec.run,
            em_pt: spec.em_pt,
            color: spec.color.clone(),
            byte_start: spec.byte_start,
            x_pt,
            baseline_pt: block_top + line.baseline_pt,
            baseline_from_pos_pt: block_top + pos.y() as f64 / f64::from(SCALE) + spec.ascent_pt,
            ascent_pt: spec.ascent_pt,
            descent_pt: spec.descent_pt,
            width_pt: spec.width_pt,
            height_pt: spec.height_pt,
            expression: spec.expression.clone(),
        });
    }
    Ok((lines, atoms))
}

fn ranged<A>(mut attribute: A, start: usize, end: usize) -> pango::Attribute
where
    A: std::ops::DerefMut<Target = pango::Attribute> + Into<pango::Attribute>,
{
    attribute.set_start_index(start as u32);
    attribute.set_end_index(end as u32);
    attribute.into()
}

fn insert_text_attributes(
    attributes: &pango::AttrList,
    style: &ResolvedStyle,
    start: usize,
    end: usize,
) {
    attributes.insert(ranged(
        pango::AttrString::new_family(&style.family),
        start,
        end,
    ));
    let (size, rise) = if style.baseline == "sub" {
        (style.size_pt * 0.75, -style.size_pt * 0.20)
    } else if style.baseline == "sup" {
        (style.size_pt * 0.75, style.size_pt * 0.33)
    } else {
        (style.size_pt, 0.0)
    };
    attributes.insert(ranged(
        pango::AttrSize::new_size_absolute((size * f64::from(SCALE)) as i32),
        start,
        end,
    ));
    attributes.insert(ranged(
        pango::AttrInt::new_weight(if style.bold {
            pango::Weight::Bold
        } else {
            pango::Weight::Normal
        }),
        start,
        end,
    ));
    attributes.insert(ranged(
        pango::AttrInt::new_style(if style.italic {
            pango::Style::Italic
        } else {
            pango::Style::Normal
        }),
        start,
        end,
    ));
    attributes.insert(ranged(
        pango::AttrInt::new_underline(if style.underline {
            pango::Underline::Single
        } else {
            pango::Underline::None
        }),
        start,
        end,
    ));
    if rise != 0.0 {
        attributes.insert(ranged(
            pango::AttrInt::new_rise((rise * f64::from(SCALE)) as i32),
            start,
            end,
        ));
    }
    let (red, green, blue) = parse_color(&style.color);
    attributes.insert(ranged(
        pango::AttrColor::new_foreground(red, green, blue),
        start,
        end,
    ));
}

fn set_math_color(attributes: &pango::AttrList, style: &ResolvedStyle, start: usize, end: usize) {
    let (red, green, blue) = parse_color(&style.color);
    attributes.insert(ranged(
        pango::AttrColor::new_foreground(red, green, blue),
        start,
        end,
    ));
}

fn insert_shape_attribute(
    attributes: &pango::AttrList,
    start: usize,
    end: usize,
    ascent_pt: f64,
    descent_pt: f64,
    width_pt: f64,
) {
    let scale = f64::from(SCALE);
    let rectangle = pango::Rectangle::new(
        0,
        -((ascent_pt * scale) as i32),
        (width_pt * scale) as i32,
        ((ascent_pt + descent_pt) * scale) as i32,
    );
    attributes.insert(ranged(
        pango::AttrShape::new(&rectangle, &rectangle),
        start,
        end,
    ));
}

/// Parse `#rrggbb` into 16-bit Pango channels.
#[must_use]
pub fn parse_color(value: &str) -> (u16, u16, u16) {
    let (red, green, blue) = crate::color::parse_hex_color(value);
    (
        (red * 65535.0).round() as u16,
        (green * 65535.0).round() as u16,
        (blue * 65535.0).round() as u16,
    )
}

impl LaidOutTextBox {
    /// Find the block containing a content-local y coordinate.
    #[must_use]
    pub fn block_at(&self, y_pt: f64) -> Option<&BlockLayout> {
        self.blocks
            .iter()
            .find(|block| y_pt >= block.top_pt && y_pt <= block.top_pt + block.height_pt)
            .or_else(|| self.blocks.last())
    }

    /// Hit-test a content-local point (padding excluded).
    #[must_use]
    pub fn hit_test(&self, x_pt: f64, y_pt: f64) -> Option<Hit> {
        let x_pt = x_pt - self.padding_pt;
        let y_pt = y_pt - self.padding_pt;
        let block = self.block_at(y_pt)?;
        let local_y = y_pt - block.top_pt;
        if block.text.is_empty() {
            return Some(Caret {
                block: block.index,
                run: 0,
                offset: 0,
            });
        }
        let (_inside, index, trailing) = block.layout.xy_to_index(
            (x_pt * f64::from(SCALE)) as i32,
            (local_y * f64::from(SCALE)) as i32,
        );
        let index = index.max(0) as usize;
        let mut hit = map_byte_index(block, index, trailing)?;
        if let Some(atom) = self
            .math_atoms
            .iter()
            .find(|atom| atom.block == hit.block && atom.run == hit.run)
        {
            if x_pt >= atom.x_pt && x_pt <= atom.x_pt + atom.width_pt {
                hit.offset = usize::from(x_pt > atom.x_pt + atom.width_pt / 2.0);
            }
        }
        Some(hit)
    }

    /// Alias for [`LaidOutTextBox::hit_test`] used by the canvas editor.
    #[must_use]
    pub fn xy_to_cursor(&self, x_pt: f64, y_pt: f64) -> Option<Hit> {
        self.hit_test(x_pt, y_pt)
    }

    /// Byte index within the block for a caret.
    #[must_use]
    pub fn byte_index(&self, caret: Caret) -> Option<usize> {
        let block = self.blocks.get(caret.block)?;
        if block.text.is_empty() {
            return Some(0);
        }
        let run = block.runs.iter().find(|span| span.run_index == caret.run)?;
        match &run.kind {
            RunKind::Text { chars } => {
                let offset = caret.offset.min(*chars);
                let byte = run.start
                    + block.text[run.start..run.end]
                        .char_indices()
                        .nth(offset)
                        .map_or(run.end - run.start, |(index, _)| index);
                Some(byte)
            }
            RunKind::Math { .. } => Some(if caret.offset == 0 {
                run.start
            } else {
                run.end
            }),
        }
    }

    /// Caret rectangle in box-local points (includes the text-box padding).
    #[must_use]
    pub fn caret_rect(&self, caret: Caret) -> Option<Rect> {
        let padding = self.padding_pt;
        let block = self.blocks.get(caret.block)?;
        if block.text.is_empty() {
            let line = block.lines.first()?;
            return Some(Rect::new(
                padding,
                padding + block.top_pt + line.top_pt,
                1.0,
                line.height_pt,
            ));
        }
        let byte = self.byte_index(caret)?;
        let pos = block.layout.index_to_pos(byte as i32);
        let line = block
            .lines
            .iter()
            .find(|line| byte >= line.start_byte && byte <= line.start_byte + line.length_bytes)
            .or_else(|| block.lines.last())?;
        let height = if line.height_pt > 0.0 {
            line.height_pt
        } else {
            block.height_pt
        };
        Some(Rect::new(
            padding + pos.x() as f64 / f64::from(SCALE),
            padding + block.top_pt + line.top_pt,
            1.0,
            height,
        ))
    }

    /// Selection rectangle in box-local points for a same-block, single-line range.
    ///
    /// Use [`LaidOutTextBox::selection_rects`] when the range may wrap: it returns one rectangle
    /// per visual line, which is what the canvas paints.
    #[must_use]
    pub fn selection_rect(&self, anchor: Caret, caret: Caret) -> Option<Rect> {
        if anchor.block != caret.block {
            return None;
        }
        self.selection_rects(anchor, caret)
            .into_iter()
            .reduce(|a, b| a.union(&b))
    }

    /// Selection rectangles per visual line, in box-local points.
    ///
    /// Each rectangle covers the selected text and inline-math atoms on one visual line, so
    /// wrapped paragraphs and multi-block selections highlight correctly instead of using one
    /// oversized bounding box.
    #[must_use]
    pub fn selection_rects(&self, anchor: Caret, caret: Caret) -> Vec<Rect> {
        let (first, second) = if (anchor.block, anchor.run, anchor.offset)
            <= (caret.block, caret.run, caret.offset)
        {
            (anchor, caret)
        } else {
            (caret, anchor)
        };
        if first == second {
            return Vec::new();
        }
        let mut rects = Vec::new();
        for block_index in first.block..=second.block {
            let Some(block) = self.blocks.get(block_index) else {
                continue;
            };
            let start_byte = if block_index == first.block {
                self.byte_index(first).unwrap_or(0)
            } else {
                0
            };
            let end_byte = if block_index == second.block {
                self.byte_index(second).unwrap_or(block.text.len())
            } else {
                block.text.len()
            };
            if start_byte >= end_byte {
                if block.text.is_empty() && first.block != second.block {
                    // A selected empty paragraph still needs a visible line-break marker.
                    let line = block.lines.first();
                    let top = line.map_or(0.0, |line| line.top_pt);
                    let height = line.map_or(block.height_pt, |line| line.height_pt);
                    rects.push(Rect::new(
                        self.padding_pt,
                        self.padding_pt + block.top_pt + top,
                        1.5,
                        height,
                    ));
                }
                continue;
            }
            rects.extend(self.block_selection_rects(block, start_byte, end_byte));
        }
        rects
    }

    fn block_selection_rects(
        &self,
        block: &BlockLayout,
        start_byte: usize,
        end_byte: usize,
    ) -> Vec<Rect> {
        if block.text.is_empty() || start_byte >= end_byte {
            return Vec::new();
        }
        let mut rects = Vec::new();
        for (line_index, line) in block.lines.iter().enumerate() {
            let line_start = line.start_byte;
            let line_end = line.start_byte + line.length_bytes;
            let from = start_byte.max(line_start).min(line_end);
            let to = end_byte.min(line_end).max(from);
            if from >= to {
                continue;
            }
            let logical = block
                .layout
                .line(line_index as i32)
                .map(|line| line.extents().1);
            let line_left = logical.map_or_else(
                || f64::from(block.layout.index_to_pos(from as i32).x()) / f64::from(SCALE),
                |rect| f64::from(rect.x()) / f64::from(SCALE),
            );
            let line_right = logical.map_or_else(
                || f64::from(block.layout.index_to_pos(to as i32).x()) / f64::from(SCALE),
                |rect| f64::from(rect.x() + rect.width()) / f64::from(SCALE),
            );
            let x0 = if from == line_start {
                line_left
            } else {
                f64::from(block.layout.index_to_pos(from as i32).x()) / f64::from(SCALE)
            };
            let x1 = if to == line_end {
                line_right
            } else {
                f64::from(block.layout.index_to_pos(to as i32).x()) / f64::from(SCALE)
            };
            let (left, right) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
            if right - left <= 0.0 {
                continue;
            }
            rects.push(Rect::new(
                self.padding_pt + left,
                self.padding_pt + block.top_pt + line.top_pt,
                right - left,
                if line.height_pt > 0.0 {
                    line.height_pt
                } else {
                    block.height_pt
                },
            ));
        }
        rects
    }

    /// Total content height including padding, used for auto-growing text boxes.
    #[must_use]
    pub fn content_height_pt(&self) -> f64 {
        self.height_pt + 2.0 * self.padding_pt
    }

    /// Inline math atom under a box-local point, as `(block_index, run_index)`.
    #[must_use]
    pub fn math_atom_at(&self, local_pt: Point) -> Option<(usize, usize)> {
        let x = local_pt.x - self.padding_pt;
        let y = local_pt.y - self.padding_pt;
        for atom in &self.math_atoms {
            if x >= atom.x_pt
                && x <= atom.x_pt + atom.width_pt
                && y >= atom.baseline_pt - atom.ascent_pt
                && y <= atom.baseline_pt + atom.descent_pt
            {
                return Some((atom.block, atom.run));
            }
        }
        None
    }

    /// Maximum baseline discrepancy between independent Pango line metrics.
    #[must_use]
    pub fn max_baseline_error_pt(&self) -> f64 {
        self.math_atoms
            .iter()
            .map(|atom| (atom.baseline_pt - atom.baseline_from_pos_pt).abs())
            .fold(0.0, f64::max)
    }

    /// Point at the centre of a text character, for hit-test coverage.
    #[must_use]
    pub fn text_char_center(
        &self,
        block_index: usize,
        run_index: usize,
        char_offset: usize,
    ) -> Option<(f64, f64)> {
        let block = self.blocks.get(block_index)?;
        if block.text.is_empty() {
            return Some((0.0, block.top_pt + block.height_pt / 2.0));
        }
        let span = block.runs.iter().find(|span| span.run_index == run_index)?;
        let RunKind::Text { chars } = span.kind else {
            return None;
        };
        if chars == 0 {
            return None;
        }
        let offset = char_offset.min(chars.saturating_sub(1));
        let (byte_offset, ch) = block.text[span.start..span.end]
            .char_indices()
            .nth(offset)?;
        let byte = span.start + byte_offset;
        let start = block.layout.index_to_pos(byte as i32);
        let end = block.layout.index_to_pos((byte + ch.len_utf8()) as i32);
        let x = (start.x() + end.x()) as f64 / 2.0 / f64::from(SCALE);
        let line = block
            .lines
            .iter()
            .find(|line| byte >= line.start_byte && byte <= line.start_byte + line.length_bytes)
            .or_else(|| block.lines.last())?;
        Some((x, block.top_pt + line.top_pt + line.height_pt / 2.0))
    }

    /// Points just inside and just outside a math atom's horizontal edges.
    #[must_use]
    pub fn math_edges(&self, atom_index: usize) -> Option<(f64, f64, f64)> {
        let atom = self.math_atoms.get(atom_index)?;
        let block = self.blocks.get(atom.block)?;
        let line = block
            .lines
            .iter()
            .find(|line| {
                atom.byte_start >= line.start_byte
                    && atom.byte_start <= line.start_byte + line.length_bytes
            })
            .or_else(|| block.lines.last())?;
        let y = block.top_pt + line.top_pt + line.height_pt / 2.0;
        let left = atom.x_pt + 0.5;
        let right = (atom.x_pt + atom.width_pt - 0.5).max(left);
        Some((left, right, y))
    }
}

fn map_byte_index(block: &BlockLayout, index: usize, trailing: i32) -> Option<Hit> {
    if block.runs.is_empty() {
        return Some(Caret {
            block: block.index,
            run: 0,
            offset: 0,
        });
    }
    if index >= block.text.len() {
        let span = block.runs.last()?;
        return Some(match span.kind {
            RunKind::Text { chars } => Caret {
                block: block.index,
                run: span.run_index,
                offset: chars,
            },
            RunKind::Math { .. } => Caret {
                block: block.index,
                run: span.run_index,
                offset: 1,
            },
        });
    }
    let index = clamp_char_boundary(&block.text, index);
    let span = block
        .runs
        .iter()
        .find(|span| index >= span.start && index < span.end)
        .or_else(|| block.runs.iter().find(|span| span.start >= index))?;
    match &span.kind {
        RunKind::Text { chars } => {
            let base = block.text[span.start..index.min(span.end)].chars().count();
            let offset = (base + trailing.max(0) as usize).min(*chars);
            Some(Caret {
                block: block.index,
                run: span.run_index,
                offset,
            })
        }
        RunKind::Math { .. } => Some(Caret {
            block: block.index,
            run: span.run_index,
            offset: usize::from(trailing > 0 || index > span.start),
        }),
    }
}

fn clamp_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Lay out a canonical text box. `box_width_pt` is the content width, padding excluded.
pub fn layout_textbox(
    content: &TextBoxContent,
    box_width_pt: f64,
    math: &mut MathClient,
) -> Result<LaidOutTextBox, RenderError> {
    TextEngine::new()?.build(content, box_width_pt, math)
}

/// Measure the natural auto-width content size.
///
/// Each block is first laid out without wrapping to find the widest natural line. That width is
/// clamped to `max_width_pt`, then the content is laid out again at the clamped width to obtain the
/// exact wrapped height. Both returned values exclude the text box padding.
pub fn measure_natural_size(
    content: &TextBoxContent,
    max_width_pt: f64,
    math: &mut MathClient,
) -> Result<(f64, f64), RenderError> {
    let engine = TextEngine::new()?;
    let max_width_pt = max_width_pt.max(1.0);
    let natural = engine.natural_content_width(content, math)?;
    let width = natural.min(max_width_pt).max(1.0);
    let laid_out = engine.build(content, width, math)?;
    Ok((width, laid_out.height_pt))
}

/// Paint a laid-out text box.
///
/// `cr` must already be in page-point space (the caller applies zoom × DPR). Text therefore needs
/// no further transform; `zoom_dpr` is the total point → device-pixel scale, used only to rasterize
/// inline math at the exact device resolution.
pub fn paint_textbox(cr: &cairo::Context, laid_out: &LaidOutTextBox, zoom_dpr: f64) {
    let padding = laid_out.padding_pt;
    let _ = cr.save();
    for block in &laid_out.blocks {
        if block.text.is_empty() {
            continue;
        }
        cr.move_to(padding, padding + block.top_pt);
        pangocairo::functions::show_layout(cr, &block.layout);
    }
    let _ = cr.restore();
    for atom in &laid_out.math_atoms {
        let _ = paint_expression_at_baseline(
            cr,
            &atom.expression,
            padding + atom.x_pt,
            padding + atom.baseline_pt,
            atom.em_pt,
            &atom.color,
            zoom_dpr,
        );
    }
}

/// Paint the active text-editing outline, selection highlights and caret.
///
/// `cr` is in logical widget pixels. `box_rect` is page-local; `laid_out` supplies the same Pango
/// geometry that the canvas uses for rendering, so the caret and highlights never drift.
#[allow(clippy::too_many_arguments)]
pub fn paint_text_edit_overlay(
    cr: &cairo::Context,
    viewport: &ViewportTransform,
    page_origin: Point,
    box_rect: Rect,
    rotation_deg: f64,
    laid_out: &LaidOutTextBox,
    cursor: Caret,
    selection: Option<(Caret, Caret)>,
    caret_visible: bool,
) {
    let zoom = viewport.zoom.max(1e-6);
    let center_page = box_rect.center();
    let center_px = viewport.page_to_px(page_origin, center_page);
    let radians = rotation_deg.to_radians();
    let box_point = |local: Point| {
        let page = rotate_point(
            Point::new(box_rect.x + local.x, box_rect.y + local.y),
            center_page,
            rotation_deg,
        );
        viewport.page_to_px(page_origin, page)
    };
    let _ = cr.save();
    cr.translate(center_px.x, center_px.y);
    cr.rotate(radians);
    cr.translate(-center_px.x, -center_px.y);

    if let Some((start, end)) = selection {
        cr.set_source_rgba(26.0 / 255.0, 115.0 / 255.0, 232.0 / 255.0, 0.24);
        for rect in laid_out.selection_rects(start, end) {
            let corners = [
                box_point(Point::new(rect.left(), rect.top())),
                box_point(Point::new(rect.right(), rect.top())),
                box_point(Point::new(rect.right(), rect.bottom())),
                box_point(Point::new(rect.left(), rect.bottom())),
            ];
            cr.move_to(corners[0].x, corners[0].y);
            for corner in &corners[1..] {
                cr.line_to(corner.x, corner.y);
            }
            cr.close_path();
            let _ = cr.fill();
        }
    }

    cr.set_source_rgb(26.0 / 255.0, 115.0 / 255.0, 232.0 / 255.0);
    cr.set_line_width(1.5);
    let corners = [
        box_point(Point::new(0.0, 0.0)),
        box_point(Point::new(box_rect.w, 0.0)),
        box_point(Point::new(box_rect.w, box_rect.h)),
        box_point(Point::new(0.0, box_rect.h)),
    ];
    cr.move_to(corners[0].x, corners[0].y);
    for corner in &corners[1..] {
        cr.line_to(corner.x, corner.y);
    }
    cr.close_path();
    let _ = cr.stroke();

    if caret_visible {
        if let Some(caret) = laid_out.caret_rect(cursor) {
            let top = box_point(Point::new(caret.x, caret.top()));
            let bottom = box_point(Point::new(caret.x, caret.bottom()));
            cr.set_line_width(1.5);
            cr.move_to(top.x, top.y);
            cr.line_to(bottom.x, bottom.y);
            let _ = cr.stroke();
        }
    }
    let _ = cr.restore();
    let _ = zoom;
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::text_model::{TextBlock, TextRun};

    #[test]
    fn style_resolution_and_color() {
        let base = RunStyle {
            family: Some("STIX".to_string()),
            size_pt: Some(10.0),
            color: Some("#AABBCC".to_string()),
            ..RunStyle::default()
        };
        let resolved = resolve_style(
            &base,
            &RunStyle {
                italic: Some(true),
                ..RunStyle::default()
            },
        );
        assert_eq!(resolved.family, "STIX");
        assert_eq!(resolved.size_pt, 10.0);
        assert!(resolved.italic);
        assert_eq!(resolved.color, "#AABBCC");
        assert_eq!(parse_color("#000000"), (0, 0, 0));
        assert_eq!(parse_color("#ffffff"), (65535, 65535, 65535));
    }

    #[test]
    fn empty_blocks_keep_line_height() {
        let engine = TextEngine::new().unwrap();
        let mut client = MathClient::new().with_script("/nonexistent");
        let content = TextBoxContent {
            blocks: vec![TextBlock::default(), TextBlock::default()],
            padding_pt: 4.0,
            ..TextBoxContent::default()
        };
        let layout = engine.build(&content, 200.0, &mut client).unwrap();
        assert_eq!(layout.blocks.len(), 2);
        assert!(layout.blocks[0].height_pt > 0.0);
        assert!(layout.height_pt >= layout.blocks[0].height_pt * 2.0 - 1e-9);
        assert!(layout.math_atoms.is_empty());
    }

    #[test]
    fn plain_text_hit_test_round_trip() {
        let engine = TextEngine::new().unwrap();
        let mut client = MathClient::new().with_script("/nonexistent");
        let content = TextBoxContent::default().with_text("Hallo Welt");
        let layout = engine.build(&content, 200.0, &mut client).unwrap();
        let (x, y) = layout.text_char_center(0, 0, 2).unwrap();
        let hit = layout
            .xy_to_cursor(x + layout.padding_pt, y + layout.padding_pt)
            .unwrap();
        assert_eq!(hit.block, 0);
        assert!(hit.offset <= "Hallo Welt".chars().count());
        assert!(layout.caret_rect(hit).is_some());
        assert!(layout
            .selection_rect(
                Caret {
                    block: 0,
                    run: 0,
                    offset: 0,
                },
                hit,
            )
            .is_some());
    }

    #[test]
    fn clicking_right_half_or_past_line_end_puts_caret_after_last_character() {
        let engine = TextEngine::new().unwrap();
        let mut client = MathClient::new().with_script("/nonexistent");
        let content = TextBoxContent::default().with_text("abcd");
        let layout = engine.build(&content, 200.0, &mut client).unwrap();
        let (x, y) = layout.text_char_center(0, 0, 3).unwrap();
        let right_half = layout
            .xy_to_cursor(x + layout.padding_pt + 2.0, y + layout.padding_pt)
            .unwrap();
        assert_eq!(right_half.offset, 4, "right half of 'd' lands after 'd'");

        let end = layout
            .caret_rect(Caret {
                block: 0,
                run: 0,
                offset: 4,
            })
            .unwrap();
        let past_edge = layout
            .xy_to_cursor(end.x + 8.0, end.y + end.h / 2.0)
            .unwrap();
        assert_eq!(past_edge.offset, 4, "past the right edge lands after 'd'");
    }

    #[test]
    fn text_runs_include_styles() {
        let content = TextBoxContent {
            blocks: vec![TextBlock {
                runs: vec![Run::Text(TextRun {
                    text: "bold".to_string(),
                    style: RunStyle {
                        bold: Some(true),
                        ..RunStyle::default()
                    },
                })],
                ..TextBlock::default()
            }],
            ..TextBoxContent::default()
        };
        assert_eq!(content.plain_text(), "bold");
        assert!(content.validate().is_ok());
    }
}
