//! `skrivelio-render` — Cairo/Pango vector canvas painter and page compositor.
//!
//! This crate has **no GTK dependency**: every renderer works headlessly on
//! `cairo::ImageSurface`, so the same code path drives the desktop canvas, thumbnails and the
//! `--render-smoke` verifier.

#![deny(missing_docs)]

mod color;
mod error;
mod math_raster;

pub mod equation_render;
pub mod grid;
pub mod image_render;
pub mod object_painter;
pub mod page_cache;
pub mod pdf_worker;
pub mod ruler;
pub mod selection_overlay;
pub mod text_layout;
pub mod thumbnail;
pub mod viewport;

pub use equation_render::{layout_equation, paint_equation, EquationCellLayout, EquationLayout};
pub use error::RenderError;
pub use grid::{paint_grid, snap_point_pt, GridState};
pub use image_render::{paint_image, AssetProvider, ImageCache};
pub use object_painter::{paint_object, paint_objects, PaintContext};
pub use page_cache::{
    BackgroundLayer, PageCache, PageCacheKey, PageRender, DEFAULT_PAGE_BUDGET_BYTES,
};
pub use pdf_worker::{PdfBackgroundWorker, PdfRenderKey, PdfRenderRequest, PdfRenderResult};
pub use ruler::{
    cm_to_pt, paint_measurement_hud, paint_ruler, pt_to_cm, RulerState, DEFAULT_RULER_LENGTH_CM,
    RULER_THICKNESS_PT,
};
pub use selection_overlay::{
    overlay_handles, paint_draft_object, paint_draft_object_with_filter, paint_marquee,
    paint_selection_overlay, render_objects_surface, selection_surface_bounds, HANDLE_SIZE_PX,
    ROTATE_GRIP_OFFSET_PX, SELECTION_SURFACE_MARGIN_PT,
};
pub use text_layout::{
    layout_textbox, measure_natural_size, paint_text_edit_overlay, paint_textbox, Caret,
    LaidOutTextBox, RunKind, RunSpan, TextEngine,
};
pub use thumbnail::{render_thumbnail, DEFAULT_THUMB_WIDTH_PX};
pub use viewport::{
    clamp_pan, zoom_bucket_for, PageBox, PageLayout, ViewportTransform, PAGE_GAP_PT, ZOOM_BUCKETS,
};
