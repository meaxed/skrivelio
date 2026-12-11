//! Ephemeral precision ruler / set-square and measurement HUD overlays.
//!
//! Ruler coordinates are document points in the same top-left, y-down space as the canvas. Angles
//! use the engineering convention `0° = right`, `+90° = up`, `270°/-90° = down`. The ruler is never
//! persisted or exported.

use crate::viewport::ViewportTransform;
use skrivelio_core::geometry::Point;
use skrivelio_core::units::mm_to_pt;

/// Ruler body thickness in points.
pub const RULER_THICKNESS_PT: f64 = 38.0;
/// Default ruler length in centimetres.
pub const DEFAULT_RULER_LENGTH_CM: f64 = 18.0;

/// Convert centimetres to document points.
#[must_use]
pub fn cm_to_pt(cm: f64) -> f64 {
    mm_to_pt(cm * 10.0)
}

/// Convert document points to centimetres.
#[must_use]
pub fn pt_to_cm(pt: f64) -> f64 {
    pt / mm_to_pt(10.0)
}

/// Ephemeral UI state for the on-canvas ruler.
#[derive(Clone, Debug, PartialEq)]
pub struct RulerState {
    /// Whether the ruler is shown.
    pub visible: bool,
    /// Start of the `0 cm` mark in document points.
    pub origin_pt: Point,
    /// Ruler angle in degrees (`0` right, `+90` up).
    pub angle_deg: f64,
    /// Ruler length in centimetres.
    pub length_cm: f64,
    /// Whether edge snapping is enabled.
    pub snap_enabled: bool,
}

impl Default for RulerState {
    fn default() -> Self {
        Self {
            visible: false,
            origin_pt: Point::default(),
            angle_deg: 0.0,
            length_cm: DEFAULT_RULER_LENGTH_CM,
            snap_enabled: true,
        }
    }
}

impl RulerState {
    /// Ruler length in points.
    #[must_use]
    pub fn length_pt(&self) -> f64 {
        cm_to_pt(self.length_cm.max(0.1))
    }

    /// Unit vector along the straightedge in document coordinates.
    #[must_use]
    pub fn edge_dir(&self) -> Point {
        let radians = self.angle_deg.to_radians();
        Point::new(radians.cos(), -radians.sin())
    }

    /// Unit vector into the ruler body in document coordinates.
    #[must_use]
    pub fn body_normal(&self) -> Point {
        let radians = self.angle_deg.to_radians();
        Point::new(radians.sin(), radians.cos())
    }

    /// Centre of the circular rotate handle at the far end.
    #[must_use]
    pub fn rotate_handle(&self) -> Point {
        let edge = self.edge_dir();
        let normal = self.body_normal();
        let length = self.length_pt();
        Point::new(
            self.origin_pt.x + edge.x * length + normal.x * RULER_THICKNESS_PT / 2.0,
            self.origin_pt.y + edge.y * length + normal.y * RULER_THICKNESS_PT / 2.0,
        )
    }

    /// Hit-test the ruler body.
    #[must_use]
    pub fn hit_test_body(&self, doc_pt: Point, tol_pt: f64) -> bool {
        let (along, normal) = self.edge_coords(doc_pt);
        along >= -tol_pt
            && along <= self.length_pt() + tol_pt
            && normal >= -tol_pt
            && normal <= RULER_THICKNESS_PT + tol_pt
    }

    /// Hit-test the rotate handle (screen-constant radius at `zoom`).
    #[must_use]
    pub fn hit_test_rotate_handle(&self, doc_pt: Point, zoom: f64) -> bool {
        let handle = self.rotate_handle();
        let radius = 10.0 / zoom.max(1e-6);
        (doc_pt.x - handle.x).hypot(doc_pt.y - handle.y) <= radius
    }

    /// Project a point onto the straightedge and optionally quantize to the nearest millimetre.
    #[must_use]
    pub fn snap_point(&self, doc_pt: Point, tol_pt: f64, snap_mm: bool) -> Option<(Point, f64)> {
        if !self.visible || !self.snap_enabled {
            return None;
        }
        let (along, normal) = self.edge_coords(doc_pt);
        let length = self.length_pt();
        if along < -tol_pt || along > length + tol_pt || normal.abs() > tol_pt {
            return None;
        }
        let mut along = along.clamp(0.0, length);
        if snap_mm {
            let millimetre = mm_to_pt(1.0);
            along = (along / millimetre).round() * millimetre;
        }
        let edge = self.edge_dir();
        Some((
            Point::new(
                self.origin_pt.x + edge.x * along,
                self.origin_pt.y + edge.y * along,
            ),
            pt_to_cm(along),
        ))
    }

    /// Rotate the ruler, normalizing into `0..360`.
    pub fn set_angle(&mut self, angle_deg: f64) {
        self.angle_deg = angle_deg.rem_euclid(360.0);
    }

