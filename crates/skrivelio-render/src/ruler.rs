//! Ephemeral precision set square (Geodreieck) and measurement HUD overlays.
//!
//! The set square is an isosceles right triangle whose hypotenuse is the measuring edge. Ruler
//! coordinates are document points in the same top-left, y-down space as the canvas. Angles use
//! the engineering convention `0° = right`, `+90° = up`, `270°/-90° = down`. The set square is
//! never persisted or exported.

use crate::viewport::ViewportTransform;
use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::units::mm_to_pt;

/// Default set-square hypotenuse length in centimetres.
pub const DEFAULT_RULER_LENGTH_CM: f64 = 18.0;
/// Smallest allowed hypotenuse length in centimetres.
const MIN_RULER_LENGTH_CM: f64 = 10.0;
/// Largest allowed hypotenuse length in centimetres.
const MAX_RULER_LENGTH_CM: f64 = 60.0;

/// Padding around the triangle for the protractor labels, guide lines and rotate handle.
const RULER_OVERLAY_PADDING_PX: f64 = 48.0;
/// Protractor radius as a fraction of the hypotenuse length.
const PROTRACTOR_RADIUS_RATIO: f64 = 0.30;
/// Depth of the protractor centre below the hypotenuse as a fraction of its length.
const PROTRACTOR_INSET_RATIO: f64 = 0.055;
/// Radial inset of the inner degree-label row from the arc as a fraction of its length.
const PROTRACTOR_LABEL_INSET_RATIO: f64 = 0.080;
/// Radial offset of the outer degree-label row from the arc as a fraction of the hypotenuse.
const PROTRACTOR_LABEL_OUTSET_RATIO: f64 = 0.030;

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

/// End knob of the set square.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RulerHandle {
    /// Knob at the left end of the hypotenuse.
    Left,
    /// Knob at the right end of the hypotenuse.
    Right,
}

/// Ephemeral UI state for the on-canvas set square.
#[derive(Clone, Debug, PartialEq)]
pub struct RulerState {
    /// Whether the set square is shown.
    pub visible: bool,
    /// Left end of the hypotenuse in document points.
    pub origin_pt: Point,
    /// Set-square angle in degrees (`0` right, `+90` up).
    pub angle_deg: f64,
    /// Hypotenuse length in centimetres.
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
    /// Hypotenuse length in points.
    #[must_use]
    pub fn length_pt(&self) -> f64 {
        let length_cm = if self.length_cm.is_finite() {
            self.length_cm
        } else {
            DEFAULT_RULER_LENGTH_CM
        };
        cm_to_pt(length_cm.clamp(MIN_RULER_LENGTH_CM, MAX_RULER_LENGTH_CM))
    }

    /// Set the hypotenuse length, clamped to the supported range.
    pub fn set_length_cm(&mut self, length_cm: f64) {
        if length_cm.is_finite() {
            self.length_cm = length_cm.clamp(MIN_RULER_LENGTH_CM, MAX_RULER_LENGTH_CM);
        }
    }

    /// Radius of the protractor semicircle in points; scales with the hypotenuse.
    #[must_use]
    pub fn protractor_radius_pt(&self) -> f64 {
        self.length_pt() * PROTRACTOR_RADIUS_RATIO
    }

    /// Centre `0 cm` mark of the hypotenuse scale in document points.
    #[must_use]
    pub fn zero_pt(&self) -> Point {
        let edge = self.edge_dir();
        let half = self.length_pt() / 2.0;
        Point::new(
            self.origin_pt.x + edge.x * half,
            self.origin_pt.y + edge.y * half,
        )
    }

    /// Move the set square so the triangle centroid sits on `center_pt`.
    pub fn center_on(&mut self, center_pt: Point) {
        let edge = self.edge_dir();
        let normal = self.body_normal();
        let half = self.length_pt() / 2.0;
        self.origin_pt = Point::new(
            center_pt.x - edge.x * half - normal.x * half / 3.0,
            center_pt.y - edge.y * half - normal.y * half / 3.0,
        );
    }

