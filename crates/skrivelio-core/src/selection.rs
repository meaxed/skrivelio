//! Hit-testing and marquee selection.
//!
//! Semantics: marquee selects fully enclosed objects by default; the intersect mode switches to
//! overlapping bounding boxes. Hit-testing prefers the topmost object; Alt-click cycles down the
//! stack. Handles are computed from the selection bounds in page points and hit in screen space by
//! the tool.

use crate::geometry::{rotate_point, rotated_corners, Point, Rect};
use crate::model::{object_bounds, Object};
use std::collections::{BTreeMap, HashSet};

/// Eight resize handles, in deterministic order.
pub const HANDLES: [&str; 8] = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];
/// Two line endpoint handles.
pub const LINE_HANDLES: [&str; 2] = ["p1", "p2"];

/// Marquee selection mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MarqueeMode {
    /// Fully enclosed objects only.
    #[default]
    Contain,
    /// Objects whose rotated bounds overlap the marquee.
    Intersect,
}

/// An ordered set of selected object ids.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    /// Selected object ids in selection order.
    pub ids: Vec<String>,
}

impl Selection {
    /// Construct a selection from ids.
    #[must_use]
    pub fn new(ids: Vec<String>) -> Self {
        Self { ids }
    }

    /// True if the id is selected.
    #[must_use]
    pub fn contains(&self, object_id: &str) -> bool {
        self.ids.iter().any(|id| id == object_id)
    }

    /// True when nothing is selected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// The only selected id, when exactly one object is selected.
    #[must_use]
    pub fn single(&self) -> Option<&str> {
        if self.ids.len() == 1 {
            Some(self.ids[0].as_str())
        } else {
            None
        }
    }

    /// Return a selection with `object_ids` appended (duplicates ignored).
    #[must_use]
    pub fn add(&self, object_ids: &[&str]) -> Selection {
        let mut merged = self.ids.clone();
        for object_id in object_ids {
            if !merged.iter().any(|id| id == object_id) {
                merged.push((*object_id).to_string());
            }
        }
        Selection { ids: merged }
    }

    /// Return a selection with `object_ids` removed.
    #[must_use]
    pub fn remove(&self, object_ids: &[&str]) -> Selection {
        let remove: HashSet<&str> = object_ids.iter().copied().collect();
        Selection {
            ids: self
                .ids
                .iter()
                .filter(|id| !remove.contains(id.as_str()))
                .cloned()
                .collect(),
        }
    }

    /// Toggle one id.
    #[must_use]
    pub fn toggle(&self, object_id: &str) -> Selection {
        if self.contains(object_id) {
            self.remove(&[object_id])
        } else {
            self.add(&[object_id])
        }
    }

    /// Keep only ids present in `available`.
    #[must_use]
    pub fn filter(&self, available: &HashSet<String>) -> Selection {
        Selection {
            ids: self
                .ids
                .iter()
                .filter(|id| available.contains(id.as_str()))
                .cloned()
                .collect(),
        }
    }
}

/// Distance from a point to a line segment.
#[must_use]
pub fn distance_point_segment(point: Point, start: Point, end: Point) -> f64 {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length_sq = dx * dx + dy * dy;
    if length_sq <= 1e-12 {
        return (point.x - start.x).hypot(point.y - start.y);
    }
    let t = (((point.x - start.x) * dx + (point.y - start.y) * dy) / length_sq).clamp(0.0, 1.0);
    let nearest = Point::new(start.x + t * dx, start.y + t * dy);
    (point.x - nearest.x).hypot(point.y - nearest.y)
}

/// Hit-test one object.
#[must_use]
pub fn object_hit(obj: &Object, point: Point, tolerance: f64) -> bool {
    match obj {
        Object::TextBox(o) => box_hit(
            &o.geometry.rect,
            o.geometry.rotation,
            point,
            tolerance,
            false,
        ),
        Object::EquationBlock(o) => box_hit(
            &o.geometry.rect,
            o.geometry.rotation,
            point,
            tolerance,
            false,
        ),
        Object::Image(o) => box_hit(
            &o.geometry.rect,
            o.geometry.rotation,
            point,
            tolerance,
            false,
        ),
        Object::Rect(o) => box_hit(
            &o.geometry.rect,
            o.geometry.rotation,
            point,
            tolerance,
            false,
        ),
        Object::Ellipse(o) => box_hit(
            &o.geometry.rect,
            o.geometry.rotation,
            point,
            tolerance,
            true,
        ),
        Object::Line(o) | Object::Arrow(o) => {
            distance_point_segment(point, o.p1, o.p2) <= o.width_pt / 2.0 + tolerance
        }
        Object::Stroke(o) => {
            let threshold = o.width_pt / 2.0 + tolerance;
            o.points
                .windows(2)
                .any(|pair| distance_point_segment(point, pair[0], pair[1]) <= threshold)
        }
    }
}