    fn edge_coords(&self, doc_pt: Point) -> (f64, f64) {
        let dx = doc_pt.x - self.origin_pt.x;
        let dy = doc_pt.y - self.origin_pt.y;
        let edge = self.edge_dir();
        let normal = self.body_normal();
        (dx * edge.x + dy * edge.y, dx * normal.x + dy * normal.y)
    }
}

fn setup_text(cr: &cairo::Context, size: f64) {
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    cr.set_font_size(size);
}

/// Paint the translucent ruler, ticks, protractor and rotate handle.
pub fn paint_ruler(cr: &cairo::Context, viewport: &ViewportTransform, ruler: &RulerState) {
    if !ruler.visible {
        return;
    }
    let zoom = viewport.zoom.max(1e-6);
    let origin = viewport.doc_to_px(ruler.origin_pt);
    let edge = ruler.edge_dir();
    let normal = ruler.body_normal();
    let edge_px = Point::new(edge.x, edge.y);
    let normal_px = Point::new(normal.x, normal.y);
    let length_px = ruler.length_pt() * zoom;
    let thickness_px = RULER_THICKNESS_PT * zoom;
    let far = Point::new(
        origin.x + edge_px.x * length_px,
        origin.y + edge_px.y * length_px,
    );
    let far_body = Point::new(
        far.x + normal_px.x * thickness_px,
        far.y + normal_px.y * thickness_px,
    );
    let origin_body = Point::new(
        origin.x + normal_px.x * thickness_px,
        origin.y + normal_px.y * thickness_px,
    );

    let _ = cr.save();
    cr.move_to(origin.x, origin.y);
    cr.line_to(far.x, far.y);
    cr.line_to(far_body.x, far_body.y);
    cr.line_to(origin_body.x, origin_body.y);
    cr.close_path();
    cr.set_source_rgba(0.48, 0.72, 0.98, 0.18);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.12, 0.35, 0.65, 0.85);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    setup_text(cr, 9.0);
    let millimetre = mm_to_pt(1.0);
    let length_mm = (ruler.length_pt() / millimetre).floor() as i64;
    for index in 0..=length_mm {
        let along_pt = index as f64 * millimetre;
        if along_pt > ruler.length_pt() + 1e-6 {
            break;
        }
        let major = index % 10 == 0;
        let medium = index % 5 == 0;
        if !major && !medium && zoom < 0.5 {
            continue;
        }
        let tick = if major {
            16.0
        } else if medium {
            10.0
        } else {
            5.0
        };
        let base = Point::new(
            origin.x + edge_px.x * along_pt * zoom,
            origin.y + edge_px.y * along_pt * zoom,
        );
        cr.move_to(base.x, base.y);
        cr.line_to(base.x + normal_px.x * tick, base.y + normal_px.y * tick);
        cr.set_source_rgba(0.08, 0.24, 0.46, 0.9);
        cr.set_line_width(if major { 1.3 } else { 0.8 });
        let _ = cr.stroke();
        if major {
            let label = format!("{}", index / 10);
            let text = Point::new(
                base.x + normal_px.x * (tick + 11.0),
                base.y + normal_px.y * (tick + 11.0),
            );
            let _ = cr.save();
            cr.translate(text.x, text.y);
            cr.rotate(-ruler.angle_deg.to_radians());
            cr.set_source_rgba(0.07, 0.2, 0.4, 0.95);
            cr.move_to(0.0, 0.0);
            let _ = cr.show_text(&label);
            let _ = cr.restore();
        }
    }

    // Protractor arc and angle pill at the origin.
    cr.set_source_rgba(0.12, 0.35, 0.65, 0.7);
    cr.set_line_width(1.0);
    cr.arc(origin.x, origin.y, 22.0, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();
    cr.move_to(origin.x - 28.0, origin.y);
    cr.line_to(origin.x + 28.0, origin.y);
    cr.move_to(origin.x, origin.y - 28.0);
    cr.line_to(origin.x, origin.y + 28.0);
    let _ = cr.stroke();

    let pill = format!("{:.1}°", ruler.angle_deg);
    let pill_anchor = Point::new(
        origin.x + normal_px.x * (thickness_px + 20.0),
        origin.y + normal_px.y * (thickness_px + 20.0),
    );
    paint_pill(
        cr,
        pill_anchor,
        &pill,
        (0.08, 0.16, 0.26, 0.90),
        (0.95, 0.97, 1.0),
    );

    let handle = viewport.doc_to_px(ruler.rotate_handle());
    cr.arc(handle.x, handle.y, 7.0, 0.0, std::f64::consts::TAU);
    cr.set_source_rgb(1.0, 1.0, 1.0);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.12, 0.35, 0.65, 1.0);
    let _ = cr.stroke();

    let _ = cr.restore();
}

/// Paint a compact dark measurement badge near a widget-space anchor.
pub fn paint_measurement_hud(cr: &cairo::Context, anchor_px: Point, label: &str) {
    paint_pill(
        cr,
        Point::new(anchor_px.x + 14.0, anchor_px.y - 22.0),
        label,
        (0.07, 0.09, 0.11, 0.9),
        (0.98, 0.99, 1.0),
    );
}

