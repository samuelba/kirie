//! Sketch: every line drawn twice by an unsteady hand, closed shapes hatched like a marker
//! sketch, text in handwriting.

use kurbo::{BezPath, PathEl, Point, Rect, Vec2};

use super::{Context, Look, Rng, arrow_wings, ellipse_points, smooth};
use crate::primitive::{Align, FillRule, Font, Primitive};
use crate::shape::Rgba;

/// Every line drawn twice by an unsteady hand, closed shapes hatched, text in handwriting.
pub(super) struct Sketch;

/// The hatching angle, as in rough.js.
const HACHURE_ANGLE: f64 = -41.0;

impl Look for Sketch {
    fn redact_color(&self) -> Rgba {
        Rgba::rgb(0x1e, 0x1e, 0x1e)
    }

    fn line(&self, from: Point, to: Point, context: &Context) -> Vec<Primitive> {
        let mut rng = Rng::new(context.seed);
        strokes(
            double_line(&mut rng, from, to, context.unit, width(context)),
            context,
        )
    }

    fn arrow(&self, from: Point, to: Point, context: &Context) -> Vec<Primitive> {
        let mut rng = Rng::new(context.seed);
        let width = width(context);
        let mut paths = double_line(&mut rng, from, to, context.unit, width);
        let head = (context.width() * 4.0).max(16.0 * context.unit);
        if let Some((left, right)) = arrow_wings(from, to, head, 0.5) {
            paths.extend(double_line(&mut rng, to, left, context.unit, width));
            paths.extend(double_line(&mut rng, to, right, context.unit, width));
        }
        strokes(paths, context)
    }

    fn rectangle(&self, rect: Rect, context: &Context) -> Vec<Primitive> {
        let mut rng = Rng::new(context.seed);
        let corners = corners(rect);
        let mut drawn = hachure(&mut rng, &corners, context);
        for index in 0..4 {
            let (a, b) = (corners[index], corners[(index + 1) % 4]);
            let overshoot = (b - a).normalize() * 3.0 * context.unit;
            let passes = double_line(
                &mut rng,
                a - overshoot * 0.5,
                b + overshoot,
                context.unit,
                width(context),
            );
            drawn.extend(strokes(passes, context));
        }
        drawn
    }

    fn ellipse(&self, rect: Rect, context: &Context) -> Vec<Primitive> {
        let mut rng = Rng::new(context.seed);
        let outline = ellipse_points(rect, 48, 0.0, std::f64::consts::TAU);
        let mut drawn = hachure(&mut rng, &outline, context);
        for _ in 0..2 {
            drawn.push(stroke(rough_ellipse(&mut rng, rect, context.unit), context));
        }
        drawn
    }

    fn pen(&self, points: &[Point], context: &Context) -> Vec<Primitive> {
        vec![stroke(smooth(points), context)]
    }

    fn counter(&self, at: Point, number: u32, context: &Context) -> Vec<Primitive> {
        let mut rng = Rng::new(context.seed);
        let radius = context.counter_radius();
        let rect = Rect::from_center_size(at, (radius * 2.0, radius * 2.0));
        vec![
            Primitive::Fill {
                path: kurbo::Shape::to_path(&kurbo::Circle::new(at, radius), 0.1),
                color: Rgba::rgb(0xff, 0xff, 0xff).with_alpha(0xe6),
                rule: FillRule::NonZero,
            },
            stroke(rough_ellipse(&mut rng, rect, context.unit), context),
            stroke(rough_ellipse(&mut rng, rect, context.unit), context),
            Primitive::Text {
                at,
                text: number.to_string(),
                size: radius * 1.6,
                color: context.color(),
                font: Font::Hand,
                align: Align::Left,
                halo: None,
                centered: true,
            },
        ]
    }

    fn redact(&self, rect: Rect, context: &Context) -> Vec<Primitive> {
        let mut rng = Rng::new(context.seed);
        let mut path = BezPath::new();
        for (index, corner) in corners(rect).iter().enumerate() {
            let point = *corner + jitter(&mut rng, 1.5 * context.unit);
            if index == 0 {
                path.move_to(point);
            } else {
                path.line_to(point);
            }
        }
        path.close_path();
        vec![Primitive::Fill {
            path,
            color: self.redact_color(),
            rule: FillRule::NonZero,
        }]
    }

