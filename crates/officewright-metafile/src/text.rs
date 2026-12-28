//! Lines of text ([MS-EMF] 2.3.5, [MS-WMF] 2.3.3).

use std::sync::Arc;

use officewright_core::Color;

use crate::Point;
use crate::bytes::Fields;
use crate::codepage::SYMBOL;
use crate::geometry::Rect;

/// A line of text a [`Metafile`](crate::Metafile) draws. Lengths are in the picture's units.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Text {
    /// Its characters, from the first to the last. The codes of a symbol font are those from
    /// U+F000 on.
    pub text: String,
    /// The font the picture asks for.
    pub font: Arc<Font>,
    /// The size of the font.
    pub size: FontSize,
    /// How much wider than the font's own shapes at that size the glyphs are drawn, unless
    /// [`average_width`](Self::average_width) says it.
    pub stretch: f64,
    /// The average width of the font's characters, when the picture asks for one: the glyphs
    /// are stretched until they have it.
    pub average_width: Option<f64>,
    /// The colour.
    pub color: Color,
    /// The colour of the box behind the text, as long as the text and as high as the font's
    /// line; `None` for none.
    pub background: Option<Color>,
    /// The point that places the text.
    pub at: Point,
    /// Where along the text that point is.
    pub align: TextAlign,
    /// Where across the text it is.
    pub origin: TextOrigin,
    /// How far each character's origin is from that of the one before it, the last from the
    /// text's end, one for each character; empty when the picture leaves it to the font.
    pub advances: Vec<f64>,
    /// What is added to the font's own width of each character while `advances` is empty.
    pub character_spacing: f64,
    /// What is added to that of each space besides.
    pub word_spacing: f64,
    /// How far the text is turned around `at`, in degrees against the clock.
    pub angle: f64,
    /// Whether it is read from the right to the left.
    pub right_to_left: bool,
    /// Whether it goes on where the text before it ends, whose length only its font knows.
    /// `at` is then about that place.
    pub follows: bool,
}

impl Text {
    pub(crate) fn is_finite(&self) -> bool {
        let (FontSize::Em(height) | FontSize::Line(height)) = self.size;
        let numbers = [
            height,
            self.stretch,
            self.average_width.unwrap_or_default(),
            self.at.x,
            self.at.y,
            self.character_spacing,
            self.word_spacing,
            self.angle,
        ];
        let mut all = numbers.iter().chain(&self.advances);
        all.all(|number| number.is_finite())
    }

    /// About the box the text takes, for a picture that does not say its size: a character
    /// whose width the font alone knows counts as half as wide as it is high.
    pub(crate) fn bounds(&self) -> Rect {
        let (FontSize::Em(height) | FontSize::Line(height)) = self.size;
        let characters = self.text.chars().count() as f64;
        let length = if self.advances.is_empty() {
            characters * (height / 2.0 * self.stretch + self.character_spacing)
        } else {
            self.advances.iter().sum()
        };
        let left = match self.align {
            TextAlign::Left => 0.0,
            TextAlign::Center => -length / 2.0,
            TextAlign::Right => -length,
        };
        let top = match self.origin {
            TextOrigin::Top => 0.0,
            TextOrigin::Baseline => -0.8 * height,
            TextOrigin::Bottom => -height,
        };
        let (sin, cos) = self.angle.to_radians().sin_cos();
        let path = Rect::new(left, top, left + length, top + height).path();
        let turned = path.map(|Point { x, y }| {
            Point::new(self.at.x + x * cos + y * sin, self.at.y - x * sin + y * cos)
        });
        turned.bounds().unwrap_or_default()
    }
}

/// How large a font is, in the picture's units.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum FontSize {
    /// The size of its em.
    Em(f64),
    /// The height of its line: its ascent and its descent.
    Line(f64),
}

/// Where along a text the point is that places it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextAlign {
    /// At its left end.
    #[default]
    Left,
    /// In its middle.
    Center,
    /// At its right end.
    Right,
}

/// Where across a text the point is that places it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextOrigin {
    /// At the top of the font's line.
    #[default]
    Top,
    /// On the baseline.
    Baseline,
    /// At the bottom of the font's line.
    Bottom,
}

/// The font a picture asks for.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Font {
    /// The name of its family, empty when only the design is asked for.
    pub family: String,
    /// How bold it is, from 1 to 1000; 0 for any, 400 for regular and 700 for bold.
    pub weight: u16,
    /// Whether it is italic.
    pub italic: bool,
    /// Whether the text is underlined.
    pub underline: bool,
    /// Whether the text is struck through.
    pub strikethrough: bool,
    /// Whether it is a font of symbols, whose characters have no meaning of their own.
    pub symbol: bool,
    /// What its shapes are like, for a family that is not there.
    pub design: FontDesign,
}