    /// Aim the right knob at `doc_pt`, keeping the left end fixed.
    ///
    /// The direction to the point sets the rotation; its distance from the left end sets the size,
    /// so dragging the knob towards or away from the other end resizes the set square. When
    /// `angle_snap_deg` is set, the angle is quantized to that increment.
    pub fn aim_handle(&mut self, doc_pt: Point, angle_snap_deg: Option<f64>) {
        let anchor = self.origin_pt;
        self.aim_handle_from(anchor, RulerHandle::Right, doc_pt, angle_snap_deg);
    }

    /// Aim one end knob at `doc_pt`, keeping the opposite end (the `anchor`) fixed.
    ///
    /// Dragging either knob sets both the ruler angle and its hypotenuse length, so both ends
    /// rotate and resize the set square symmetrically.
    pub fn aim_handle_from(
        &mut self,
        anchor: Point,
        side: RulerHandle,
        doc_pt: Point,
        angle_snap_deg: Option<f64>,
    ) {
        let dx = doc_pt.x - anchor.x;
        let dy = doc_pt.y - anchor.y;
        let distance = dx.hypot(dy).max(1e-9);
        let mut angle = match side {
            // The edge points from the fixed left end towards the dragged right knob.
            RulerHandle::Right => (-dy).atan2(dx).to_degrees(),
            // The edge points from the fixed right end back towards the dragged left knob.
            RulerHandle::Left => dy.atan2(-dx).to_degrees(),
        };
        if let Some(step) = angle_snap_deg.filter(|step| *step > 0.0) {
            angle = (angle / step).round() * step;
        }
        self.set_angle(angle);
        self.set_length_cm(pt_to_cm(distance));
        let edge = self.edge_dir();
        let length = self.length_pt();
        self.origin_pt = match side {
            RulerHandle::Right => anchor,
            RulerHandle::Left => Point::new(anchor.x - edge.x * length, anchor.y - edge.y * length),
        };
    }

    /// Place the set square from a drag between its two end knobs.
    ///
    /// `start_pt` becomes the left knob, the direction to `end_pt` sets the rotation, and the
    /// distance sets the hypotenuse length. Lengths below the minimum clamp to the minimum size,
    /// so short drags still orient the ruler at its smallest supported size.
    pub fn place_from_drag(&mut self, start_pt: Point, end_pt: Point, angle_snap_deg: Option<f64>) {
        self.visible = true;
        self.origin_pt = start_pt;
        let dx = end_pt.x - start_pt.x;
        let dy = end_pt.y - start_pt.y;
        let distance = dx.hypot(dy);
        if distance > 1e-9 {
            let mut angle = (-dy).atan2(dx).to_degrees();
            if let Some(step) = angle_snap_deg.filter(|step| *step > 0.0) {
                angle = (angle / step).round() * step;
            }
            self.set_angle(angle);
        }
        self.set_length_cm(pt_to_cm(distance));
    }

    /// Right-angle corner (back apex) of the triangle in document points.
    #[must_use]
    pub fn apex(&self) -> Point {
        let zero = self.zero_pt();
        let normal = self.body_normal();
        let half = self.length_pt() / 2.0;
        Point::new(zero.x + normal.x * half, zero.y + normal.y * half)
    }

    /// Unit vector along the straightedge in document coordinates.
    #[must_use]
    pub fn edge_dir(&self) -> Point {
        let radians = self.angle_deg.to_radians();
        Point::new(radians.cos(), -radians.sin())
    }

    /// Unit vector into the triangle body in document coordinates.
    #[must_use]
    pub fn body_normal(&self) -> Point {
        let radians = self.angle_deg.to_radians();
        Point::new(radians.sin(), radians.cos())
    }

