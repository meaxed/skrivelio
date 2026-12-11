//! Freehand stroke capture helpers.
//!
//! Capture applies Chaikin corner cutting and then Ramer–Douglas–Peucker simplification at 0.4 pt.
//! The model stores the simplified polyline; the renderer never smooths per frame.

use crate::geometry::Point;

/// Default RDP simplification tolerance in points.
pub const SIMPLIFY_TOLERANCE_PT: f64 = 0.4;
/// Minimum distance between captured points in points.
pub const MIN_POINT_DISTANCE_PT: f64 = 0.05;

fn distance(a: Point, b: Point) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

/// Remove consecutive points closer than `minimum`, preserving both endpoints where possible.
#[must_use]
pub fn dedupe_points(points: &[Point], minimum: f64) -> Vec<Point> {
    let Some(first) = points.first() else {
        return Vec::new();
    };
    let mut result = vec![*first];
    for point in &points[1..] {
        if distance(*point, *result.last().unwrap_or(first)) >= minimum {
            result.push(*point);
        }
    }
    if result.len() == 1 && points.len() > 1 {
        let last = points[points.len() - 1];
        if distance(last, result[0]) >= minimum {
            result.push(last);
        }
    }
    result
}

/// Corner-cutting on an open polyline; endpoints are preserved.
#[must_use]
pub fn chaikin(points: &[Point], iterations: usize) -> Vec<Point> {
    let mut result = points.to_vec();
    for _ in 0..iterations {
        if result.len() < 2 {
            return result;
        }
        let mut smoothed = Vec::with_capacity(result.len() * 2);
        smoothed.push(result[0]);
        for pair in result.windows(2) {
            let start = pair[0];
            let end = pair[1];
            smoothed.push(Point::new(
                0.75 * start.x + 0.25 * end.x,
                0.75 * start.y + 0.25 * end.y,
            ));
            smoothed.push(Point::new(
                0.25 * start.x + 0.75 * end.x,
                0.25 * start.y + 0.75 * end.y,
            ));
        }
        smoothed.push(result[result.len() - 1]);
        result = smoothed;
    }
    result
}

fn perpendicular_distance(point: Point, start: Point, end: Point) -> f64 {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length = dx.hypot(dy);
    if length <= 1e-12 {
        return distance(point, start);
    }
    (dy * point.x - dx * point.y + end.x * start.y - end.y * start.x).abs() / length
}

/// Ramer–Douglas–Peucker simplification; first and last points are kept.
#[must_use]
pub fn rdp(points: &[Point], tolerance: f64) -> Vec<Point> {
    if points.len() <= 2 || tolerance <= 0.0 {
        return points.to_vec();
    }
    let mut furthest = 0.0;
    let mut index = 0;
    for candidate in 1..points.len() - 1 {
        let distance =
            perpendicular_distance(points[candidate], points[0], points[points.len() - 1]);
        if distance > furthest {
            furthest = distance;
            index = candidate;
        }
    }
    if furthest <= tolerance {
        return vec![points[0], points[points.len() - 1]];
    }
    let mut left = rdp(&points[..=index], tolerance);
    let right = rdp(&points[index..], tolerance);
    left.pop();
    left.extend(right);
    left
}

/// Points to persist for a freehand stroke (dedupe → Chaikin → RDP).
#[must_use]
pub fn capture_stroke(points: &[Point], tolerance: f64, smooth: bool) -> Vec<Point> {
    let mut cleaned = dedupe_points(points, MIN_POINT_DISTANCE_PT);
    if cleaned.len() < 2 {
        return cleaned;
    }
    if smooth && cleaned.len() >= 3 {
        cleaned = chaikin(&cleaned, 1);
    }
    let simplified = rdp(&cleaned, tolerance);
    if simplified.len() < 2 {
        return cleaned[..2].to_vec();
    }
    simplified
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_and_endpoints() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(0.01, 0.01),
            Point::new(10.0, 0.0),
            Point::new(10.0, 0.0),
        ];
        let cleaned = dedupe_points(&points, 0.1);
        assert_eq!(cleaned[0], Point::new(0.0, 0.0));
        assert_eq!(cleaned[cleaned.len() - 1], Point::new(10.0, 0.0));
        assert_eq!(cleaned.len(), 2);
    }

    #[test]
    fn chaikin_preserves_endpoints_and_adds_points() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(10.0, 10.0),
        ];
        let smoothed = chaikin(&points, 1);
        assert_eq!(smoothed[0], points[0]);
        assert_eq!(smoothed[smoothed.len() - 1], points[2]);
        assert_eq!(smoothed.len(), 6);
    }

    #[test]
    fn rdp_removes_collinear_points() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(5.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(15.0, 0.0),
        ];
        assert_eq!(
            rdp(&points, 0.4),
            vec![Point::new(0.0, 0.0), Point::new(15.0, 0.0)]
        );
    }

    #[test]
    fn rdp_keeps_corners() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(5.0, 0.2),
            Point::new(10.0, 0.0),
            Point::new(10.0, 10.0),
        ];
        let simplified = rdp(&points, 0.4);
        assert!(simplified.contains(&Point::new(10.0, 10.0)));
        assert!(simplified.len() >= 3);
    }

    #[test]
    fn capture_stroke_tiny_input() {
        assert_eq!(
            capture_stroke(&[Point::new(1.0, 1.0)], SIMPLIFY_TOLERANCE_PT, true),
            vec![Point::new(1.0, 1.0)]
        );
        assert_eq!(
            capture_stroke(
                &[Point::new(1.0, 1.0), Point::new(1.0, 1.0)],
                SIMPLIFY_TOLERANCE_PT,
                true
            )
            .len(),
            1
        );
    }

    #[test]
    fn capture_stroke_starts_and_ends_at_input() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(2.0, 0.1),
            Point::new(4.0, 0.0),
            Point::new(6.0, 5.0),
            Point::new(8.0, 10.0),
        ];
        let captured = capture_stroke(&points, SIMPLIFY_TOLERANCE_PT, true);
        assert_eq!(captured[0], points[0]);
        assert_eq!(captured[captured.len() - 1], points[4]);
        assert!(captured.len() >= 2);
    }
}