/// What the shapes of a font are like.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FontDesign {
    /// Not said.
    #[default]
    Unknown,
    /// With serifs.
    Serif,
    /// Without serifs.
    SansSerif,
    /// Every character as wide as the others.
    Monospace,
}

/// The height of the first font in pixels, and of one whose record leaves it to GDI, a
/// hypothesis.
const DEFAULT_PIXELS: f64 = 16.0;

/// A font as it was made: `Font` and the numbers in logical units.
#[derive(Clone, Debug)]
pub(crate) struct FontObject {
    pub(crate) font: Arc<Font>,
    /// Above 0 the height of the line, below 0 that of the em, 0 for `pixels`.
    pub(crate) height: f64,
    /// The height of the line in pixels, for a font that has no other.
    pub(crate) pixels: f64,
    /// The average width, 0 for the font's own.
    pub(crate) width: f64,
    /// In degrees against the clock.
    pub(crate) escapement: f64,
    pub(crate) charset: u8,
}

impl FontObject {
    /// The font that is selected before any other, SYSTEM_FONT.
    pub(crate) fn system() -> Self {
        Self::stock("System", 700, FontDesign::SansSerif, DEFAULT_PIXELS)
    }

    /// A font of GDI's own, `pixels` high whatever the scale.
    pub(crate) fn stock(family: &str, weight: u16, design: FontDesign, pixels: f64) -> Self {
        Self {
            font: Arc::new(Font {
                family: family.to_owned(),
                weight,
                design,
                ..Font::default()
            }),
            height: 0.0,
            pixels,
            width: 0.0,
            escapement: 0.0,
            charset: 0,
        }
    }

    /// The font of a record, whose numbers are of 16 bits when `short`: LogFont ([MS-EMF]
    /// 2.2.13) or Font ([MS-WMF] 2.2.1.2), which differ in them and in the name `name` reads.
    pub(crate) fn read(
        fields: &mut Fields<'_>,
        short: bool,
        name: impl Fn(&mut Fields<'_>) -> Option<String>,
    ) -> Option<Self> {
        let height = fields.coordinate(short)?;
        let width = fields.coordinate(short)?;
        let escapement = fields.coordinate(short)? / 10.0;
        fields.coordinate(short)?; // the turn of each character
        let weight = fields.coordinate(short)?.clamp(0.0, 1000.0);
        let [italic, underline, strikethrough] = [fields.u8()?, fields.u8()?, fields.u8()?];
        let charset = fields.u8()?;
        fields.take(3)?; // precision and quality
        let design = fields.u8()?;
        let family = name(fields)?;
        Some(Self {
            font: Arc::new(Font {
                family,
                weight: weight as u16,
                italic: italic != 0,
                underline: underline != 0,
                strikethrough: strikethrough != 0,
                symbol: charset == SYMBOL,
                design: match (design & 3, design >> 4) {
                    (1, _) | (_, 3) => FontDesign::Monospace,
                    (_, 1) => FontDesign::Serif,
                    (_, 2) => FontDesign::SansSerif,
                    _ => FontDesign::Unknown,
                },
            }),
            height,
            pixels: DEFAULT_PIXELS,
            width: width.abs(),
            escapement,
            charset,
        })
    }
}

/// A text of a record, in logical units.
#[derive(Debug, Default)]
pub(crate) struct Written {
    pub(crate) at: Point,
    pub(crate) text: String,
    /// One for each character, or none.
    pub(crate) advances: Vec<f64>,
    pub(crate) right_to_left: bool,
    /// Whether the graphics mode is the advanced one, in which a font is turned and stretched
    /// with the rest of the picture.
    pub(crate) advanced: bool,
}

/// How texts are placed ([MS-EMF] 2.1.32 and [MS-WMF] 2.1.2.3, TextAlignmentMode).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Alignment(pub(crate) u32);

impl Alignment {
    /// Whether texts stand at the current position, and move it.
    pub(crate) fn at_position(self) -> bool {
        self.0 & 1 != 0
    }

    pub(crate) fn along(self) -> TextAlign {
        match self.0 & 6 {
            6 => TextAlign::Center,
            2 => TextAlign::Right,
            _ => TextAlign::Left,
        }
    }

    pub(crate) fn across(self) -> TextOrigin {
        match self.0 & 0x18 {
            0x18 => TextOrigin::Baseline,
            8 => TextOrigin::Bottom,
            _ => TextOrigin::Top,
        }
    }

    pub(crate) fn right_to_left(self) -> bool {
        self.0 & 0x100 != 0
    }
}