    /// Centre of the right-end rotate handle on the front edge.
    #[must_use]
    pub fn rotate_handle(&self) -> Point {
        let edge = self.edge_dir();
        let length = self.length_pt();
        Point::new(
            self.origin_pt.x + edge.x * length,
            self.origin_pt.y + edge.y * length,
        )
    }

    /// Position of one of the two end knobs.
    #[must_use]
    pub fn handle(&self, side: RulerHandle) -> Point {
        match side {
            RulerHandle::Left => self.origin_pt,
            RulerHandle::Right => self.rotate_handle(),
        }
    }

    /// Hit-test either end knob (screen-constant radius at `zoom`).
    #[must_use]
    pub fn hit_test_handle(&self, doc_pt: Point, zoom: f64) -> Option<RulerHandle> {
        let radius = 10.0 / zoom.max(1e-6);
        for side in [RulerHandle::Left, RulerHandle::Right] {
            let handle = self.handle(side);
            if (doc_pt.x - handle.x).hypot(doc_pt.y - handle.y) <= radius {
                return Some(side);
            }
        }
        None
    }

    /// Hit-test the triangular set-square body.
    #[must_use]
    pub fn hit_test_body(&self, doc_pt: Point, tol_pt: f64) -> bool {
        let (along, normal) = self.edge_coords(doc_pt);
        let length = self.length_pt();
        along >= -tol_pt
            && along <= length + tol_pt
            && normal >= -tol_pt
            && normal <= along + tol_pt
            && normal <= length - along + tol_pt
    }

    /// Hit-test the right rotate handle (screen-constant radius at `zoom`).
    #[must_use]
    pub fn hit_test_rotate_handle(&self, doc_pt: Point, zoom: f64) -> bool {
        self.hit_test_handle(doc_pt, zoom) == Some(RulerHandle::Right)
    }

    /// Screen-space bounds of everything painted by [`paint_ruler`] in this viewport.
    ///
    /// Canvas backends append Cairo nodes that are clipped to their bounds, so this must cover the
    /// full triangle, protractor and its labels, guide lines and rotate handle. Padding only the
    /// hypotenuse would cut the body off at the overlay edge and make the set square look like it
    /// is sliding behind a white bar.
    #[must_use]
    pub fn screen_bounds(&self, viewport: &ViewportTransform) -> Rect {
        let zoom = viewport.zoom.max(1e-6);
        let origin = viewport.doc_to_px(self.origin_pt);
        let edge = self.edge_dir();
        let length_px = self.length_pt() * zoom;
        let far = Point::new(origin.x + edge.x * length_px, origin.y + edge.y * length_px);
        let apex = viewport.doc_to_px(self.apex());
        let min_x = origin.x.min(far.x).min(apex.x) - RULER_OVERLAY_PADDING_PX;
        let min_y = origin.y.min(far.y).min(apex.y) - RULER_OVERLAY_PADDING_PX;
        let max_x = origin.x.max(far.x).max(apex.x) + RULER_OVERLAY_PADDING_PX;
        let max_y = origin.y.max(far.y).max(apex.y) + RULER_OVERLAY_PADDING_PX;
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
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
        Some(self.point_at_along(along.clamp(0.0, length), snap_mm))
    }

    /// Closest point on the straightedge, regardless of the distance from it.
    #[must_use]
    pub fn project_point(&self, doc_pt: Point, snap_mm: bool) -> (Point, f64) {
        let (along, _) = self.edge_coords(doc_pt);
        self.point_at_along(along.clamp(0.0, self.length_pt()), snap_mm)
    }

    /// Whether `doc_pt` is inside the protractor half-disc, where a line starts at the `0 cm` mark.
    #[must_use]
    pub fn protractor_contains(&self, doc_pt: Point, tol_pt: f64) -> bool {
        if !self.visible || !self.snap_enabled {
            return false;
        }
        let center = self.protractor_center();
        let radius = self.protractor_radius_pt();
        if (doc_pt.x - center.x).hypot(doc_pt.y - center.y) > radius + tol_pt {
            return false;
        }
        let (_, normal) = self.edge_coords(doc_pt);
        normal + 1e-9 >= self.length_pt() * PROTRACTOR_INSET_RATIO - tol_pt
    }

