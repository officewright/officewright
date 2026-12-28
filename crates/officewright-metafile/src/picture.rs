use std::collections::BTreeSet;
use std::sync::Arc;

use officewright_core::Color;

use crate::geometry::Rect;
use crate::{Error, Limits, Path, Point, Result, Text, emf, wmf};

/// What an EMF or WMF picture draws.
///
/// ```
/// use officewright_metafile::{Limits, Metafile, Step};
///
/// // A WMF picture 100 units wide and 50 high with a black rectangle over its left half.
/// let mut wmf = Vec::new();
/// let mut words = |words: &[u16]| wmf.extend(words.iter().flat_map(|word| word.to_le_bytes()));
/// words(&[1, 9, 0x300, 33, 0, 1, 7, 0, 0]);
/// words(&[5, 0, 0x020C, 50, 100]); // the window's extent: height and width
/// words(&[7, 0, 0x02FC, 0, 0, 0, 0]); // a black brush
/// words(&[4, 0, 0x012D, 0]); // selected
/// words(&[7, 0, 0x041B, 50, 50, 0, 0]); // a rectangle: bottom, right, top and left
/// words(&[3, 0, 0]);
///
/// let picture = Metafile::from_bytes(&wmf, &Limits::default())?;
/// assert_eq!((picture.width(), picture.height()), (100.0, 50.0));
/// assert!(matches!(picture.steps().first(), Some(Step::Fill { .. })));
/// # Ok::<(), officewright_metafile::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Metafile {
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) steps: Vec<Step>,
    pub(crate) omissions: BTreeSet<Omission>,
}

impl Metafile {
    /// Reads the picture in `data`, an EMF or WMF file.
    ///
    /// A record that is damaged is left out, as [`Omission::Damaged`] says; a file whose
    /// header is damaged, or whose records do not follow each other to the end, is an
    /// error.
    pub fn from_bytes(data: &[u8], limits: &Limits) -> Result<Self> {
        if emf::is_emf(data) {
            emf::read(data, limits)
        } else if wmf::is_wmf(data) {
            wmf::read(data, limits)
        } else {
            Err(Error::Malformed {
                offset: 0,
                message: "neither an EMF nor a WMF header",
            })
        }
    }

    /// The width of the picture in the units of its steps, above 0. The picture is drawn
    /// into a frame by scaling its width and its height to the frame's, each for itself,
    /// and cutting off what lies outside.
    pub fn width(&self) -> f64 {
        self.width
    }

    /// The height of the picture in the units of its steps, above 0.
    pub fn height(&self) -> f64 {
        self.height
    }

    /// What to draw, in order. Every [`Step::PushClip`] has its [`Step::PopClip`].
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// What the picture holds and the steps leave out or draw otherwise.
    pub fn omissions(&self) -> impl Iterator<Item = Omission> + '_ {
        self.omissions.iter().copied()
    }

    /// The picture cut to the box around all that it draws; `None` when it draws nothing.
    pub(crate) fn trimmed(mut self) -> Option<Self> {
        let mut drawn: Option<Rect> = None;
        // The boxes of the clips in effect, each inside the one before.
        let mut clips: Vec<Rect> = Vec::new();
        for step in &self.steps {
            let around = |path: &Path| path.bounds().unwrap_or_default();
            let mut area = match step {
                Step::Fill { path, .. } => around(path),
                Step::Stroke { path, pen } => around(path).widened(pen.width / 2.0),
                Step::PushClip { path, .. } => around(path),
                Step::Text(text) => text.bounds(),
                Step::PopClip => {
                    clips.pop();
                    continue;
                }
            };
            if let Some(&clip) = clips.last() {
                area = area.intersection(clip);
            }
            if matches!(step, Step::PushClip { .. }) {
                clips.push(area);
            } else if area.width() > 0.0 && area.height() > 0.0 {
                drawn = Some(drawn.map_or(area, |drawn| drawn.union(area)));
            }
        }
        let frame = drawn?;
        let moved = |path: &Path| path.map(|at| Point::new(at.x - frame.left, at.y - frame.top));
        for step in &mut self.steps {
            match step {
                Step::Fill { path, .. } | Step::Stroke { path, .. } => *path = moved(path),
                Step::PushClip { path, .. } => *path = Arc::new(moved(path)),
                Step::Text(text) => {
                    text.at = Point::new(text.at.x - frame.left, text.at.y - frame.top);
                }
                Step::PopClip => {}
            }
        }
        (self.width, self.height) = (frame.width(), frame.height());
        Some(self)
    }
}

