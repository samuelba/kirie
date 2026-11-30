//! Light and dark squares, which show through what is translucent.

use iced::widget::canvas::{self, Frame, Geometry, Path};
use iced::{Color, Point, Rectangle, Renderer, Size};

const LIGHT: Color = crate::rgb(0xf2, 0xf2, 0xf2);
const DARK: Color = crate::rgb(0xc8, 0xc8, 0xc8);
const SEGMENTS: u16 = 48;

/// Fills `area`, which spans `size` from the origin, with squares `cell` wide.
pub fn rectangle(frame: &mut Frame, area: &Path, size: Size, cell: f32) {
    frame.fill(area, LIGHT);
    let bounds = Rectangle::new(Point::ORIGIN, size);
    let dark = Path::new(|path| {
        for square in dark_squares(bounds, cell) {
            path.rectangle(square.position(), square.size());
        }
    });
    frame.fill(&dark, DARK);
}

/// Fills the disc at `center` with squares `cell` wide.
pub fn disc(frame: &mut Frame, center: Point, radius: f32, cell: f32) {
    frame.fill(&Path::circle(center, radius), LIGHT);
    let outline: Vec<Point> = (0..SEGMENTS)
        .map(|step| {
            let angle = f32::from(step) / f32::from(SEGMENTS) * std::f32::consts::TAU;
            Point::new(
                center.x + radius * angle.cos(),
                center.y + radius * angle.sin(),
            )
        })
        .collect();
    let bounds = Rectangle::new(
        Point::new(center.x - radius, center.y - radius),
        Size::new(2.0 * radius, 2.0 * radius),
    );
    let dark = Path::new(|path| {
        for square in dark_squares(bounds, cell) {
            let piece = clip(&outline, square);
            if let Some((&first, rest)) = piece.split_first() {
                path.move_to(first);
                for &point in rest {
                    path.line_to(point);
                }
                path.close();
            }
        }
    });
    frame.fill(&dark, DARK);
}

/// A disc of squares filling its bounds, to lay under a translucent dot.
#[derive(Debug, Clone, Copy)]
pub struct Disc;

impl<Message> canvas::Program<Message> for Disc {
    type State = ();

    fn draw(
        &self,
        (): &(),
        renderer: &Renderer,
        _: &iced::Theme,
        bounds: Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let side = bounds.width.min(bounds.height);
        let center = frame.center();
        disc(&mut frame, center, side / 2.0 - 0.5, side / 4.0);
        vec![frame.into_geometry()]
    }
}

/// Every other square of a grid of `cell` over `bounds`, cut to it.
fn dark_squares(bounds: Rectangle, cell: f32) -> impl Iterator<Item = Rectangle> {
    let right = bounds.x + bounds.width;
    let bottom = bounds.y + bounds.height;
    let steps = move |from: f32, to: f32| {
        std::iter::successors(Some(from), move |at| Some(at + cell))
            .take_while(move |at| *at < to)
            .enumerate()
    };
    steps(bounds.x, right).flat_map(move |(column, x)| {
        steps(bounds.y, bottom)
            .filter(move |(row, _)| (column + row).is_multiple_of(2))
            .map(move |(_, y)| {
                Rectangle::new(
                    Point::new(x, y),
                    Size::new(cell.min(right - x), cell.min(bottom - y)),
                )
            })
    })
}

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

/// The part of the convex `polygon` inside `rect`.
fn clip(polygon: &[Point], rect: Rectangle) -> Vec<Point> {
    [
        (Axis::X, rect.x, true),
        (Axis::X, rect.x + rect.width, false),
        (Axis::Y, rect.y, true),
        (Axis::Y, rect.y + rect.height, false),
    ]
    .into_iter()
    .fold(polygon.to_vec(), |points, (axis, bound, above)| {
        clip_to(&points, axis, bound, above)
    })
}

/// The part of `points` on one side of the line where `axis` is `bound`.
fn clip_to(points: &[Point], axis: Axis, bound: f32, above: bool) -> Vec<Point> {
    let coordinate = |point: Point| match axis {
        Axis::X => point.x,
        Axis::Y => point.y,
    };
    let inside = |point: Point| {
        if above {
            coordinate(point) >= bound
        } else {
            coordinate(point) <= bound
        }
    };
    let crossing = |from: Point, to: Point| {
        let t = (bound - coordinate(from)) / (coordinate(to) - coordinate(from));
        Point::new(from.x + t * (to.x - from.x), from.y + t * (to.y - from.y))
    };
    let previous = points.iter().cycle().skip(points.len().saturating_sub(1));
    points
        .iter()
        .zip(previous)
        .flat_map(
            |(&current, &previous)| match (inside(previous), inside(current)) {
                (true, true) => vec![current],
                (true, false) => vec![crossing(previous, current)],
                (false, true) => vec![crossing(previous, current), current],
                (false, false) => vec![],
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_keeps_what_is_inside() {
        let square = [
            Point::new(0.0, 0.0),
            Point::new(4.0, 0.0),
            Point::new(4.0, 4.0),
            Point::new(0.0, 4.0),
        ];
        let half = clip(&square, Rectangle::new(Point::ORIGIN, Size::new(2.0, 10.0)));
        let xs: Vec<f32> = half.iter().map(|point| point.x).collect();
        assert!(xs.iter().all(|&x| (0.0..=2.0).contains(&x)));
        assert_eq!(half.len(), 4);
        assert!(
            clip(
                &square,
                Rectangle::new(Point::new(5.0, 5.0), Size::new(1.0, 1.0))
            )
            .is_empty()
        );
    }

    #[test]
    fn squares_alternate_and_stay_inside() {
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(10.0, 10.0));
        let squares: Vec<Rectangle> = dark_squares(bounds, 4.0).collect();
        assert_eq!(squares.len(), 5);
        assert!(
            squares.iter().all(|square| {
                square.x + square.width <= 10.0 && square.y + square.height <= 10.0
            })
        );
    }
}
