//! Multi-page document layout and coordinate transforms.
//!
//! Pages are stacked vertically in document coordinates (PDF points) with a fixed gap and centred
//! horizontally relative to the widest page. The viewport transform maps document points to logical
//! widget pixels; `dpr` is only multiplied in [`ViewportTransform::page_to_device_px`] so painting
//! code can stay in logical pixels while raster caches use device pixels.

use crate::error::RenderError;
use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::model::Document;
use skrivelio_core::units::clamp;

/// Vertical gap between pages in document points.
pub const PAGE_GAP_PT: f64 = 24.0;

/// Zoom levels used for raster caches during a zoom gesture.
pub const ZOOM_BUCKETS: [f64; 7] = [0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0];

/// Hard viewport zoom limits (logical pixels per point).
pub const VIEWPORT_MIN_ZOOM: f64 = 0.1;
/// Hard viewport zoom limits (logical pixels per point).
pub const VIEWPORT_MAX_ZOOM: f64 = 8.0;

/// Logical-pixel viewport transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportTransform {
    /// Logical pixels per document point.
    pub zoom: f64,
    /// Pan offset in logical widget pixels.
    pub pan: Point,
    /// Device pixel ratio (used only for raster caches).
    pub dpr: f64,
}

impl Default for ViewportTransform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Point::default(),
            dpr: 1.0,
        }
    }
}

impl ViewportTransform {
    /// Construct a transform.
    #[must_use]
    pub fn new(zoom: f64, pan: Point, dpr: f64) -> Self {
        Self {
            zoom: clamp(zoom, VIEWPORT_MIN_ZOOM, VIEWPORT_MAX_ZOOM),
            pan,
            dpr: dpr.max(1.0),
        }
    }

    /// Document point → logical widget pixels.
    #[must_use]
    pub fn doc_to_px(&self, p: Point) -> Point {
        Point::new(p.x * self.zoom + self.pan.x, p.y * self.zoom + self.pan.y)
    }

    /// Logical widget pixels → document point.
    #[must_use]
    pub fn px_to_doc(&self, p: Point) -> Point {
        Point::new(
            (p.x - self.pan.x) / self.zoom,
            (p.y - self.pan.y) / self.zoom,
        )
    }

    /// Page-local point → document point → logical widget pixels.
    #[must_use]
    pub fn page_to_px(&self, page_origin: Point, p: Point) -> Point {
        self.doc_to_px(Point::new(page_origin.x + p.x, page_origin.y + p.y))
    }

    /// Logical widget pixels → page-local point.
    #[must_use]
    pub fn px_to_page(&self, page_origin: Point, p: Point) -> Point {
        let doc = self.px_to_doc(p);
        Point::new(doc.x - page_origin.x, doc.y - page_origin.y)
    }

    /// Page-local point → device pixels. This is the only place `dpr` is multiplied.
    #[must_use]
    pub fn page_to_device_px(&self, page_origin: Point, p: Point) -> Point {
        let logical = self.page_to_px(page_origin, p);
        Point::new(logical.x * self.dpr, logical.y * self.dpr)
    }

    /// Zoom while keeping the document point under `widget_pt` fixed.
    pub fn zoom_around_widget_point(&mut self, widget_pt: Point, new_zoom: f64) {
        let new_zoom = clamp(new_zoom, VIEWPORT_MIN_ZOOM, VIEWPORT_MAX_ZOOM);
        let anchor_doc = self.px_to_doc(widget_pt);
        self.zoom = new_zoom;
        self.pan = Point::new(
            widget_pt.x - anchor_doc.x * new_zoom,
            widget_pt.y - anchor_doc.y * new_zoom,
        );
    }

    /// Fit a document width into a viewport width and centre it horizontally.
    pub fn fit_width(&mut self, viewport_width_px: f64, doc_width_pt: f64, margin_px: f64) {
        if viewport_width_px <= 2.0 * margin_px || doc_width_pt <= 0.0 {
            return;
        }
        self.zoom = clamp(
            (viewport_width_px - 2.0 * margin_px) / doc_width_pt,
            VIEWPORT_MIN_ZOOM,
            VIEWPORT_MAX_ZOOM,
        );
        self.pan.x = (viewport_width_px - doc_width_pt * self.zoom) / 2.0;
    }

    /// Logical-pixel viewport as a document-coordinate rectangle.
    #[must_use]
    pub fn viewport_doc_rect(&self, viewport_px: Rect) -> Rect {
        let top_left = self.px_to_doc(Point::new(viewport_px.x, viewport_px.y));
        Rect {
            x: top_left.x,
            y: top_left.y,
            w: viewport_px.w / self.zoom,
            h: viewport_px.h / self.zoom,
        }
    }
}

/// The smallest cached zoom bucket at or above `zoom` (or `zoom` above the last bucket).
#[must_use]
pub fn zoom_bucket_for(zoom: f64) -> f64 {
    for bucket in ZOOM_BUCKETS {
        if bucket >= zoom - 1e-9 {
            return bucket;
        }
    }
    zoom
}