/// One thing a [`Metafile`] draws.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Step {
    /// Fills a path with a colour.
    #[non_exhaustive]
    Fill {
        /// What to fill; open figures count as closed.
        path: Path,
        /// Which parts of a path that crosses itself are inside.
        rule: FillRule,
        /// The colour.
        color: Color,
    },
    /// Draws a line along a path.
    #[non_exhaustive]
    Stroke {
        /// Where the line goes.
        path: Path,
        /// How it looks.
        pen: Pen,
    },
    /// Draws a line of text.
    Text(Box<Text>),
    /// Draws the steps up to the matching [`Step::PopClip`] inside a path only.
    #[non_exhaustive]
    PushClip {
        /// What to draw inside of.
        path: Arc<Path>,
        /// Which parts of a path that crosses itself are inside.
        rule: FillRule,
    },
    /// Ends the last clip that has not ended yet.
    PopClip,
}

/// Which parts of the plane are inside a path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FillRule {
    /// Those a line from outside enters an odd number of times (GDI's ALTERNATE).
    #[default]
    EvenOdd,
    /// Those the path goes around, whatever the direction (GDI's WINDING).
    NonZero,
}

/// How a line looks.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Pen {
    /// The width in the picture's units, above 0. Of a pen that a picture scales more on one
    /// axis than on the other it is the root of the product of both widths.
    pub width: f64,
    /// The colour.
    pub color: Color,
    /// The lengths of dashes and gaps in turn, in the picture's units; empty for a line
    /// without gaps.
    pub dashes: Vec<f64>,
    /// How its ends and those of its dashes look.
    pub cap: LineCap,
    /// How its corners look.
    pub join: LineJoin,
    /// How far a mitred corner may reach, in half widths, before it is cut off.
    pub miter_limit: f64,
}

/// How the ends of a line look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum LineCap {
    /// Half a circle.
    #[default]
    Round,
    /// Half a square.
    Square,
    /// Cut off at the end.
    Flat,
}

/// How the corners of a line look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum LineJoin {
    /// Rounded.
    #[default]
    Round,
    /// Cut off.
    Bevel,
    /// Pointed.
    Miter,
}

/// Something a picture holds that its steps leave out or draw otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Omission {
    /// Text that cannot be read, or that is mirrored or part of a path, which is left out.
    Text,
    /// Bitmaps, which are left out.
    Bitmaps,
    /// Hatched and patterned fills, which are left out.
    Patterns,
    /// Colour gradients, which are left out.
    Gradients,
    /// Clips that are not followed, whether anything is drawn in them or not, so that the steps
    /// may show what they hide: those joined out of several areas, those past the first 64 at one
    /// time, regions of WMF pictures, damaged ones, those that records give in a way whose meaning
    /// is not known, those moved where nothing says how far the area around the picture reaches,
    /// those of a WMF picture that then moves its units by ones of the device, which it does not
    /// know (its viewport, its mapping modes), and all those of a picture with a damaged record, a
    /// record that places what is drawn by a value it cannot have, or a layout from right to left,
    /// which may have something else in them.
    Clips,
    /// Drawing that mixes its colour with what lies under it, which covers that instead.
    Mixing,
    /// Drawing in EMF+ records without a copy in plain EMF records, which is left out.
    EmfPlus,
    /// Damaged records, which are left out.
    Damaged,
    /// Other drawing records, which are left out.
    Other,
}

impl std::fmt::Display for Omission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Text => "some text",
            Self::Bitmaps => "bitmaps",
            Self::Patterns => "hatched and patterned fills",
            Self::Gradients => "colour gradients",
            Self::Clips => "clips that are not followed",
            Self::Mixing => "colours mixed with what lies under them",
            Self::EmfPlus => "EMF+ drawing",
            Self::Damaged => "damaged records",
            Self::Other => "some drawing records",
        })
    }
}
