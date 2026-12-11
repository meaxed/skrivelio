//! Pure geometry: points, rectangles, rotation and the page transform.
//!
//! All lengths are PDF points unless the name says otherwise (`px` = logical widget pixels).

use crate::units::{clamp, MAX_ZOOM, MIN_ZOOM};
use thiserror::Error;

/// Errors raised by geometry constructors.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum GeometryError {
    /// A rectangle was constructed with a negative width or height.
    #[error("negative rectangle size: {w}x{h}")]
    NegativeSize {
        /// Requested width.
        w: f64,
        /// Requested height.
        h: f64,
    },
}

/// A point in a two-dimensional coordinate system.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f64,
    /// Vertical coordinate.
    pub y: f64,
}

impl Point {
    /// Construct a point.
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Scale both coordinates by a factor.
    #[must_use]
    pub fn scaled(self, factor: f64) -> Self {
        Self {
            x: self.x * factor,
            y: self.y * factor,
        }
    }

    /// Convert to a tuple.
    #[must_use]
    pub const fn as_tuple(self) -> (f64, f64) {
        (self.x, self.y)
    }
}

impl std::ops::Add for Point {
    type Output = Point;

    fn add(self, other: Point) -> Point {
        Point::new(self.x + other.x, self.y + other.y)
    }
}

impl std::ops::Sub for Point {
    type Output = Point;

    fn sub(self, other: Point) -> Point {
        Point::new(self.x - other.x, self.y - other.y)
    }
}

/// Axis-aligned rectangle in the unrotated local frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width (must be non-negative).
    pub w: f64,
    /// Height (must be non-negative).
    pub h: f64,
}

impl Rect {
    /// Construct a rectangle, rejecting negative sizes.
    pub fn try_new(x: f64, y: f64, w: f64, h: f64) -> Result<Self, GeometryError> {
        if w < 0.0 || h < 0.0 {
            return Err(GeometryError::NegativeSize { w, h });
        }
        Ok(Self { x, y, w, h })
    }

    /// Construct a rectangle without checking its size.
    ///
    /// Prefer [`Rect::try_new`] at public boundaries; model validation still checks sizes.
    #[must_use]
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    /// Axis-aligned rectangle between two points.
    #[must_use]
    pub fn from_points(a: Point, b: Point) -> Self {
        let x = a.x.min(b.x);
        let y = a.y.min(b.y);
        Self {
            x,
            y,
            w: (a.x - b.x).abs(),
            h: (a.y - b.y).abs(),
        }
    }

    /// Rectangle anchored at the origin with the given size.
    #[must_use]
    pub const fn from_size(w: f64, h: f64) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w,
            h,
        }
    }

    /// Left edge.
    #[must_use]
    pub const fn left(&self) -> f64 {
        self.x
    }

    /// Top edge.
    #[must_use]
    pub const fn top(&self) -> f64 {
        self.y
    }

    /// Right edge.
    #[must_use]
    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    /// Bottom edge.
    #[must_use]
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    /// Rectangle centre.
    #[must_use]
    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// True when either dimension is zero.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.w == 0.0 || self.h == 0.0
    }

    /// Corners in clockwise order starting top-left.
    #[must_use]
    pub fn corners(&self) -> [Point; 4] {
        [
            Point::new(self.left(), self.top()),
            Point::new(self.right(), self.top()),
            Point::new(self.right(), self.bottom()),
            Point::new(self.left(), self.bottom()),
        ]
    }

    /// Point containment with an optional tolerance.
    #[must_use]
    pub fn contains_point(&self, point: Point, tolerance: f64) -> bool {
        self.left() - tolerance <= point.x
            && point.x <= self.right() + tolerance
            && self.top() - tolerance <= point.y
            && point.y <= self.bottom() + tolerance
    }

    /// True if `other` is fully enclosed (marquee default).
    #[must_use]
    pub fn contains_rect(&self, other: &Rect, tolerance: f64) -> bool {
        other.left() >= self.left() - tolerance
            && other.top() >= self.top() - tolerance
            && other.right() <= self.right() + tolerance
            && other.bottom() <= self.bottom() + tolerance
    }

    /// True if the two rectangles overlap (or touch within the tolerance).
    #[must_use]
    pub fn intersects_rect(&self, other: &Rect, tolerance: f64) -> bool {
        !(other.left() > self.right() + tolerance
            || other.right() < self.left() - tolerance
            || other.top() > self.bottom() + tolerance
            || other.bottom() < self.top() - tolerance)
    }

    /// Translate by an offset.
    #[must_use]
    pub fn translated(&self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: self.w,
            h: self.h,
        }
    }

    /// Grow by a margin on every side.
    #[must_use]
    pub fn expanded(&self, margin: f64) -> Self {
        Self {
            x: self.x - margin,
            y: self.y - margin,
            w: self.w + 2.0 * margin,
            h: self.h + 2.0 * margin,
        }
    }

    /// Smallest rectangle containing both inputs.
    #[must_use]
    pub fn union(&self, other: &Rect) -> Self {
        let left = self.left().min(other.left());
        let top = self.top().min(other.top());
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        }
    }

    /// Convert to a `(x, y, w, h)` tuple.
    #[must_use]
    pub const fn as_tuple(&self) -> (f64, f64, f64, f64) {
        (self.x, self.y, self.w, self.h)
    }
}