/// One page's rectangle in document coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct PageBox {
    /// Persistent page id.
    pub id: String,
    /// Top-left origin in document coordinates.
    pub origin: Point,
    /// Page width/height in points.
    pub size_pt: (f64, f64),
}

impl PageBox {
    /// Page rectangle in document coordinates.
    #[must_use]
    pub fn rect(&self) -> Rect {
        Rect::new(self.origin.x, self.origin.y, self.size_pt.0, self.size_pt.1)
    }
}

/// Vertical multi-page layout.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageLayout {
    pages: Vec<PageBox>,
    width_pt: f64,
    height_pt: f64,
}

impl PageLayout {
    /// Build the layout from a document.
    pub fn from_document(document: &Document) -> Result<Self, RenderError> {
        let mut sizes = Vec::with_capacity(document.page_order.len());
        for page_id in &document.page_order {
            let page = document
                .pages
                .get(page_id)
                .ok_or_else(|| RenderError::Invalid(format!("unknown page {page_id}")))?;
            sizes.push((page_id.clone(), page.size_pt()));
        }
        Ok(Self::from_sizes(sizes))
    }

    /// Build the layout from `(page_id, size_pt)` pairs in display order.
    #[must_use]
    pub fn from_sizes(sizes: impl IntoIterator<Item = (String, (f64, f64))>) -> Self {
        let sizes: Vec<(String, (f64, f64))> = sizes.into_iter().collect();
        let width_pt = sizes
            .iter()
            .map(|(_, (width, _))| *width)
            .fold(0.0_f64, f64::max);
        let mut y = 0.0;
        let mut pages = Vec::with_capacity(sizes.len());
        for (index, (id, (width, height))) in sizes.iter().enumerate() {
            pages.push(PageBox {
                id: id.clone(),
                origin: Point::new((width_pt - width) / 2.0, y),
                size_pt: (*width, *height),
            });
            y += height;
            if index + 1 < sizes.len() {
                y += PAGE_GAP_PT;
            }
        }
        Self {
            pages,
            width_pt,
            height_pt: y,
        }
    }

    /// Page boxes in display order.
    #[must_use]
    pub fn pages(&self) -> &[PageBox] {
        &self.pages
    }

    /// Number of pages.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pages.len()
    }

    /// True when there are no pages.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Full document size in points.
    #[must_use]
    pub fn document_size_pt(&self) -> (f64, f64) {
        (self.width_pt, self.height_pt)
    }

    /// One page box.
    #[must_use]
    pub fn page(&self, index: usize) -> Option<&PageBox> {
        self.pages.get(index)
    }

    /// Page rectangle in document coordinates.
    #[must_use]
    pub fn page_rect(&self, index: usize) -> Option<Rect> {
        self.pages.get(index).map(PageBox::rect)
    }

    /// Page origin in document coordinates.
    #[must_use]
    pub fn page_origin(&self, index: usize) -> Option<Point> {
        self.pages.get(index).map(|page| page.origin)
    }

    /// Pages intersecting a logical-pixel viewport.
    #[must_use]
    pub fn visible_pages(&self, viewport_px: Rect, transform: &ViewportTransform) -> Vec<usize> {
        self.visible_pages_in_doc(transform.viewport_doc_rect(viewport_px))
    }

    /// Pages intersecting a document-coordinate rectangle.
    #[must_use]
    pub fn visible_pages_in_doc(&self, viewport_doc: Rect) -> Vec<usize> {
        self.pages
            .iter()
            .enumerate()
            .filter(|(_, page)| page.rect().intersects_rect(&viewport_doc, 0.0))
            .map(|(index, _)| index)
            .collect()
    }

    /// Page under a document point, plus the point in page-local coordinates.
    #[must_use]
    pub fn page_at_doc_point(&self, p: Point) -> Option<(usize, Point)> {
        for (index, page) in self.pages.iter().enumerate() {
            let rect = page.rect();
            if rect.contains_point(p, 0.0) {
                return Some((index, Point::new(p.x - rect.x, p.y - rect.y)));
            }
        }
        None
    }
}

/// Clamp a viewport pan so at least part of the document stays under the viewport.
pub fn clamp_pan(
    transform: &mut ViewportTransform,
    viewport_px: Rect,
    doc_size_pt: (f64, f64),
    margin_px: f64,
) {
    let document_w = doc_size_pt.0 * transform.zoom;
    let document_h = doc_size_pt.1 * transform.zoom;
    transform.pan.x = clamp_axis(transform.pan.x, viewport_px.w, document_w, margin_px);
    transform.pan.y = clamp_axis(transform.pan.y, viewport_px.h, document_h, margin_px);
}