fn box_hit(rect: &Rect, rotation: f64, point: Point, tolerance: f64, ellipse: bool) -> bool {
    let center = rect.center();
    let local = rotate_point(point, center, -rotation);
    if ellipse {
        let radius_x = rect.w / 2.0 + tolerance;
        let radius_y = rect.h / 2.0 + tolerance;
        if radius_x <= 0.0 || radius_y <= 0.0 {
            return false;
        }
        let dx = (local.x - center.x) / radius_x;
        let dy = (local.y - center.y) / radius_y;
        return dx * dx + dy * dy <= 1.0;
    }
    rect.contains_point(local, tolerance)
}

/// Objects under a point, topmost first.
#[must_use]
pub fn hits_at(objects: &[Object], point: Point, tolerance: f64) -> Vec<&Object> {
    objects
        .iter()
        .rev()
        .filter(|obj| object_hit(obj, point, tolerance))
        .collect()
}

/// Topmost object under a point.
#[must_use]
pub fn hit_test(objects: &[Object], point: Point, tolerance: f64) -> Option<&Object> {
    hits_at(objects, point, tolerance).into_iter().next()
}

/// Alt-click cycle: the next object below the current one, wrapping around.
#[must_use]
pub fn alt_cycle<'a>(
    objects: &'a [Object],
    point: Point,
    tolerance: f64,
    current_id: Option<&str>,
) -> Option<&'a Object> {
    let hits = hits_at(objects, point, tolerance);
    if hits.is_empty() {
        return None;
    }
    if let Some(current_id) = current_id {
        if let Some(index) = hits.iter().position(|obj| obj.id() == current_id) {
            return Some(hits[(index + 1) % hits.len()]);
        }
    }
    hits.first().copied()
}

/// Select objects enclosed by (or intersecting) a marquee.
#[must_use]
pub fn marquee_select<'a>(
    objects: &'a [Object],
    marquee: &Rect,
    mode: MarqueeMode,
) -> Vec<&'a Object> {
    objects
        .iter()
        .filter(|obj| match mode {
            MarqueeMode::Intersect => object_bounds(obj).intersects_rect(marquee, 0.0),
            MarqueeMode::Contain => match obj {
                Object::TextBox(o) => rotated_corners(&o.geometry.rect, o.geometry.rotation)
                    .iter()
                    .all(|corner| marquee.contains_point(*corner, 0.0)),
                Object::EquationBlock(o) => rotated_corners(&o.geometry.rect, o.geometry.rotation)
                    .iter()
                    .all(|corner| marquee.contains_point(*corner, 0.0)),
                Object::Image(o) => rotated_corners(&o.geometry.rect, o.geometry.rotation)
                    .iter()
                    .all(|corner| marquee.contains_point(*corner, 0.0)),
                Object::Rect(o) | Object::Ellipse(o) => {
                    rotated_corners(&o.geometry.rect, o.geometry.rotation)
                        .iter()
                        .all(|corner| marquee.contains_point(*corner, 0.0))
                }
                Object::Line(o) | Object::Arrow(o) => {
                    marquee.contains_point(o.p1, 0.0) && marquee.contains_point(o.p2, 0.0)
                }
                Object::Stroke(o) => o
                    .points
                    .iter()
                    .all(|point| marquee.contains_point(*point, 0.0)),
            },
        })
        .collect()
}

/// Union of object bounds, or `None` for an empty selection.
#[must_use]
pub fn selection_bounds(objects: &[Object]) -> Option<Rect> {
    let mut iter = objects.iter();
    let first = object_bounds(iter.next()?);
    let (mut left, mut top, mut right, mut bottom) =
        (first.left(), first.top(), first.right(), first.bottom());
    for obj in iter {
        let bounds = object_bounds(obj);
        left = left.min(bounds.left());
        top = top.min(bounds.top());
        right = right.max(bounds.right());
        bottom = bottom.max(bounds.bottom());
    }
    Some(Rect::new(left, top, right - left, bottom - top))
}

/// Eight resize handles in page coordinates.
#[must_use]
pub fn handle_points(bounds: &Rect) -> BTreeMap<&'static str, Point> {
    let center = bounds.center();
    BTreeMap::from([
        ("nw", Point::new(bounds.left(), bounds.top())),
        ("n", Point::new(center.x, bounds.top())),
        ("ne", Point::new(bounds.right(), bounds.top())),
        ("e", Point::new(bounds.right(), center.y)),
        ("se", Point::new(bounds.right(), bounds.bottom())),
        ("s", Point::new(center.x, bounds.bottom())),
        ("sw", Point::new(bounds.left(), bounds.bottom())),
        ("w", Point::new(bounds.left(), center.y)),
    ])
}