/// Rotate a point around a centre.
#[must_use]
pub fn rotate_point(point: Point, center: Point, degrees: f64) -> Point {
    if degrees == 0.0 {
        return point;
    }
    let radians = degrees.to_radians();
    let (sin_a, cos_a) = radians.sin_cos();
    let dx = point.x - center.x;
    let dy = point.y - center.y;
    Point::new(
        center.x + dx * cos_a - dy * sin_a,
        center.y + dx * sin_a + dy * cos_a,
    )
}

/// Corners of a rectangle rotated about its centre.
#[must_use]
pub fn rotated_corners(rect: &Rect, degrees: f64) -> [Point; 4] {
    let center = rect.center();
    let corners = rect.corners();
    [
        rotate_point(corners[0], center, degrees),
        rotate_point(corners[1], center, degrees),
        rotate_point(corners[2], center, degrees),
        rotate_point(corners[3], center, degrees),
    ]
}

/// Axis-aligned bounds of a rotated rectangle.
#[must_use]
pub fn rotated_bounds(rect: &Rect, degrees: f64) -> Rect {
    if degrees % 360.0 == 0.0 {
        return *rect;
    }
    let corners = rotated_corners(rect, degrees);
    let mut min_x = corners[0].x;
    let mut max_x = corners[0].x;
    let mut min_y = corners[0].y;
    let mut max_y = corners[0].y;
    for point in corners.iter().skip(1) {
        min_x = min_x.min(point.x);
        max_x = max_x.max(point.x);
        min_y = min_y.min(point.y);
        max_y = max_y.max(point.y);
    }
    Rect {
        x: min_x,
        y: min_y,
        w: max_x - min_x,
        h: max_y - min_y,
    }
}

/// Maps page points to logical widget pixels.
///
/// `zoom` is logical pixels per point (1.0 = 72 px per inch logically).
/// `dpr` is only used for raster caches, never for painting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageTransform {
    /// Logical pixels per point.
    pub zoom: f64,
    /// Device pixel ratio (raster caches only).
    pub dpr: f64,
    /// Translation in logical pixels.
    pub offset: Point,
}

impl Default for PageTransform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            dpr: 1.0,
            offset: Point::default(),
        }
    }
}

impl PageTransform {
    /// Construct a transform.
    #[must_use]
    pub const fn new(zoom: f64, dpr: f64, offset: Point) -> Self {
        Self { zoom, dpr, offset }
    }

    /// Logical pixels per point.
    #[must_use]
    pub const fn scale(&self) -> f64 {
        self.zoom
    }

    /// Device pixels per point.
    #[must_use]
    pub const fn device_scale(&self) -> f64 {
        self.zoom * self.dpr
    }

    /// Page point to logical pixels.
    #[must_use]
    pub fn page_to_px(&self, point: Point) -> Point {
        Point::new(
            point.x * self.zoom + self.offset.x,
            point.y * self.zoom + self.offset.y,
        )
    }

    /// Logical pixels back to page points.
    #[must_use]
    pub fn px_to_page(&self, point: Point) -> Point {
        Point::new(
            (point.x - self.offset.x) / self.zoom,
            (point.y - self.offset.y) / self.zoom,
        )
    }

    /// Page point to device pixels.
    #[must_use]
    pub fn page_to_device_px(&self, point: Point) -> Point {
        Point::new(
            point.x * self.device_scale() + self.offset.x * self.dpr,
            point.y * self.device_scale() + self.offset.y * self.dpr,
        )
    }

    /// Page rectangle to logical pixel rectangle.
    #[must_use]
    pub fn page_rect_to_px(&self, rect: &Rect) -> Rect {
        let top_left = self.page_to_px(Point::new(rect.x, rect.y));
        Rect {
            x: top_left.x,
            y: top_left.y,
            w: rect.w * self.zoom,
            h: rect.h * self.zoom,
        }
    }

    /// Return a transform with a new zoom that keeps the page point under `anchor_px`.
    #[must_use]
    pub fn with_zoom_at(&self, zoom: f64, anchor_px: Point) -> Self {
        let new_zoom = clamp(zoom, MIN_ZOOM, MAX_ZOOM);
        let page_point = self.px_to_page(anchor_px);
        let offset = Point::new(
            anchor_px.x - page_point.x * new_zoom,
            anchor_px.y - page_point.y * new_zoom,
        );
        Self {
            zoom: new_zoom,
            dpr: self.dpr,
            offset,
        }
    }

    /// Translate the viewport.
    #[must_use]
    pub fn translated(&self, dx: f64, dy: f64) -> Self {
        Self {
            zoom: self.zoom,
            dpr: self.dpr,
            offset: Point::new(self.offset.x + dx, self.offset.y + dy),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-9, "{a} != {b}");
    }

