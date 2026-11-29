//! Small pieces of plane geometry the tools, grips and styles share.

use kurbo::{Point, Rect, Vec2};

/// The corners of `rect`, clockwise from the top left.
pub(crate) fn corners(rect: Rect) -> [Point; 4] {
    [
        Point::new(rect.x0, rect.y0),
        Point::new(rect.x1, rect.y0),
        Point::new(rect.x1, rect.y1),
        Point::new(rect.x0, rect.y1),
    ]
}

/// `moved` turned about `fixed` to the nearest multiple of 45°, at the same distance.
pub(crate) fn snap_45(fixed: Point, moved: Point) -> Point {
    let delta = moved - fixed;
    let step = std::f64::consts::FRAC_PI_4;
    let angle = (delta.atan2() / step).round() * step;
    fixed + Vec2::from_angle(angle) * delta.hypot()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_go_clockwise_from_the_top_left() {
        let [a, b, c, d] = corners(Rect::new(0.0, 0.0, 2.0, 1.0));
        assert_eq!(
            (a, b, c, d),
            (
                (0.0, 0.0).into(),
                (2.0, 0.0).into(),
                (2.0, 1.0).into(),
                (0.0, 1.0).into()
            )
        );
    }

    #[test]
    fn snapping_keeps_the_distance_and_rounds_the_angle() {
        let snapped = snap_45(Point::ORIGIN, Point::new(10.0, 1.0));
        assert!((snapped - Point::new(10.0f64.hypot(1.0), 0.0)).hypot() < 1e-9);
        let diagonal = snap_45(Point::new(1.0, 1.0), Point::new(4.0, 5.0));
        assert!(((diagonal.x - 1.0) - (diagonal.y - 1.0)).abs() < 1e-9);
    }
}