    /// The outline with every point nudged, as if cut out by hand.
    fn bubble(&self, outline: BezPath, context: &Context) -> Vec<Primitive> {
        let mut rng = Rng::new(context.seed);
        let amount = 1.5 * context.unit;
        let mut nudge = |point: Point| point + jitter(&mut rng, amount);
        let path: BezPath = outline
            .elements()
            .iter()
            .map(|element| match *element {
                PathEl::MoveTo(p) => PathEl::MoveTo(nudge(p)),
                PathEl::LineTo(p) => PathEl::LineTo(nudge(p)),
                PathEl::QuadTo(a, p) => PathEl::QuadTo(nudge(a), nudge(p)),
                PathEl::CurveTo(a, b, p) => PathEl::CurveTo(nudge(a), nudge(b), nudge(p)),
                PathEl::ClosePath => PathEl::ClosePath,
            })
            .collect();
        vec![Primitive::Fill {
            path,
            color: context.color(),
            rule: FillRule::NonZero,
        }]
    }
}

/// How wide a pencil line of this mark is.
fn width(context: &Context) -> f64 {
    context.width() * 0.7
}

fn stroke(path: BezPath, context: &Context) -> Primitive {
    Primitive::Stroke {
        path,
        color: context.color(),
        width: width(context),
    }
}

fn strokes(paths: Vec<BezPath>, context: &Context) -> Vec<Primitive> {
    paths
        .into_iter()
        .map(|path| stroke(path, context))
        .collect()
}

fn corners(rect: Rect) -> [Point; 4] {
    [
        Point::new(rect.x0, rect.y0),
        Point::new(rect.x1, rect.y0),
        Point::new(rect.x1, rect.y1),
        Point::new(rect.x0, rect.y1),
    ]
}

fn jitter(rng: &mut Rng, amount: f64) -> Vec2 {
    Vec2::new(rng.signed() * amount, rng.signed() * amount)
}

/// One wobbly stroke from `a` to `b`, bowed a little to one side.
fn rough_line(rng: &mut Rng, a: Point, b: Point, unit: f64) -> BezPath {
    cubic(rough_controls(rng, a, b, unit))
}

fn rough_controls(rng: &mut Rng, a: Point, b: Point, unit: f64) -> [Point; 4] {
    let along = b - a;
    let length = along.hypot();
    let offset = (length * 0.02).clamp(0.6, 3.0) * unit;
    let normal = if length > 0.0 {
        Vec2::new(-along.y, along.x) / length
    } else {
        Vec2::ZERO
    };
    let bow = normal * rng.signed() * (length * 0.015).min(4.0 * unit);
    [
        a + jitter(rng, offset * 0.5),
        a + along * 0.5 + bow + jitter(rng, offset),
        a + along * 0.75 + bow + jitter(rng, offset),
        b + jitter(rng, offset * 0.5),
    ]
}

fn cubic([start, first, second, end]: [Point; 4]) -> BezPath {
    let mut path = BezPath::new();
    path.move_to(start);
    path.curve_to(first, second, end);
    path
}

/// A line traced twice, the second pass close enough to the first that the two strokes of
/// `width` always overlap and read as one uneven line.
fn double_line(rng: &mut Rng, a: Point, b: Point, unit: f64, width: f64) -> Vec<BezPath> {
    let first = rough_controls(rng, a, b, unit);
    let retrace = first.map(|point| point + jitter(rng, width * 0.35));
    vec![cubic(first), cubic(retrace)]
}

/// An ellipse drawn in one go that overshoots where it started.
fn rough_ellipse(rng: &mut Rng, rect: Rect, unit: f64) -> BezPath {
    let start = rng.signed() * std::f64::consts::PI;
    let wobble = (rect.width().min(rect.height()) * 0.03).clamp(0.5, 3.0) * unit;
    let points: Vec<Point> = ellipse_points(rect, 14, start, std::f64::consts::TAU + 0.35)
        .into_iter()
        .map(|point| point + jitter(rng, wobble))
        .collect();
    smooth(&points)
}

