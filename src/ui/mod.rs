//! Drawing: shapes and text on top of tiny-skia and fontdue.

pub mod paint;
pub mod text;

pub use paint::{Col, Painter, R};
pub use text::{FontKind, Fonts};