    /// Centre of the protractor semicircle in document points.
    #[must_use]
    pub fn protractor_center(&self) -> Point {
        let zero = self.zero_pt();
        let normal = self.body_normal();
        let inset = self.length_pt() * PROTRACTOR_INSET_RATIO;
        Point::new(zero.x + normal.x * inset, zero.y + normal.y * inset)
    }

    /// Rotate the set square, normalizing into `0..360`.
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

    fn point_at_along(&self, mut along: f64, snap_mm: bool) -> (Point, f64) {
        if snap_mm {
            let millimetre = mm_to_pt(1.0);
            along = (along / millimetre).round() * millimetre;
        }
        let edge = self.edge_dir();
        (
            Point::new(
                self.origin_pt.x + edge.x * along,
                self.origin_pt.y + edge.y * along,
            ),
            pt_to_cm(along),
        )
    }
}

fn setup_text(cr: &cairo::Context, size: f64) {
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    cr.set_font_size(size);
}

/// Paint the translucent set square, scale, protractor and rotate handle.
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
    let half = length_px / 2.0;
    let far = Point::new(
        origin.x + edge_px.x * length_px,
        origin.y + edge_px.y * length_px,
    );
    let apex = viewport.doc_to_px(ruler.apex());

    let _ = cr.save();
    cr.move_to(origin.x, origin.y);
    cr.line_to(far.x, far.y);
    cr.line_to(apex.x, apex.y);
    cr.close_path();
    cr.set_source_rgba(0.48, 0.72, 0.98, 0.18);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(0.12, 0.35, 0.65, 0.85);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    setup_text(cr, 9.0);
    let millimetre = mm_to_pt(1.0);
    let zero = viewport.doc_to_px(ruler.zero_pt());
    let half_mm = ruler.length_pt() / 2.0 / millimetre;
    let first_index = (-half_mm).ceil() as i64;
    let last_index = half_mm.floor() as i64;
    for index in first_index..=last_index {
        let along_pt = index as f64 * millimetre;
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
            zero.x + edge_px.x * along_pt * zoom,
            zero.y + edge_px.y * along_pt * zoom,
        );
        cr.move_to(base.x, base.y);
        cr.line_to(base.x + normal_px.x * tick, base.y + normal_px.y * tick);
        cr.set_source_rgba(0.08, 0.24, 0.46, 0.9);
        cr.set_line_width(if major { 1.3 } else { 0.8 });
        let _ = cr.stroke();
        if major {
            let label = format!("{}", (index / 10).abs());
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

    // Protractor semicircle centred on the hypotenuse, curving towards the apex.
    let inset = length_px * PROTRACTOR_INSET_RATIO;
    let center = viewport.doc_to_px(ruler.protractor_center());
    let radius = ruler.protractor_radius_pt() * zoom;
    let reach = half - inset;
    let label_size = (length_px * 0.016).clamp(5.5, 11.0);
    let minor_tick = (length_px * 0.009).clamp(2.5, 8.0);
    let major_tick = (length_px * 0.018).clamp(5.0, 16.0);
    let outer_label_radius = radius - length_px * PROTRACTOR_LABEL_OUTSET_RATIO;
    let inner_label_radius = radius - length_px * PROTRACTOR_LABEL_INSET_RATIO;
    let _ = cr.save();
    cr.translate(center.x, center.y);
    cr.rotate(-ruler.angle_deg.to_radians());

    // Typical Geodreieck guide lines for 45°, 90° and 135°, ending on the two legs and apex.
    cr.new_path();
    cr.set_source_rgba(0.12, 0.35, 0.65, 0.38);
    cr.set_line_width(0.9);
    for (x, y) in [
        (reach / 2.0, reach / 2.0),
        (0.0, reach),
        (-reach / 2.0, reach / 2.0),
    ] {
        cr.move_to(0.0, 0.0);
        cr.line_to(x, y);
    }
    let _ = cr.stroke();

    // Flat diameter of the protractor semicircle, inset from the measuring edge.
    cr.new_path();
    cr.set_source_rgba(0.12, 0.35, 0.65, 0.45);
    cr.set_line_width(0.8);
    cr.move_to(-radius, 0.0);
    cr.line_to(radius, 0.0);
    let _ = cr.stroke();

    cr.new_path();
    cr.set_source_rgba(0.12, 0.35, 0.65, 0.75);
    cr.set_line_width(1.0);
    cr.arc(0.0, 0.0, radius, 0.0, std::f64::consts::PI);
    let _ = cr.stroke();
    for step in 0..=36 {
        let radians = (step as f64 * 5.0).to_radians();
        let major = step % 2 == 0;
        let tick = if major { major_tick } else { minor_tick };
        let (sin, cos) = radians.sin_cos();
        cr.move_to(cos * radius, sin * radius);
        cr.line_to(cos * (radius - tick), sin * (radius - tick));
        cr.set_source_rgba(0.08, 0.24, 0.46, 0.8);
        cr.set_line_width(if major { 1.0 } else { 0.65 });
        let _ = cr.stroke();
    }

    // Two reversed scales, like a real Geodreieck: 10..170 and 170..10.
    setup_text(cr, label_size);
    cr.set_source_rgba(0.07, 0.2, 0.4, 0.9);
    for step in 1..18 {
        let degrees = step * 10;
        let radians = (degrees as f64).to_radians();
        let (sin, cos) = radians.sin_cos();
        let rotation = radians - std::f64::consts::FRAC_PI_2;
        let forward = degrees.to_string();
        let reverse = (180 - degrees).to_string();
        paint_rotated_centered_text(
            cr,
            Point::new(cos * outer_label_radius, sin * outer_label_radius),
            rotation,
            &forward,
        );
        // At 90° both scales coincide, so print the value only once.
        if degrees != 90 {
            paint_rotated_centered_text(
                cr,
                Point::new(cos * inner_label_radius, sin * inner_label_radius),
                rotation,
                &reverse,
            );
        }
    }
    let _ = cr.restore();

    for side in [RulerHandle::Left, RulerHandle::Right] {
        // Reset the path before the arc so it cannot be connected to earlier geometry.
        cr.new_path();
        let handle = viewport.doc_to_px(ruler.handle(side));
        cr.arc(handle.x, handle.y, 7.0, 0.0, std::f64::consts::TAU);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(0.12, 0.35, 0.65, 1.0);
        let _ = cr.stroke();
    }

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
    // Text leaves a current point behind; clear it so later arcs do not connect back to the pill.
    cr.new_path();
    let _ = cr.restore();
}