/// Parallel hatching lines inside the closed `outline`, when the mark is filled.
fn hachure(rng: &mut Rng, outline: &[Point], context: &Context) -> Vec<Primitive> {
    if !context.paint.filled || outline.len() < 3 {
        return Vec::new();
    }
    let gap = (context.width() * 2.5).max(6.0 * context.unit);
    let color = context.color().faded(0x99);
    let width = (context.width() * 0.4).max(context.unit);
    hachure_segments(outline, gap)
        .into_iter()
        .map(|(a, b)| Primitive::Stroke {
            path: rough_line(rng, a, b, context.unit * 0.5),
            color,
            width,
        })
        .collect()
}

/// The pieces of evenly spaced, slanted lines that lie inside a closed polygon.
fn hachure_segments(polygon: &[Point], gap: f64) -> Vec<(Point, Point)> {
    let (sin, cos) = HACHURE_ANGLE.to_radians().sin_cos();
    // Rotate so hatching lines are horizontal, scan, then rotate the pieces back.
    let rotate = |p: Point, sin: f64| Point::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos);
    let turned: Vec<Point> = polygon.iter().map(|p| rotate(*p, -sin)).collect();
    let (top, bottom) = turned
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(top, bottom), p| {
            (top.min(p.y), bottom.max(p.y))
        });
    let mut segments = Vec::new();
    let mut y = top + gap / 2.0;
    while y < bottom {
        let mut crossings: Vec<f64> = turned
            .iter()
            .zip(turned.iter().cycle().skip(1))
            .filter_map(|(a, b)| {
                let (low, high) = if a.y < b.y { (a, b) } else { (b, a) };
                (y >= low.y && y < high.y)
                    .then(|| low.x + (y - low.y) / (high.y - low.y) * (high.x - low.x))
            })
            .collect();
        crossings.sort_by(f64::total_cmp);
        for pair in crossings.as_chunks::<2>().0 {
            segments.push((
                rotate(Point::new(pair[0], y), sin),
                rotate(Point::new(pair[1], y), sin),
            ));
        }
        y += gap;
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape::Paint;

    #[test]
    fn hatching_stays_inside_a_square() {
        let square = corners(Rect::new(0.0, 0.0, 100.0, 100.0));
        let segments = hachure_segments(&square, 10.0);
        assert!(segments.len() > 5);
        for (a, b) in segments {
            for point in [a, b] {
                assert!((-0.01..=100.01).contains(&point.x), "{point:?}");
                assert!((-0.01..=100.01).contains(&point.y), "{point:?}");
            }
        }
    }

    #[test]
    fn only_filled_shapes_are_hatched() {
        let square = corners(Rect::new(0.0, 0.0, 100.0, 100.0));
        let mut rng = Rng::new(3);
        let plain = Context {
            paint: Paint::default(),
            unit: 1.0,
            seed: 3,
            shadow: true,
        };
        assert!(hachure(&mut rng, &square, &plain).is_empty());
        let filled = Context {
            paint: Paint {
                filled: true,
                ..Paint::default()
            },
            ..plain
        };
        assert!(!hachure(&mut rng, &square, &filled).is_empty());
        assert!(hachure(&mut rng, &square[..2], &filled).is_empty());
    }

    #[test]
    fn rough_lines_stay_near_their_ends() {
        let mut rng = Rng::new(9);
        for _ in 0..20 {
            let path = rough_line(&mut rng, Point::ORIGIN, Point::new(100.0, 0.0), 1.0);
            let bounds = kurbo::Shape::bounding_box(&path);
            assert!(bounds.y0 > -8.0 && bounds.y1 < 8.0, "{bounds:?}");
        }
        let dot = rough_line(&mut rng, Point::ORIGIN, Point::ORIGIN, 1.0);
        assert!(kurbo::Shape::bounding_box(&dot).width() < 2.0);
    }

    #[test]
    fn both_passes_of_a_long_line_overlap() {
        use kurbo::ParamCurve;
        let width = 2.1;
        for seed in 0..200 {
            let mut rng = Rng::new(seed);
            let passes = double_line(
                &mut rng,
                Point::new(80.0, 280.0),
                Point::new(1200.0, 170.0),
                1.0,
                width,
            );
            let [first, second] = [&passes[0], &passes[1]]
                .map(|path| path.segments().next().expect("a pass is one curve"));
            for step in 0..=20 {
                let t = f64::from(step) / 20.0;
                let gap = first.eval(t).distance(second.eval(t));
                assert!(gap < width, "seed {seed}, t {t}: passes {gap} apart");
            }
        }
    }
}
