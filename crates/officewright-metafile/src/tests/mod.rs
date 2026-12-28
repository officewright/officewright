//! What small pictures draw.

mod build;
mod emf;
mod wmf;

use crate::{FillRule, LineCap, LineJoin, Metafile, Path as Outline, Point, Segment, Step};
use build::{bare_wmf, bytes, emf, i16s, i32s, left_out, number, steps, wmf};