/// Name of the handle under a point, if any.
#[must_use]
pub fn handle_at(bounds: &Rect, point: Point, tolerance: f64) -> Option<&'static str> {
    let handles = handle_points(bounds);
    let mut best: Option<(f64, &'static str)> = None;
    for name in HANDLES {
        let handle = handles[name];
        let distance = (point.x - handle.x).hypot(point.y - handle.y);
        if distance <= tolerance && best.is_none_or(|(best_distance, _)| distance < best_distance) {
            best = Some((distance, name));
        }
    }
    best.map(|(_, name)| name)
}

/// Name of the line endpoint under a point, if any.
#[must_use]
pub fn line_endpoint_at(
    line: &crate::model::LineObject,
    point: Point,
    tolerance: f64,
) -> Option<&'static str> {
    for (name, endpoint) in [("p1", line.p1), ("p2", line.p2)] {
        if (point.x - endpoint.x).hypot(point.y - endpoint.y) <= tolerance {
            return Some(name);
        }
    }
    None
}

/// Distance helper kept public for tools that need raw proximity.
#[must_use]
pub fn distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EllipseObject, LineObject, RectObject, StrokeObject, TextBoxObject};
    use crate::text_model::TextBoxContent;

    fn objects() -> Vec<Object> {
        vec![
            Object::Rect(RectObject::new(
                "rect",
                Rect::new(100.0, 100.0, 100.0, 60.0),
            )),
            Object::Ellipse(EllipseObject::new(
                "ellipse",
                Rect::new(150.0, 120.0, 120.0, 80.0),
            )),
            Object::Line(LineObject::new_line(
                "line",
                Point::new(50.0, 300.0),
                Point::new(250.0, 300.0),
            )),
            Object::Stroke(StrokeObject::new(
                "stroke",
                vec![
                    Point::new(50.0, 400.0),
                    Point::new(150.0, 420.0),
                    Point::new(250.0, 400.0),
                ],
            )),
            Object::TextBox(TextBoxObject::new(
                "text",
                Rect::new(300.0, 100.0, 120.0, 50.0),
                TextBoxContent::default().with_text("x"),
            )),
        ]
    }

    #[test]
    fn click_topmost_overlap() {
        let a = Object::rect("a", Rect::new(0.0, 0.0, 100.0, 100.0));
        let b = Object::ellipse("b", Rect::new(50.0, 50.0, 100.0, 100.0));
        let stack = [a, b];
        let found = hit_test(&stack, Point::new(100.0, 100.0), 2.0).unwrap();
        assert_eq!(found.id(), "b");
    }

    #[test]
    fn click_empty() {
        assert!(hit_test(&objects(), Point::new(500.0, 500.0), 2.0).is_none());
    }

    #[test]
    fn alt_cycle_order_and_wrap() {
        let a = Object::rect("a", Rect::new(0.0, 0.0, 100.0, 100.0));
        let b = Object::ellipse("b", Rect::new(0.0, 0.0, 100.0, 100.0));
        let c = Object::textbox(
            "c",
            Rect::new(0.0, 0.0, 100.0, 100.0),
            TextBoxContent::default().with_text("c"),
        );
        let stack = [a, b, c];
        let first = alt_cycle(&stack, Point::new(50.0, 50.0), 2.0, None).unwrap();
        let second = alt_cycle(&stack, Point::new(50.0, 50.0), 2.0, Some(first.id())).unwrap();
        let third = alt_cycle(&stack, Point::new(50.0, 50.0), 2.0, Some(second.id())).unwrap();
        let wrapped = alt_cycle(&stack, Point::new(50.0, 50.0), 2.0, Some(third.id())).unwrap();
        assert_eq!(
            [first.id(), second.id(), third.id(), wrapped.id()],
            ["c", "b", "a", "c"]
        );
    }

    #[test]
    fn marquee_contain_vs_intersect() {
        let partial = Object::rect("partial", Rect::new(90.0, 40.0, 40.0, 40.0));
        let inside = Object::rect("inside", Rect::new(20.0, 20.0, 20.0, 20.0));
        let marquee = Rect::new(0.0, 0.0, 100.0, 100.0);
        let objects = [partial.clone(), inside.clone()];
        let contained = marquee_select(&objects, &marquee, MarqueeMode::Contain);
        assert_eq!(
            contained.iter().map(|obj| obj.id()).collect::<Vec<_>>(),
            ["inside"]
        );
        let intersecting = marquee_select(&objects, &marquee, MarqueeMode::Intersect);
        assert_eq!(
            intersecting.iter().map(|obj| obj.id()).collect::<Vec<_>>(),
            ["partial", "inside"]
        );
    }

    #[test]
    fn rotated_box_uses_corners() {
        let mut rotated = RectObject::new("rot", Rect::new(40.0, 40.0, 100.0, 20.0));
        rotated.geometry.rotation = 45.0;
        let tight = Rect::new(30.0, 10.0, 120.0, 100.0);
        assert!(marquee_select(
            &[Object::Rect(rotated.clone())],
            &tight,
            MarqueeMode::Contain
        )
        .is_empty());
        assert_eq!(
            marquee_select(&[Object::Rect(rotated)], &tight, MarqueeMode::Intersect).len(),
            1
        );
    }

    #[test]
    fn handles_and_endpoints() {
        let bounds = Rect::new(10.0, 20.0, 100.0, 50.0);
        let handles = handle_points(&bounds);
        assert_eq!(handles["nw"], Point::new(10.0, 20.0));
        assert_eq!(handles["se"], Point::new(110.0, 70.0));
        assert_eq!(handles["e"], Point::new(110.0, 45.0));
        assert_eq!(handle_at(&bounds, Point::new(110.5, 45.0), 2.0), Some("e"));
        assert_eq!(handle_at(&bounds, Point::new(10.0, 20.0), 1.0), Some("nw"));
        assert_eq!(handle_at(&bounds, Point::new(60.0, 60.0), 2.0), None);

        let line = LineObject::new_line("l", Point::new(0.0, 0.0), Point::new(100.0, 50.0));
        assert_eq!(
            line_endpoint_at(&line, Point::new(1.0, 1.0), 3.0),
            Some("p1")
        );
        assert_eq!(
            line_endpoint_at(&line, Point::new(99.0, 51.0), 3.0),
            Some("p2")
        );
        assert_eq!(line_endpoint_at(&line, Point::new(50.0, 25.0), 3.0), None);
    }

    #[test]
    fn selection_set_arithmetic() {
        let selection = Selection::new(vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            selection.add(&["b", "c"]).ids,
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        assert_eq!(selection.remove(&["a"]).ids, vec!["b".to_string()]);
        assert_eq!(selection.toggle("a").ids, vec!["b".to_string()]);
        assert_eq!(
            selection.toggle("c").ids,
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        assert_eq!(
            selection.filter(&HashSet::from(["b".to_string()])).ids,
            vec!["b".to_string()]
        );
        assert!(selection.single().is_none());
        assert_eq!(Selection::new(vec!["x".to_string()]).single(), Some("x"));
    }

    #[test]
    fn rotated_and_ellipse_hits() {
        let mut rotated = RectObject::new("r", Rect::new(0.0, 0.0, 100.0, 20.0));
        rotated.geometry.rotation = 90.0;
        let rotated = Object::Rect(rotated);
        assert!(object_hit(&rotated, Point::new(50.0, 10.0), 0.0));
        assert!(object_hit(&rotated, Point::new(50.0, 45.0), 0.0));
        assert!(!object_hit(&rotated, Point::new(5.0, 45.0), 0.0));

        let ellipse = Object::Ellipse(EllipseObject::new("e", Rect::new(0.0, 0.0, 100.0, 100.0)));
        assert!(object_hit(&ellipse, Point::new(50.0, 50.0), 0.0));
        assert!(!object_hit(&ellipse, Point::new(5.0, 5.0), 0.0));
        assert!(object_hit(&ellipse, Point::new(5.0, 5.0), 20.0));
    }

    #[test]
    fn stroke_hit_and_gap() {
        let stroke = Object::Stroke(StrokeObject::new(
            "s",
            vec![Point::new(0.0, 0.0), Point::new(100.0, 0.0)],
        ));
        let mut stroke = stroke;
        if let Object::Stroke(inner) = &mut stroke {
            inner.width_pt = 2.0;
        }
        assert!(object_hit(&stroke, Point::new(50.0, 0.5), 1.0));
        assert!(!object_hit(&stroke, Point::new(50.0, 20.0), 1.0));
        assert!(object_hit(&stroke, Point::new(101.0, 0.0), 2.0));
    }

    #[test]
    fn selection_bounds_union() {
        let a = Object::rect("a", Rect::new(0.0, 0.0, 10.0, 10.0));
        let b = Object::ellipse("b", Rect::new(20.0, 30.0, 10.0, 10.0));
        assert_eq!(
            selection_bounds(&[a, b]).unwrap().as_tuple(),
            (0.0, 0.0, 30.0, 40.0)
        );
        assert!(selection_bounds(&[]).is_none());
    }
}
