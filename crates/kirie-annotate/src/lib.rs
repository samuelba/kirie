//! Annotations for Kirie: a document of marks over an image, styles that turn marks into
//! paths, and a renderer that draws them, shared by the on-screen overlay and the editor.

pub mod document;
pub mod edit;
pub mod effects;
pub mod emoji;
mod geometry;
pub mod history;
pub mod marks;
pub mod pixels;
pub mod primitive;
pub mod project;
pub mod render;
mod rng;
pub mod shape;
pub mod style;
pub mod text;
pub mod tools;

pub use document::{Document, Frame, Op};
pub use history::History;
pub use pixels::Pixels;
pub use primitive::{Align, Effect, FillRule, Font, Primitive};
pub use shape::{
    HIGHLIGHT, Kind, PALETTE, Paint, Rgba, Shape, ShapeId, SpotShape, TextLook, Weight,
};
pub use style::StyleId;
pub use text::Typesetter;
pub use tools::{Draft, Press, Tool};