fn paint_pill(
    cr: &cairo::Context,
    top_left: Point,
    label: &str,
    background: (f64, f64, f64, f64),
    foreground: (f64, f64, f64),
) {
    setup_text(cr, 12.0);
    let Ok(extents) = cr.text_extents(label) else {
        return;
    };
    let padding_x = 8.0;
    let padding_y = 5.0;
    let width = extents.width() + 2.0 * padding_x;
    let height = extents.height() + 2.0 * padding_y;
    let radius = height / 2.0;
    let x = top_left.x;
    let y = top_left.y;
    let _ = cr.save();
    rounded_rect(cr, x, y, width, height, radius);
    cr.set_source_rgba(background.0, background.1, background.2, background.3);
    let _ = cr.fill();
    cr.set_source_rgb(foreground.0, foreground.1, foreground.2);
    cr.move_to(x + padding_x, y + padding_y - extents.y_bearing());
    let _ = cr.show_text(label);
    let _ = cr.restore();
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w / 2.0).min(h / 2.0);
    cr.new_path();
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        1.5 * std::f64::consts::PI,
    );
    cr.arc(
        x + w - r,
        y + r,
        r,
        1.5 * std::f64::consts::PI,
        2.0 * std::f64::consts::PI,
    );
    cr.arc(x + w - r, y + h - r, r, 0.0, 0.5 * std::f64::consts::PI);
    cr.arc(
        x + r,
        y + h - r,
        r,
        0.5 * std::f64::consts::PI,
        std::f64::consts::PI,
    );
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: Point, b: Point) {
        assert!(
            (a.x - b.x).abs() < 1e-6 && (a.y - b.y).abs() < 1e-6,
            "{a:?} != {b:?}"
        );
    }

    #[test]
    fn calibration_and_angles() {
        assert!((cm_to_pt(1.0) - mm_to_pt(10.0)).abs() < 1e-9);
        let mut ruler = RulerState {
            visible: true,
            origin_pt: Point::new(100.0, 200.0),
            ..RulerState::default()
        };
        assert_eq!(ruler.angle_deg, 0.0);
        approx(ruler.edge_dir(), Point::new(1.0, 0.0));
        approx(ruler.body_normal(), Point::new(0.0, 1.0));
        ruler.set_angle(90.0);
        assert!((ruler.edge_dir().x).abs() < 1e-9);
        assert!((ruler.edge_dir().y + 1.0).abs() < 1e-9);
        ruler.set_angle(45.0);
        assert!((ruler.edge_dir().x - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9);
    }

    #[test]
    fn snapping_projects_and_quantizes_to_millimetres() {
        let mut ruler = RulerState {
            visible: true,
            origin_pt: Point::new(10.0, 10.0),
            ..RulerState::default()
        };
        for angle in [0.0, 30.0, 45.0, 90.0] {
            ruler.set_angle(angle);
            let edge = ruler.edge_dir();
            let normal = ruler.body_normal();
            let along = cm_to_pt(3.0);
            let point = Point::new(
                ruler.origin_pt.x + edge.x * along + normal.x * 1.0,
                ruler.origin_pt.y + edge.y * along + normal.y * 1.0,
            );
            let (snapped, along_cm) = ruler.snap_point(point, 5.0, true).unwrap();
            assert!((along_cm - 3.0).abs() < 1e-9, "angle {angle}");
            assert!(
                (snapped.x - (ruler.origin_pt.x + edge.x * along)).abs() < 1e-6
                    && (snapped.y - (ruler.origin_pt.y + edge.y * along)).abs() < 1e-6
            );
        }
        ruler.set_angle(0.0);
        let point = Point::new(10.0 + mm_to_pt(10.4), 10.5);
        let (_, along_cm) = ruler.snap_point(point, 3.0, true).unwrap();
        assert!((along_cm - 1.0).abs() < 1e-9);
    }

    #[test]
    fn hit_tests_and_non_blank_painting() {
        let ruler = RulerState {
            visible: true,
            origin_pt: Point::new(50.0, 100.0),
            ..RulerState::default()
        };
        assert!(ruler.hit_test_body(Point::new(60.0, 110.0), 2.0));
        assert!(!ruler.hit_test_body(Point::new(60.0, 200.0), 2.0));
        assert!(ruler.hit_test_rotate_handle(ruler.rotate_handle(), 1.0));

        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 600).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            let viewport = ViewportTransform::new(1.0, Point::new(0.0, 0.0), 1.0);
            paint_ruler(&cr, &viewport, &ruler);
            paint_measurement_hud(&cr, Point::new(200.0, 200.0), "4.50 cm · 30.0°");
            surface.flush();
        }
        let data = surface.data().unwrap();
        assert!(data.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
    }
}