    #[test]
    fn rect_basics() {
        let rect = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!(
            (rect.left(), rect.top(), rect.right(), rect.bottom()),
            (10.0, 20.0, 110.0, 70.0)
        );
        assert_eq!(rect.center(), Point::new(60.0, 45.0));
        assert!(rect.contains_point(Point::new(10.0, 20.0), 0.0));
        assert!(rect.contains_point(Point::new(109.0, 69.0), 0.0));
        assert!(!rect.contains_point(Point::new(111.0, 69.0), 0.0));
        assert_eq!(rect.expanded(5.0).as_tuple(), (5.0, 15.0, 110.0, 60.0));
        assert_eq!(
            rect.translated(2.0, 3.0).as_tuple(),
            (12.0, 23.0, 100.0, 50.0)
        );
    }

    #[test]
    fn negative_size_rejected() {
        assert!(Rect::try_new(0.0, 0.0, -1.0, 10.0).is_err());
    }

    #[test]
    fn from_points_normalises() {
        assert_eq!(
            Rect::from_points(Point::new(50.0, 10.0), Point::new(10.0, 60.0)).as_tuple(),
            (10.0, 10.0, 40.0, 50.0)
        );
    }

    #[test]
    fn contains_versus_intersects() {
        let marquee = Rect::new(0.0, 0.0, 100.0, 100.0);
        let inside = Rect::new(10.0, 10.0, 20.0, 20.0);
        let partial = Rect::new(90.0, 90.0, 30.0, 30.0);
        let disjoint = Rect::new(200.0, 200.0, 10.0, 10.0);
        let touching = Rect::new(100.0, 10.0, 10.0, 10.0);

        assert!(marquee.contains_rect(&inside, 0.0));
        assert!(!marquee.contains_rect(&partial, 0.0));
        assert!(!marquee.contains_rect(&disjoint, 0.0));
        assert!(!marquee.contains_rect(&touching, 0.0));
        assert!(marquee.contains_rect(&marquee, 0.0));

        assert!(marquee.intersects_rect(&inside, 0.0));
        assert!(marquee.intersects_rect(&partial, 0.0));
        assert!(!marquee.intersects_rect(&disjoint, 0.0));
        assert!(marquee.intersects_rect(&touching, 0.0));
    }

    #[test]
    fn rotation_and_bounds() {
        let center = Point::new(0.0, 0.0);
        approx(rotate_point(Point::new(10.0, 0.0), center, 90.0).x, 0.0);
        approx(rotate_point(Point::new(10.0, 0.0), center, 90.0).y, 10.0);

        let wide = Rect::new(0.0, 0.0, 200.0, 100.0);
        let quarter = rotated_bounds(&wide, 90.0);
        approx(quarter.w, 100.0);
        approx(quarter.h, 200.0);
        assert_eq!(rotated_bounds(&wide, 0.0), wide);
        assert_eq!(rotated_bounds(&wide, 360.0), wide);

        let diagonal = rotated_bounds(&Rect::new(0.0, 0.0, 10.0, 10.0), 45.0);
        approx(diagonal.w, 10.0 * std::f64::consts::SQRT_2);
    }

    #[test]
    fn page_transform_round_trip_and_zoom() {
        let transform = PageTransform::new(1.5, 2.0, Point::new(37.5, -12.25));
        for point in [
            Point::new(0.0, 0.0),
            Point::new(210.0, 297.0),
            Point::new(-5.5, 100.25),
        ] {
            let back = transform.px_to_page(transform.page_to_px(point));
            approx(back.x, point.x);
            approx(back.y, point.y);
        }

        let zoomed = PageTransform::new(2.0, 2.0, Point::default());
        assert_eq!(zoomed.scale(), 2.0);
        assert_eq!(zoomed.device_scale(), 4.0);
        assert_eq!(
            zoomed.page_to_device_px(Point::new(10.0, 10.0)),
            Point::new(40.0, 40.0)
        );

        let anchor = Point::new(300.0, 200.0);
        let base = PageTransform::new(1.0, 1.0, Point::new(100.0, 50.0));
        let expected = base.px_to_page(anchor);
        let next = base.with_zoom_at(2.0, anchor);
        let landed = next.page_to_px(expected);
        approx(landed.x, anchor.x);
        approx(landed.y, anchor.y);

        assert_eq!(
            PageTransform::default()
                .with_zoom_at(100.0, Point::default())
                .zoom,
            4.0
        );
        assert_eq!(
            PageTransform::default()
                .with_zoom_at(0.001, Point::default())
                .zoom,
            0.25
        );
    }

    #[test]
    fn page_rect_to_px() {
        let transform = PageTransform::new(2.0, 1.0, Point::new(10.0, 20.0));
        assert_eq!(
            transform
                .page_rect_to_px(&Rect::new(0.0, 0.0, 100.0, 50.0))
                .as_tuple(),
            (10.0, 20.0, 200.0, 100.0)
        );
    }
}
