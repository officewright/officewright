//! What small pictures draw.

mod build;
mod emf;
mod text;
mod wmf;

use crate::{
    FillRule, FontSize, LineCap, LineJoin, Metafile, Path as Outline, Point, Segment, Step, Text,
};
use build::{bare_wmf, bytes, emf, i16s, i32s, left_out, number, steps, wmf};