fn clamp_axis(pan: f64, viewport_extent: f64, document_extent: f64, margin: f64) -> f64 {
    let slack = viewport_extent - document_extent;
    if slack >= 2.0 * margin {
        clamp(pan, margin, slack - margin)
    } else if slack >= 0.0 {
        slack / 2.0
    } else {
        clamp(pan, slack - margin, margin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-9, "{a} != {b}");
    }

    #[test]
    fn round_trips() {
        let transform = ViewportTransform::new(1.75, Point::new(23.5, -17.25), 2.0);
        for point in [
            Point::new(0.0, 0.0),
            Point::new(595.0, 842.0),
            Point::new(-10.5, 42.25),
        ] {
            let back = transform.px_to_doc(transform.doc_to_px(point));
            approx(back.x, point.x);
            approx(back.y, point.y);
            let page = transform.px_to_page(
                Point::new(10.0, 20.0),
                transform.page_to_px(Point::new(10.0, 20.0), point),
            );
            approx(page.x, point.x);
            approx(page.y, point.y);
        }
    }

    #[test]
    fn cursor_anchored_zoom_is_invariant() {
        let mut transform = ViewportTransform::new(1.0, Point::new(100.0, 50.0), 1.0);
        let anchor = Point::new(300.0, 200.0);
        let before = transform.px_to_doc(anchor);
        transform.zoom_around_widget_point(anchor, 3.25);
        let after = transform.px_to_doc(anchor);
        approx(before.x, after.x);
        approx(before.y, after.y);
        approx(transform.zoom, 3.25);
    }

    #[test]
    fn zoom_buckets_never_upscale() {
        assert_eq!(zoom_bucket_for(0.3), 0.5);
        assert_eq!(zoom_bucket_for(0.5), 0.5);
        assert_eq!(zoom_bucket_for(0.6), 0.75);
        assert_eq!(zoom_bucket_for(1.3), 1.5);
        assert_eq!(zoom_bucket_for(2.0), 2.0);
        assert_eq!(zoom_bucket_for(4.5), 4.5);
    }

    #[test]
    fn fit_width_centres() {
        let mut transform = ViewportTransform::default();
        transform.fit_width(1000.0, 500.0, 20.0);
        approx(transform.zoom, 1.92);
        approx(transform.pan.x, (1000.0 - 500.0 * 1.92) / 2.0);
    }

    #[test]
    fn layout_stacks_and_centres_pages() {
        let layout = PageLayout::from_sizes(vec![
            ("a".to_string(), (595.0, 842.0)),
            ("b".to_string(), (842.0, 595.0)),
            ("c".to_string(), (300.0, 300.0)),
        ]);
        assert_eq!(layout.pages().len(), 3);
        approx(layout.pages()[1].origin.x, 0.0);
        approx(layout.pages()[0].origin.x, (842.0 - 595.0) / 2.0);
        approx(layout.pages()[2].origin.y, 842.0 + 24.0 + 595.0 + 24.0);
        approx(layout.document_size_pt().1, 842.0 + 595.0 + 300.0 + 48.0);
    }

    #[test]
    fn culls_and_hit_tests_pages() {
        let layout = PageLayout::from_sizes(vec![
            ("a".to_string(), (595.0, 842.0)),
            ("b".to_string(), (595.0, 842.0)),
        ]);
        let transform = ViewportTransform::new(1.0, Point::default(), 1.0);
        let visible = layout.visible_pages(Rect::new(0.0, 850.0, 100.0, 100.0), &transform);
        assert_eq!(visible, vec![1]);
        let (index, local) = layout.page_at_doc_point(Point::new(100.0, 880.0)).unwrap();
        assert_eq!(index, 1);
        approx(local.y, 14.0);
        assert!(layout.page_at_doc_point(Point::new(0.0, 850.0)).is_none());
    }

    #[test]
    fn page_device_pixel_uses_dpr() {
        let transform = ViewportTransform::new(2.0, Point::new(10.0, 20.0), 2.0);
        let point = transform.page_to_device_px(Point::new(5.0, 7.0), Point::new(1.0, 2.0));
        approx(point.x, (5.0 + 1.0) * 2.0 * 2.0 + 10.0 * 2.0);
        approx(point.y, (7.0 + 2.0) * 2.0 * 2.0 + 20.0 * 2.0);
    }

    #[test]
    fn pan_clamping_keeps_margin() {
        let mut transform = ViewportTransform::new(1.0, Point::new(5000.0, -5000.0), 1.0);
        clamp_pan(
            &mut transform,
            Rect::new(0.0, 0.0, 800.0, 600.0),
            (1000.0, 842.0),
            10.0,
        );
        assert!(transform.pan.x <= 10.0);
        assert!(transform.pan.y >= 600.0 - 842.0 - 10.0);

        let mut centred = ViewportTransform::new(1.0, Point::new(400.0, 300.0), 1.0);
        clamp_pan(
            &mut centred,
            Rect::new(0.0, 0.0, 800.0, 600.0),
            (795.0, 595.0),
            10.0,
        );
        approx(centred.pan.x, 2.5);
        approx(centred.pan.y, 2.5);
    }

    #[test]
    fn core_zoom_constants_are_not_used_for_viewport_limits() {
        let viewport_min = VIEWPORT_MIN_ZOOM;
        let viewport_max = VIEWPORT_MAX_ZOOM;
        let core_min = skrivelio_core::units::MIN_ZOOM;
        let core_max = skrivelio_core::units::MAX_ZOOM;
        assert!(viewport_min < core_min);
        assert!(viewport_max > core_max);
    }
}
