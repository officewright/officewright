//! EMF and WMF pictures as drawing steps.
//!
//! A Windows metafile is a list of calls to GDI, the drawing interface of Windows: select
//! this pen, draw that polygon. [`Metafile::from_bytes`] plays such a list and gives what
//! it draws as [`Step`]s: paths to fill and to stroke and lines of text, inside clips. It
//! reads the enhanced format ([MS-EMF]) and the older one ([MS-WMF]), with or without the
//! placeable header.
//!
//! What a picture holds and the steps leave out is named by [`Metafile::omissions`], so
//! that whoever draws it can say so.
//!
//! The format crates build on this crate; most users never need it directly. Everything
//! here reads untrusted input: malformed pictures produce an [`Error`], never a panic, and
//! [`Limits`] bound what a picture may draw.
//!
//! [MS-EMF]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-emf/
//! [MS-WMF]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-wmf/
#![forbid(unsafe_code)]

mod bytes;
mod codepage;
mod dc;
mod emf;
mod error;
mod geometry;
mod limits;
mod picture;
#[cfg(test)]
mod tests;
mod text;
mod wmf;

pub use error::{Error, Result};
pub use geometry::{Path, Point, Segment};
pub use limits::Limits;
pub use picture::{FillRule, LineCap, LineJoin, Metafile, Omission, Pen, Step};
pub use text::{Font, FontDesign, FontSize, Text, TextAlign, TextOrigin};