fn paint_rotated_centered_text(cr: &cairo::Context, center: Point, rotation: f64, text: &str) {
    let Ok(extents) = cr.text_extents(text) else {
        return;
    };
    let _ = cr.save();
    cr.translate(center.x, center.y);
    cr.rotate(rotation);
    cr.move_to(
        -extents.width() / 2.0 - extents.x_bearing(),
        -extents.height() / 2.0 - extents.y_bearing(),
    );
    let _ = cr.show_text(text);
    cr.new_path();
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
    fn rotate_handle_stays_on_the_front_edge() {
        let mut ruler = RulerState {
            visible: true,
            origin_pt: Point::new(40.0, 80.0),
            ..RulerState::default()
        };
        for angle in [0.0, 30.0, 90.0, 217.0] {
            ruler.set_angle(angle);
            let edge = ruler.edge_dir();
            let expected = Point::new(
                ruler.origin_pt.x + edge.x * ruler.length_pt(),
                ruler.origin_pt.y + edge.y * ruler.length_pt(),
            );
            approx(ruler.rotate_handle(), expected);
        }
    }

    #[test]
    fn length_clamps_to_supported_range_and_sets_knob_distance() {
        let mut ruler = RulerState::default();
        ruler.set_length_cm(10.0);
        assert!((ruler.length_cm - 10.0).abs() < 1e-9);
        ruler.set_length_cm(0.0);
        assert!((ruler.length_cm - MIN_RULER_LENGTH_CM).abs() < 1e-9);
        ruler.set_length_cm(1_000.0);
        assert!((ruler.length_cm - MAX_RULER_LENGTH_CM).abs() < 1e-9);
        let edge = ruler.edge_dir();
        let handle = ruler.rotate_handle();
        let distance = (handle.x - ruler.origin_pt.x).hypot(handle.y - ruler.origin_pt.y);
        assert!((distance - ruler.length_pt()).abs() < 1e-9);
        assert!((edge.x - 1.0).abs() < 1e-9);
    }

    #[test]
    fn aiming_the_knob_sets_angle_and_size_from_origin_distance() {
        let mut ruler = RulerState {
            visible: true,
            origin_pt: Point::new(100.0, 120.0),
            ..RulerState::default()
        };
        let distance = cm_to_pt(12.5);
        let radians = 30.0_f64.to_radians();
        let target = Point::new(
            ruler.origin_pt.x + radians.cos() * distance,
            ruler.origin_pt.y - radians.sin() * distance,
        );
        ruler.aim_handle(target, None);
        assert!((ruler.angle_deg - 30.0).abs() < 1e-9);
        assert!((ruler.length_cm - 12.5).abs() < 1e-9);
        let handle = ruler.rotate_handle();
        assert!((handle.x - target.x).abs() < 1e-6 && (handle.y - target.y).abs() < 1e-6);

        ruler.aim_handle(target, Some(5.0));
        assert!((ruler.angle_deg - 30.0).abs() < 1e-9);
        assert!((ruler.length_cm - 12.5).abs() < 1e-9);

        // Dragging close to the origin clamps to the minimum size.
        let near = Point::new(ruler.origin_pt.x + cm_to_pt(1.0), ruler.origin_pt.y);
        ruler.aim_handle(near, None);
        assert!((ruler.length_cm - MIN_RULER_LENGTH_CM).abs() < 1e-9);
    }

    #[test]
    fn left_knob_rotates_and_resizes_around_the_right_end() {
        let mut ruler = RulerState {
            visible: true,
            origin_pt: Point::new(100.0, 120.0),
            ..RulerState::default()
        };
        let right = ruler.rotate_handle();
        let target = Point::new(right.x - cm_to_pt(12.0), right.y);
        ruler.aim_handle_from(right, RulerHandle::Left, target, None);
        assert!((ruler.angle_deg - 0.0).abs() < 1e-9);
        assert!((ruler.length_cm - 12.0).abs() < 1e-9);
        approx(ruler.origin_pt, target);
        approx(ruler.handle(RulerHandle::Left), target);
        approx(ruler.handle(RulerHandle::Right), right);

        // Rotate the left handle around the fixed right end.
        let radians = 30.0_f64.to_radians();
        let distance = cm_to_pt(10.0);
        let target = Point::new(
            right.x - radians.cos() * distance,
            right.y + radians.sin() * distance,
        );
        ruler.aim_handle_from(right, RulerHandle::Left, target, None);
        assert!((ruler.angle_deg - 30.0).abs() < 1e-9);
        assert!((ruler.length_cm - 10.0).abs() < 1e-9);
        approx(ruler.handle(RulerHandle::Left), target);
        approx(ruler.handle(RulerHandle::Right), right);
    }

    #[test]
    fn placing_from_a_drag_sets_size_and_rotation_with_a_minimum() {
        let mut ruler = RulerState::default();
        let start = Point::new(30.0, 40.0);
        let radians = 30.0_f64.to_radians();
        let distance = cm_to_pt(14.0);
        let end = Point::new(
            start.x + radians.cos() * distance,
            start.y - radians.sin() * distance,
        );
        ruler.place_from_drag(start, end, None);
        assert!(ruler.visible);
        approx(ruler.origin_pt, start);
        assert!((ruler.angle_deg - 30.0).abs() < 1e-9);
        assert!((ruler.length_cm - 14.0).abs() < 1e-9);

        // Short drags clamp to the minimum size but still rotate.
        let short = Point::new(
            start.x + std::f64::consts::FRAC_PI_2.cos() * cm_to_pt(1.0),
            start.y - std::f64::consts::FRAC_PI_2.sin() * cm_to_pt(1.0),
        );
        ruler.place_from_drag(start, short, None);
        assert!((ruler.angle_deg - 90.0).abs() < 1e-9);
        assert!((ruler.length_cm - MIN_RULER_LENGTH_CM).abs() < 1e-9);

        // Long drags clamp to the maximum.
        ruler.place_from_drag(start, Point::new(start.x + cm_to_pt(100.0), start.y), None);
        assert!((ruler.length_cm - MAX_RULER_LENGTH_CM).abs() < 1e-9);
    }

    #[test]
    fn both_end_knobs_are_hit_testable() {
        let ruler = RulerState {
            visible: true,
            origin_pt: Point::new(50.0, 100.0),
            ..RulerState::default()
        };
        assert_eq!(
            ruler.hit_test_handle(ruler.handle(RulerHandle::Left), 1.0),
            Some(RulerHandle::Left)
        );
        assert_eq!(
            ruler.hit_test_handle(ruler.handle(RulerHandle::Right), 1.0),
            Some(RulerHandle::Right)
        );
    }

    #[test]
    fn paint_pill_clears_path_before_later_arcs() {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 500, 220).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            paint_pill(
                &cr,
                Point::new(40.0, 40.0),
                "0.0°",
                (0.08, 0.16, 0.26, 0.90),
                (0.95, 0.97, 1.0),
            );
            // Before the path reset in paint_pill, this arc was joined to the text baseline and
            // stroked a long diagonal line across the empty area.
            cr.new_path();
            cr.arc(400.0, 150.0, 7.0, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(0.12, 0.35, 0.65, 1.0);
            let _ = cr.stroke();
            surface.flush();
        }
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        for y in 80..130 {
            for x in 120..320 {
                let offset = y * stride + x * 4;
                let pixel = &data[offset..offset + 4];
                assert!(
                    pixel[0] > 245 && pixel[1] > 245 && pixel[2] > 245,
                    "stray connector pixel at ({x}, {y}): {pixel:?}"
                );
            }
        }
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
    fn overlay_bounds_cover_the_triangle_and_knobs() {
        let mut ruler = RulerState {
            visible: true,
            origin_pt: Point::new(120.0, 90.0),
            ..RulerState::default()
        };
        let viewport = ViewportTransform::new(1.4, Point::new(31.0, -17.0), 1.0);
        for angle in [0.0, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0] {
            ruler.set_angle(angle);
            let bounds = ruler.screen_bounds(&viewport);
            let origin = viewport.doc_to_px(ruler.origin_pt);
            let edge = ruler.edge_dir();
            let half = ruler.length_pt() * viewport.zoom / 2.0;
            let far = Point::new(
                origin.x + edge.x * half * 2.0,
                origin.y + edge.y * half * 2.0,
            );
            let apex = viewport.doc_to_px(ruler.apex());
            for corner in [origin, far, apex] {
                assert!(
                    bounds.contains_point(corner, 1e-9),
                    "triangle corner {corner:?} outside {bounds:?} at {angle}°"
                );
            }
            for side in [RulerHandle::Left, RulerHandle::Right] {
                let knob = viewport.doc_to_px(ruler.handle(side));
                let knob_rim = Point::new(knob.x + 7.0, knob.y + 7.0);
                assert!(
                    bounds.contains_point(knob_rim, 1e-9),
                    "{side:?} knob {knob_rim:?} outside {bounds:?} at {angle}°"
                );
            }
        }
    }

    #[test]
    fn zero_mark_is_the_hypotenuse_midpoint() {
        let mut ruler = RulerState {
            visible: true,
            origin_pt: Point::new(40.0, 60.0),
            ..RulerState::default()
        };
        for angle in [0.0, 45.0, 90.0, 217.0] {
            ruler.set_angle(angle);
            let edge = ruler.edge_dir();
            let expected = Point::new(
                ruler.origin_pt.x + edge.x * ruler.length_pt() / 2.0,
                ruler.origin_pt.y + edge.y * ruler.length_pt() / 2.0,
            );
            approx(ruler.zero_pt(), expected);
        }
    }

    #[test]
    fn projecting_far_away_points_uses_the_closest_edge_position() {
        let ruler = RulerState {
            visible: true,
            origin_pt: Point::new(10.0, 10.0),
            ..RulerState::default()
        };
        let target = Point::new(10.0 + cm_to_pt(5.0), 10.0 + 200.0);
        let (projected, along_cm) = ruler.project_point(target, false);
        assert!((along_cm - 5.0).abs() < 1e-9);
        assert!((projected.x - target.x).abs() < 1e-9);
        assert!((projected.y - ruler.origin_pt.y).abs() < 1e-9);

        let beyond = Point::new(10.0 + cm_to_pt(100.0), 10.0 - 50.0);
        let (projected, along_cm) = ruler.project_point(beyond, false);
        assert!((along_cm - pt_to_cm(ruler.length_pt())).abs() < 1e-9);
        assert!((projected.x - (ruler.origin_pt.x + ruler.length_pt())).abs() < 1e-9);
    }

    #[test]
    fn protractor_region_is_the_half_disc_not_the_hypotenuse() {
        let ruler = RulerState {
            visible: true,
            origin_pt: Point::new(40.0, 60.0),
            ..RulerState::default()
        };
        let center = ruler.protractor_center();
        assert!(ruler.protractor_contains(center, 0.0));
        let above_diameter = Point::new(center.x, center.y - 1.0);
        assert!(!ruler.protractor_contains(above_diameter, 0.0));
        let outside = Point::new(center.x + ruler.protractor_radius_pt() + 1.0, center.y);
        assert!(!ruler.protractor_contains(outside, 0.0));

        let mut hidden = ruler.clone();
        hidden.visible = false;
        assert!(!hidden.protractor_contains(center, 0.0));
        let mut snapping_off = ruler;
        snapping_off.snap_enabled = false;
        assert!(!snapping_off.protractor_contains(center, 0.0));
    }

    #[test]
    fn protractor_radius_scales_with_the_hypotenuse() {
        let mut ruler = RulerState::default();
        ruler.set_length_cm(10.0);
        let small = ruler.protractor_radius_pt();
        ruler.set_length_cm(30.0);
        let large = ruler.protractor_radius_pt();
        assert!(small > 0.0);
        assert!((large / small - 3.0).abs() < 1e-9);
    }

    #[test]
    fn hit_tests_and_non_blank_painting() {
        let ruler = RulerState {
            visible: true,
            origin_pt: Point::new(50.0, 100.0),
            ..RulerState::default()
        };
        assert!(ruler.hit_test_body(Point::new(80.0, 120.0), 2.0));
        assert!(ruler.hit_test_body(Point::new(300.0, 340.0), 2.0));
        assert!(!ruler.hit_test_body(Point::new(60.0, 200.0), 2.0));
        assert!(!ruler.hit_test_body(Point::new(400.0, 340.0), 2.0));
        assert!(ruler.hit_test_rotate_handle(ruler.rotate_handle(), 1.0));

        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 800, 700).unwrap();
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
        assert!(
            data.as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] < 240 || pixel[1] < 240 || pixel[2] < 240),
            "the set square must paint visible pixels"
        );
    }
}
