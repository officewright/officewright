use std::fmt;
use std::sync::Arc;

use skrifa::charmap::Charmap;
use skrifa::raw::tables::os2::{Os2, SelectionFlags};
use skrifa::raw::types::Tag;
use skrifa::raw::{FileRef, FontRef, ReadError, TableProvider};

use crate::error::{Cause, Error, Result};
use crate::face::{EmbeddingPermissions, FaceProperties, FontNames, OutlineFormat};
use crate::subset_check::SubsetCheck;

/// The index of a glyph in a face.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GlyphId(u16);

impl GlyphId {
    /// Glyph 0, `.notdef`, which fonts show for characters they do not have.
    pub const NOTDEF: Self = Self(0);

    /// The glyph with this index.
    pub const fn new(id: u16) -> Self {
        Self(id)
    }

    /// The index.
    pub const fn to_u16(self) -> u16 {
        self.0
    }
}

impl From<u16> for GlyphId {
    fn from(id: u16) -> Self {
        Self(id)
    }
}

impl From<GlyphId> for u16 {
    fn from(glyph: GlyphId) -> Self {
        glyph.0
    }
}

impl fmt::Display for GlyphId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A rectangle in font design units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BoundingBox {
    x_min: i16,
    y_min: i16,
    x_max: i16,
    y_max: i16,
}

impl BoundingBox {
    /// The box with these edges: left, bottom, right and top, the order of a `glyf` entry.
    pub(crate) fn new([x_min, y_min, x_max, y_max]: [i16; 4]) -> Self {
        Self {
            x_min,
            y_min,
            x_max,
            y_max,
        }
    }

    /// The left edge.
    pub fn x_min(self) -> i16 {
        self.x_min
    }

    /// The bottom edge.
    pub fn y_min(self) -> i16 {
        self.y_min
    }

    /// The right edge.
    pub fn x_max(self) -> i16 {
        self.x_max
    }

    /// The top edge.
    pub fn y_max(self) -> i16 {
        self.y_max
    }
}

/// Ascender, descender and line gap, in font design units. The descender is negative
/// below the baseline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LineMetrics {
    ascender: i16,
    descender: i16,
    line_gap: i16,
}

impl LineMetrics {
    /// Distance from the baseline to the top of the line.
    pub fn ascender(self) -> i16 {
        self.ascender
    }

    /// Distance from the baseline to the bottom of the line, negative below it.
    pub fn descender(self) -> i16 {
        self.descender
    }

    /// Extra space between lines.
    pub fn line_gap(self) -> i16 {
        self.line_gap
    }
}

/// The Windows ascent and descent from the `OS/2` table, in font design units. Both
/// are positive: the descent is measured downwards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WinMetrics {
    ascent: u16,
    descent: u16,
}

impl WinMetrics {
    /// `usWinAscent`.
    pub fn ascent(self) -> u16 {
        self.ascent
    }

    /// `usWinDescent`.
    pub fn descent(self) -> u16 {
        self.descent
    }
}

/// The position and thickness of a line drawn through or under text, in font design
/// units, as the font stores them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DecorationMetrics {
    position: i16,
    thickness: i16,
}

impl DecorationMetrics {
    /// The distance from the baseline to the top of the line, positive above it.
    pub fn position(self) -> i16 {
        self.position
    }

    /// The thickness of the line.
    pub fn thickness(self) -> i16 {
        self.thickness
    }
}

/// The size and vertical offset a font recommends for subscripts or superscripts, in font
/// design units, as the font stores them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScriptMetrics {
    size: i16,
    offset: i16,
}

impl ScriptMetrics {
    /// The height of the scripts' em, in design units: `ySubscriptYSize` or
    /// `ySuperscriptYSize`; over the face's units per em, the fraction of the text's size
    /// the font recommends drawing scripts at.
    pub fn size(self) -> i16 {
        self.size
    }

    /// How far the scripts' baseline moves from the text's: `ySubscriptYOffset`, down for
    /// a positive value, or `ySuperscriptYOffset`, up for a positive value.
    pub fn offset(self) -> i16 {
        self.offset
    }
}

/// The vertical metrics a font declares, each set as the font has it.
///
/// Fonts carry three sets, and applications disagree on which one to use: Word on
/// Windows lays out lines with the `OS/2` Windows metrics, which GDI reports, other
/// applications use `hhea` or the typographic set. The layout engine picks, so this
/// type does not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct VerticalMetrics {
    hhea: LineMetrics,
    typo: Option<LineMetrics>,
    win: Option<WinMetrics>,
    use_typo_metrics: bool,
}

impl VerticalMetrics {
    /// The metrics in the `hhea` table.
    pub fn hhea(self) -> LineMetrics {
        self.hhea
    }

    /// `sTypoAscender`, `sTypoDescender` and `sTypoLineGap` from the `OS/2` table.
    pub fn typo(self) -> Option<LineMetrics> {
        self.typo
    }

    /// `usWinAscent` and `usWinDescent` from the `OS/2` table.
    pub fn win(self) -> Option<WinMetrics> {
        self.win
    }

    /// Whether the font asks for the typographic metrics to be used
    /// (`USE_TYPO_METRICS` in `fsSelection`).
    pub fn use_typo_metrics(self) -> bool {
        self.use_typo_metrics
    }
}

/// One face of a TrueType or OpenType font file or font collection, with the data it
/// was read from.
///
/// All metrics are in font design units; [`units_per_em`](Self::units_per_em) of them
/// make one em. Cloning is cheap: the data and the parsed tables are shared. A `FontFace`
/// is `Send` and `Sync`.
///
/// ```
/// use officewright_font::FontFace;
///
/// let data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/minimal.ttf"))?;
/// let font = FontFace::from_bytes(data, 0)?;
/// assert_eq!(font.names().family(), Some("Officewright Test"));
/// let glyph = font.glyph_id('A').expect("the font has A");
/// assert_eq!(font.advance_width(glyph), Some(600));
/// assert_eq!(font.units_per_em(), 1000);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct FontFace(Arc<Inner>);

struct Inner {
    data: Arc<[u8]>,
    index: u32,
    face: Face,
    /// What [`FontFace::check_subset_glyph`] found so far.
    subset_check: SubsetCheck,
}

/// What `FontFace` reads once, when it is created.
struct Face {
    units_per_em: u16,
    advances: Box<[u16]>,
    bounding_box: BoundingBox,
    metrics: VerticalMetrics,
    properties: FaceProperties,
    italic_angle: Option<f64>,
    fixed_pitch: bool,
    cap_height: Option<i16>,
    x_height: Option<i16>,
    underline: Option<DecorationMetrics>,
    strikeout: Option<DecorationMetrics>,
    subscript: Option<ScriptMetrics>,
    superscript: Option<ScriptMetrics>,
    code_pages: Option<u64>,
    has_char_map: bool,
    symbol: bool,
}

impl FontFace {
    /// Reads face `index` of a font file or collection. Use 0 for a single font.
    ///
    /// The face must have the `head`, `maxp`, `hhea` and `hmtx` tables; `cmap`,
    /// `OS/2`, `name` and `post` are read if present. Fonts embedded in PDF files, for
    /// example, often have no `cmap`. A table that is present must be readable, with
    /// all the records its header declares: a damaged one makes the face an error
    /// rather than being taken as missing, so that values such as the embedding
    /// permissions are never guessed. Character map subtables in formats or encodings
    /// that are not read are ignored.
    ///
    /// A `DMAP` table (ISO/IEC 14496-22:2026) is not read, as Word maps characters
    /// through `cmap` only: the face keeps a copy of the data whose table directory leaves
    /// it out ([`data`](Self::data)), so that nothing that reads the face, a shaper
    /// included, finds it.
    ///
    /// # Errors
    ///
    /// [`Error::NotAFont`] if the data is not a font, [`Error::FaceIndexOutOfRange`] if
    /// there is no such face, and [`Error::MissingTable`], [`Error::MalformedTable`],
    /// [`Error::MalformedFace`] or [`Error::InvalidUnitsPerEm`] if the face is damaged.
    pub fn from_bytes(data: impl Into<Arc<[u8]>>, index: u32) -> Result<Self> {
        let data = hide_dmap(data.into(), index)?;
        let face = Face::read(&font_ref(&data, index)?, index)?;
        Ok(Self(Arc::new(Inner {
            data,
            index,
            face,
            subset_check: SubsetCheck::default(),
        })))
    }

    /// The number of faces in a font file: the number of fonts in a collection, 1 for
    /// a single font.
    ///
    /// # Errors
    ///
    /// [`Error::NotAFont`] if the data is not a font or font collection.
    pub fn face_count(data: &[u8]) -> Result<u32> {
        match file_ref(data)? {
            FileRef::Font(_) => Ok(1),
            FileRef::Collection(collection) => Ok(collection.len()),
        }
    }

    /// The data the face was read from: the whole file, so for a collection all of it.
    /// For a face whose font has a `DMAP` table it is a copy whose table directory leaves
    /// that table out ([`from_bytes`](Self::from_bytes)); its bytes stay in the copy.
    pub fn data(&self) -> &[u8] {
        &self.0.data
    }

    /// What [`check_subset_glyph`](Self::check_subset_glyph) found so far, shared by the
    /// clones of the face.
    pub(crate) fn subset_check(&self) -> &SubsetCheck {
        &self.0.subset_check
    }

    /// The index of the face in its file.
    pub fn index(&self) -> u32 {
        self.0.index
    }

    /// The number of font design units per em, between 16 and 16384.
    pub fn units_per_em(&self) -> u16 {
        self.0.face.units_per_em
    }

    /// The number of glyphs, at least 1.
    pub fn glyph_count(&self) -> u16 {
        // The advances were read for every glyph `maxp` declares, which fits in a u16.
        u16::try_from(self.0.face.advances.len()).unwrap_or(u16::MAX)
    }

    /// The advance width of a glyph from the `hmtx` table, `None` if the face has no
    /// such glyph.
    pub fn advance_width(&self, glyph: GlyphId) -> Option<u16> {
        self.0.face.advances.get(usize::from(glyph.0)).copied()
    }

    /// The glyph for a character, `None` if the face does not map it.
    ///
    /// For many lookups, get a [`CharMap`] once with [`char_map`](Self::char_map).
    pub fn glyph_id(&self, ch: char) -> Option<GlyphId> {
        self.char_map().map(ch)
    }

    /// The character map of the face, for looking up glyphs.
    pub fn char_map(&self) -> CharMap<'_> {
        let charmap = font_ref(&self.0.data, self.0.index)
            .map(|font| Charmap::new(&font))
            .unwrap_or_default();
        CharMap {
            charmap,
            glyph_count: self.glyph_count(),
        }
    }

    /// Whether the face has a character map (`cmap` table) with a Unicode or symbol
    /// subtable.
    pub fn has_char_map(&self) -> bool {
        self.0.face.has_char_map
    }

    /// Whether the face is a symbol font: its character map is a Windows symbol
    /// subtable, which maps the characters U+F020 to U+F0FF. Like Windows,
    /// [`glyph_id`](Self::glyph_id) also finds those glyphs at U+0020 to U+00FF.
    pub fn is_symbol(&self) -> bool {
        self.0.face.symbol
    }

    /// The names of the face.
    pub fn names(&self) -> &FontNames {
        &self.0.face.properties.names
    }

    /// The weight class, 1 to 1000; 400 is regular, 700 bold.
    pub fn weight(&self) -> u16 {
        self.0.face.properties.weight
    }

    /// Whether the face is italic or oblique.
    pub fn is_italic(&self) -> bool {
        self.0.face.properties.italic
    }

    /// What the font license allows when the face is embedded in a document.
    pub fn embedding(&self) -> EmbeddingPermissions {
        self.0.face.properties.embedding
    }

    /// How the glyph outlines are stored, `None` for a face without outlines, such as a
    /// bitmap-only font.
    pub fn outline_format(&self) -> Option<OutlineFormat> {
        self.0.face.properties.outlines
    }

    /// Whether the face is a variable font (it has an `fvar` table). Only its default
    /// instance is used.
    pub fn is_variable(&self) -> bool {
        self.0.face.properties.variable
    }

    /// The vertical metrics.
    pub fn metrics(&self) -> VerticalMetrics {
        self.0.face.metrics
    }

    /// The box that encloses all glyphs, from the `head` table.
    pub fn bounding_box(&self) -> BoundingBox {
        self.0.face.bounding_box
    }

    /// The box that encloses the outline of `glyph` where it is drawn, measured from the
    /// glyph's origin: all zeros for a glyph that draws nothing, such as a space.
    ///
    /// For TrueType outlines it is the box of the glyph's entry in the `glyf` table, moved so
    /// that its left edge is at the left side bearing that the `hmtx` table gives, since that is
    /// where the outline is drawn. In most fonts the two are the same. A composite glyph that
    /// takes the metrics of one of its components is moved as that component is.
    ///
    /// For CFF outlines it is the box of what the outline fills, up to where its curves turn,
    /// rounded outwards to whole units and measured in the units of [`Self::units_per_em`] where
    /// the font's matrices say other ones. A contour without any area fills nothing and is left
    /// out. A face finds each box once, and its clones share it.
    ///
    /// `None` if the face has no such glyph or its outline cannot be read: also where a subset
    /// could not hold it ([`Self::check_subset_glyph`]), where the font's matrices move it or
    /// leave it no area, where it is past the numbers of a box, and where the subroutines of CFF
    /// outlines make them take much longer to follow than the size of their table lets expect.
    ///
    /// ```
    /// use officewright_font::FontFace;
    ///
    /// let data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/minimal.ttf"))?;
    /// let font = FontFace::from_bytes(data, 0)?;
    /// let a = font.glyph_id('A').expect("the font has A");
    /// let around = font.glyph_bounding_box(a).expect("a box");
    /// assert_eq!((around.y_min(), around.y_max()), (0, 700));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn glyph_bounding_box(&self, glyph: GlyphId) -> Option<BoundingBox> {
        self.0.subset_check.bounding_box(self, glyph)
    }

    /// The italic angle in degrees counter-clockwise from vertical, from the `post`
    /// table; negative for a font that leans right.
    pub fn italic_angle(&self) -> Option<f64> {
        self.0.face.italic_angle
    }

    /// Whether all glyphs have the same advance width (`isFixedPitch` in `post`).
    pub fn is_fixed_pitch(&self) -> bool {
        self.0.face.fixed_pitch
    }

    /// The height of capital letters, from version 2 of the `OS/2` table on.
    pub fn cap_height(&self) -> Option<i16> {
        self.0.face.cap_height
    }

    /// The height of lowercase letters such as x, from version 2 of the `OS/2` table on.
    pub fn x_height(&self) -> Option<i16> {
        self.0.face.x_height
    }

    /// Where the font puts an underline: `underlinePosition` and `underlineThickness`
    /// from the `post` table, `None` without one. The OpenType specification defines the
    /// position as the top of the underline, not its centre as PostScript's `FontInfo`
    /// does. The values are as stored: a thickness of 0 or a position above the baseline
    /// is returned as it is.
    pub fn underline_metrics(&self) -> Option<DecorationMetrics> {
        self.0.face.underline
    }

    /// Where the font puts a strikeout: `yStrikeoutPosition` and `yStrikeoutSize` from
    /// the `OS/2` table, `None` without one. The position is the top of the stroke, as
    /// for [`underline_metrics`](Self::underline_metrics). The values are as stored.
    pub fn strikeout_metrics(&self) -> Option<DecorationMetrics> {
        self.0.face.strikeout
    }

    /// The size and offset the font recommends for subscripts: `ySubscriptYSize` and
    /// `ySubscriptYOffset` from the `OS/2` table, `None` without one. The values are as
    /// stored: a size of 0 or a negative offset is returned as it is.
    pub fn subscript_metrics(&self) -> Option<ScriptMetrics> {
        self.0.face.subscript
    }

    /// The size and offset the font recommends for superscripts: `ySuperscriptYSize` and
    /// `ySuperscriptYOffset` from the `OS/2` table, `None` without one. The values are as
    /// stored.
    pub fn superscript_metrics(&self) -> Option<ScriptMetrics> {
        self.0.face.superscript
    }

    /// The code pages the font says it supports: `ulCodePageRange1` and `ulCodePageRange2`
    /// from the `OS/2` table, as one set of bits with the specification's numbers, bit 32
    /// being the lowest of the second field. Bits 17 to 21 stand for the code pages of
    /// Japanese, Simplified Chinese, Korean (Wansung), Traditional Chinese and Korean
    /// (Johab). `None` without an `OS/2` table and with one of version 0, which has no such
    /// fields. The bits are as stored: what the font says, not which characters it maps.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/minimal.ttf");
    /// let font = officewright_font::FontFace::from_bytes(std::fs::read(path)?, 0)?;
    /// let japanese = font.code_pages().is_some_and(|bits| bits & (1 << 17) != 0);
    /// assert!(!japanese);
    /// # Ok(())
    /// # }
    /// ```
    pub fn code_pages(&self) -> Option<u64> {
        self.0.face.code_pages
    }
}

impl fmt::Debug for FontFace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FontFace")
            .field("family", &self.names().family())
            .field("subfamily", &self.names().subfamily())
            .field("index", &self.0.index)
            .field("glyph_count", &self.glyph_count())
            .finish_non_exhaustive()
    }
}

/// The character map of a [`FontFace`].
#[derive(Clone)]
pub struct CharMap<'a> {
    charmap: Charmap<'a>,
    glyph_count: u16,
}

impl CharMap<'_> {
    /// The glyph for a character, `None` if the face does not map it.
    pub fn map(&self, ch: char) -> Option<GlyphId> {
        let glyph = u16::try_from(self.charmap.map(ch)?.to_u32()).ok()?;
        // Glyph 0 means "not mapped"; a glyph past the end of the font is a damaged
        // cmap entry and is treated the same.
        (glyph != 0 && glyph < self.glyph_count).then_some(GlyphId(glyph))
    }
}

impl fmt::Debug for CharMap<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CharMap")
            .field("is_symbol", &self.charmap.is_symbol())
            .finish_non_exhaustive()
    }
}

impl Face {
    fn read(font: &FontRef<'_>, face: u32) -> Result<Self> {
        let head = required(font.head(), face, "head")?;
        let units_per_em = head.units_per_em();
        if !(16..=16384).contains(&units_per_em) {
            return Err(Error::InvalidUnitsPerEm { face, units_per_em });
        }
        let maxp = required(font.maxp(), face, "maxp")?;
        let glyph_count = maxp.num_glyphs();
        if glyph_count == 0 {
            return Err(Error::MalformedTable {
                face,
                table: "maxp",
                source: Cause::new("the face has no glyphs"),
            });
        }
        let hhea = required(font.hhea(), face, "hhea")?;
        let hmtx = required(font.hmtx(), face, "hmtx")?;
        if hhea.number_of_h_metrics() == 0 {
            return Err(Error::MalformedTable {
                face,
                table: "hmtx",
                source: Cause::new("numberOfHMetrics is 0"),
            });
        }
        all_records(
            hmtx.h_metrics().len(),
            hhea.number_of_h_metrics(),
            face,
            "hmtx",
        )?;
        // Glyphs past numberOfHMetrics repeat the last advance, so every glyph has one.
        let advances = (0..glyph_count)
            .map(|glyph| {
                hmtx.advance(skrifa::GlyphId::new(u32::from(glyph)))
                    .unwrap_or_default()
            })
            .collect();
        let os2 = optional(font.os2(), face, "OS/2")?;
        let name = optional(font.name(), face, "name")?;
        if let Some(name) = &name {
            all_records(name.name_record().len(), name.count(), face, "name")?;
        }
        let post = optional(font.post(), face, "post")?;
        if let Some(cmap) = optional(font.cmap(), face, "cmap")? {
            all_records(
                cmap.encoding_records().len(),
                cmap.num_tables(),
                face,
                "cmap",
            )?;
        }
        let charmap = Charmap::new(font);
        let properties = FaceProperties::read(&head, os2.as_ref(), name.as_ref(), |tag| {
            font.table_data(skrifa::Tag::new(tag)).is_some()
        });
        Ok(Self {
            units_per_em,
            advances,
            bounding_box: BoundingBox {
                x_min: head.x_min(),
                y_min: head.y_min(),
                x_max: head.x_max(),
                y_max: head.y_max(),
            },
            metrics: VerticalMetrics {
                hhea: LineMetrics {
                    ascender: hhea.ascender().to_i16(),
                    descender: hhea.descender().to_i16(),
                    line_gap: hhea.line_gap().to_i16(),
                },
                typo: os2.as_ref().map(|os2| LineMetrics {
                    ascender: os2.s_typo_ascender(),
                    descender: os2.s_typo_descender(),
                    line_gap: os2.s_typo_line_gap(),
                }),
                win: os2.as_ref().map(|os2| WinMetrics {
                    ascent: os2.us_win_ascent(),
                    descent: os2.us_win_descent(),
                }),
                use_typo_metrics: os2.as_ref().is_some_and(|os2| {
                    os2.fs_selection()
                        .contains(SelectionFlags::USE_TYPO_METRICS)
                }),
            },
            properties,
            italic_angle: post.as_ref().map(|post| post.italic_angle().to_f64()),
            fixed_pitch: post.as_ref().is_some_and(|post| post.is_fixed_pitch() != 0),
            cap_height: os2.as_ref().and_then(Os2::s_cap_height),
            x_height: os2.as_ref().and_then(Os2::sx_height),
            underline: post.as_ref().map(|post| DecorationMetrics {
                position: post.underline_position().to_i16(),
                thickness: post.underline_thickness().to_i16(),
            }),
            strikeout: os2.as_ref().map(|os2| DecorationMetrics {
                position: os2.y_strikeout_position(),
                thickness: os2.y_strikeout_size(),
            }),
            subscript: os2.as_ref().map(|os2| ScriptMetrics {
                size: os2.y_subscript_y_size(),
                offset: os2.y_subscript_y_offset(),
            }),
            superscript: os2.as_ref().map(|os2| ScriptMetrics {
                size: os2.y_superscript_y_size(),
                offset: os2.y_superscript_y_offset(),
            }),
            code_pages: os2.as_ref().and_then(|os2| {
                let low = u64::from(os2.ul_code_page_range_1()?);
                Some(low | u64::from(os2.ul_code_page_range_2()?) << 32)
            }),
            has_char_map: charmap.has_map(),
            symbol: charmap.is_symbol(),
        })
    }
}

fn file_ref(data: &[u8]) -> Result<FileRef<'_>> {
    match FileRef::new(data) {
        // The parser reads a collection whose font offsets do not fit the data as empty.
        Ok(FileRef::Collection(collection)) if collection.is_empty() => Err(Error::NotAFont {
            source: Cause::new("the collection header lists no fonts that fit in the data"),
        }),
        Ok(file) => Ok(file),
        Err(err) => Err(Error::NotAFont {
            source: Cause::new(err.to_string()),
        }),
    }
}

/// The tag of the `DMAP` table, which Skrifa's `Charmap` and HarfRust look characters up
/// in before `cmap`.
const DMAP: Tag = Tag::new(b"DMAP");

/// `data` with every `DMAP` record of face `index`'s table directory left out: Word maps
/// characters through `cmap` only (its reference of `E-dmap-font.docx` draws a font's
/// `cmap` glyphs, not those its `DMAP` gives). The records after it move up and the
/// directory's search fields follow; the table's bytes stay, unreferenced. A face without
/// a `DMAP` table keeps `data` itself, and so does one that cannot be read, which reading
/// the face then refuses.
///
/// # Errors
///
/// [`Error::MalformedFace`] if the face has a `DMAP` table but its directory does not fit
/// in the data, or overlaps a table it keeps or a collection's list of faces.
fn hide_dmap(data: Arc<[u8]>, index: u32) -> Result<Arc<[u8]>> {
    let has_dmap = font_ref(&data, index).is_ok_and(|font| font.table_data(DMAP).is_some());
    if !has_dmap {
        return Ok(data);
    }
    match without_records(&data, index, DMAP) {
        Some(copy) => Ok(copy.into()),
        None => Err(Error::MalformedFace {
            face: index,
            source: Cause::new(
                "its DMAP table cannot be left out: the table directory does not fit in the \
                 data, or overlaps a table or the collection's list of faces",
            ),
        }),
    }
}

/// A copy of `data` without the records of `tag` in face `index`'s table directory;
/// `None` if the directory does not fit in the data, or if a table the face keeps, or a
/// collection's list of faces, lies in the bytes the copy rewrites: the copy would then
/// read otherwise than the file, which the coverage of `FontBook` reads.
fn without_records(data: &[u8], index: u32, tag: Tag) -> Option<Vec<u8>> {
    let u32_at = |at: usize| -> Option<usize> {
        usize::try_from(u32::from_be_bytes(
            data.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
        .ok()
    };
    // A collection lists where each face's directory starts (OpenType, "Font Collections").
    let (start, faces_end) = if data.get(0..4)? == b"ttcf" {
        let at = usize::try_from(index)
            .ok()?
            .checked_mul(4)?
            .checked_add(12)?;
        (u32_at(at)?, u32_at(8)?.checked_mul(4)?.checked_add(12)?)
    } else {
        (0, 0)
    };
    let count = usize::from(u16::from_be_bytes(
        data.get(start + 4..start + 6)?.try_into().ok()?,
    ));
    let records = start.checked_add(12)?;
    let end = records.checked_add(count.checked_mul(16)?)?;
    let directory = data.get(records..end)?;
    let kept: Vec<&[u8]> = directory
        .chunks_exact(16)
        .filter(|record| record.get(0..4) != Some(&tag.to_be_bytes()[..]))
        .collect();
    // The bytes rewritten: the directory's header after its version, and its records.
    let rewritten = start.checked_add(4)?..end;
    let overlaps = |from: usize, to: usize| from < rewritten.end && rewritten.start < to;
    if overlaps(0, faces_end) {
        return None;
    }
    for record in &kept {
        // A record's offset and length, at bytes 8 and 12 of it.
        let field = |offset: usize| -> Option<usize> {
            usize::try_from(u32::from_be_bytes(
                record.get(offset..offset + 4)?.try_into().ok()?,
            ))
            .ok()
        };
        let (offset, length) = (field(8)?, field(12)?);
        if overlaps(offset, offset.checked_add(length)?) {
            return None;
        }
    }
    // searchRange, entrySelector and rangeShift for the records left, which readers
    // compute again; past the 4095 records a u16 holds they are cut to 16 bits, as the
    // format's own arithmetic would.
    let kept_count = u32::try_from(kept.len()).ok()?;
    let selector = kept_count.checked_ilog2().unwrap_or(0);
    let range = if kept_count == 0 {
        0
    } else {
        16_u32 << selector
    };
    let shift = (kept_count * 16).saturating_sub(range);
    let mut copy = data.to_vec();
    let mut header = Vec::with_capacity(8);
    for field in [kept_count, range, selector, shift] {
        header.extend_from_slice(&field.to_be_bytes()[2..]);
    }
    copy.get_mut(start + 4..start + 12)?
        .copy_from_slice(&header);
    let mut table = kept.concat();
    // The records that are left over are zeros.
    table.resize(end - records, 0);
    copy.get_mut(records..end)?.copy_from_slice(&table);
    Some(copy)
}

/// The face `index` of a font file or collection.
pub(crate) fn font_ref(data: &[u8], index: u32) -> Result<FontRef<'_>> {
    match file_ref(data)? {
        FileRef::Font(font) if index == 0 => Ok(font),
        FileRef::Font(_) => Err(Error::FaceIndexOutOfRange { index, count: 1 }),
        FileRef::Collection(collection) => {
            let count = collection.len();
            if index >= count {
                return Err(Error::FaceIndexOutOfRange { index, count });
            }
            collection.get(index).map_err(|err| Error::MalformedFace {
                face: index,
                source: Cause::new(err.to_string()),
            })
        }
    }
}

/// Checks that a table has all the records its header declares. The parser reads a
/// record array that runs past the end of its table as empty, which would make a
/// damaged table look like one without records.
pub(crate) fn all_records(
    read: usize,
    declared: u16,
    face: u32,
    table: &'static str,
) -> Result<()> {
    if read == usize::from(declared) {
        Ok(())
    } else {
        Err(Error::MalformedTable {
            face,
            table,
            source: Cause::new(format!(
                "the table declares {declared} records but holds {read}"
            )),
        })
    }
}

/// A table the face cannot do without.
pub(crate) fn required<T>(
    table: std::result::Result<T, ReadError>,
    face: u32,
    name: &'static str,
) -> Result<T> {
    optional(table, face, name)?.ok_or(Error::MissingTable { face, table: name })
}

/// A table the face may lack; if it has it, the table must be readable.
pub(crate) fn optional<T>(
    table: std::result::Result<T, ReadError>,
    face: u32,
    name: &'static str,
) -> Result<Option<T>> {
    match table {
        Ok(table) => Ok(Some(table)),
        Err(ReadError::TableIsMissing(_)) => Ok(None),
        Err(err) => Err(Error::MalformedTable {
            face,
            table: name,
            source: Cause::new(err.to_string()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::EmbeddingLicense;
    use crate::testing::{self, ADVANCES, CHARS, TestFont};

    fn load(font: &TestFont) -> Result<FontFace> {
        FontFace::from_bytes(font.build(), 0)
    }

    /// A font whose `cmap` maps A to D to glyphs 1 to 4, and, with `dmap`, a `DMAP` that
    /// swaps A and B and maps U+E000 to glyph 4.
    fn mapped(dmap: bool) -> Vec<u8> {
        use testing::{cmap_of, format4};
        let d = |code: u16, glyph: u16| glyph.wrapping_sub(code);
        let cmap = cmap_of(&[(3, 1, format4(&[(0x41, 0x44, d(0x41, 1), 0)], &[]))]);
        let font = TestFont::new("Test Map").with_table(b"cmap", cmap);
        if !dmap {
            return font.build();
        }
        let segments = [
            (0x41, 0x41, d(0x41, 2), 0),
            (0x42, 0x42, d(0x42, 1), 0),
            (0xE000, 0xE000, d(0xE000, 4), 0),
        ];
        font.with_table(b"DMAP", cmap_of(&[(3, 1, format4(&segments, &[]))]))
            .build()
    }

    #[test]
    fn hides_dmap_from_everything_that_reads_the_face() {
        // Word maps characters through `cmap` only (its reference of `E-dmap-font.docx`).
        let (plain, with_dmap) = (mapped(false), mapped(true));
        let face = FontFace::from_bytes(with_dmap.clone(), 0).unwrap();
        assert_eq!(face.glyph_id('A'), Some(GlyphId::new(1)));
        assert_eq!(face.glyph_id('B'), Some(GlyphId::new(2)));
        assert_eq!(face.glyph_id('\u{E000}'), None);
        // Whatever reads the face's data, as the layout's shaper does, finds no `DMAP`, and
        // every other table where it was.
        let hidden = font_ref(face.data(), 0).unwrap();
        let original = font_ref(&with_dmap, 0).unwrap();
        assert!(original.table_data(DMAP).is_some());
        assert!(hidden.table_data(DMAP).is_none());
        let tags: Vec<Tag> = original
            .table_directory()
            .table_records()
            .iter()
            .map(|record| record.tag())
            .filter(|&tag| tag != DMAP)
            .collect();
        assert_eq!(tags.len(), 10);
        for tag in tags {
            let bytes =
                |font: &FontRef<'_>| font.table_data(tag).map(|data| data.as_bytes().to_vec());
            assert_eq!(bytes(&hidden), bytes(&original), "{tag}");
        }
        assert_eq!(
            Charmap::new(&hidden).map('B').map(|glyph| glyph.to_u32()),
            Some(2)
        );
        // The directory's count and search fields are those of the same font without
        // `DMAP`, and the record left over is zeros.
        assert_eq!(face.data().get(4..12), plain.get(4..12));
        assert_eq!(
            face.data().get(12 + 16 * 10..12 + 16 * 11),
            Some(&[0; 16][..])
        );
        assert_eq!(face.data().len(), with_dmap.len());

        // A face without `DMAP` keeps the data it was given, uncopied.
        let shared: Arc<[u8]> = plain.into();
        let face = FontFace::from_bytes(shared.clone(), 0).unwrap();
        assert!(std::ptr::eq(face.data(), &*shared));
    }

    #[test]
    fn hides_every_dmap_record() {
        // Two `DMAP` records: the directory is not sorted, so a reader takes the first,
        // and with the first gone it would take the second. Both go.
        let second = testing::cmap_of(&[(
            3,
            1,
            testing::format4(&[(0x41, 0x41, 3_u16.wrapping_sub(0x41), 0)], &[]),
        )]);
        let mut font = TestFont::new("Test Map")
            .with_table(
                b"cmap",
                testing::cmap_of(&[(
                    3,
                    1,
                    testing::format4(&[(0x41, 0x44, 1_u16.wrapping_sub(0x41), 0)], &[]),
                )]),
            )
            .with_table(
                b"DMAP",
                testing::cmap_of(&[(
                    3,
                    1,
                    testing::format4(&[(0x41, 0x41, 2_u16.wrapping_sub(0x41), 0)], &[]),
                )]),
            )
            .with_table(b"DMAQ", second)
            .build();
        let at = (0..usize::from(u16::from_be_bytes([font[4], font[5]])))
            .map(|i| 12 + 16 * i)
            .find(|&at| &font[at..at + 4] == b"DMAQ")
            .unwrap();
        font[at..at + 4].copy_from_slice(b"DMAP");
        let face = FontFace::from_bytes(font, 0).unwrap();
        assert_eq!(face.glyph_id('A'), Some(GlyphId::new(1)));
        assert!(font_ref(face.data(), 0).unwrap().table_data(DMAP).is_none());
    }

    #[test]
    fn refuses_a_dmap_face_whose_directory_overlaps_a_table_it_keeps() {
        let refused = |data: Vec<u8>| match FontFace::from_bytes(data, 0) {
            Err(err @ Error::MalformedFace { face: 0, .. }) => {
                let cause = std::error::Error::source(&err).map(ToString::to_string);
                assert!(
                    cause
                        .as_deref()
                        .is_some_and(|cause| cause.contains("cannot be left out")),
                    "{err:?}"
                );
            }
            other => panic!("{:?}", other.map(|_| ())),
        };
        // The test font with `DMAP` and a last record, `zzzz`, inside which its `cmap`
        // begins: the copy without `DMAP` would rewrite that `cmap`, which the coverage
        // reads from the file. The face is refused, so the coverage, which finds A, never
        // meets a face that does not map it.
        let data = include_bytes!("../tests/damaged/dmap-cmap-in-directory.ttf").to_vec();
        refused(data.clone());
        let mut book = crate::FontBook::new();
        book.add_bytes(data, crate::FontOrigin::Document).unwrap();
        for id in book.faces_covering('A') {
            if let Ok(face) = book.load(id) {
                assert!(face.glyph_id('A').is_some());
            }
        }

        // A table that lies in the directory's header.
        let mut font = mapped(true);
        let post = (0..11)
            .map(|i| 12 + 16 * i)
            .find(|&at| &font[at..at + 4] == b"post")
            .unwrap();
        font[post + 8..post + 12].copy_from_slice(&4_u32.to_be_bytes());
        refused(font.clone());
        // Its edges: a table of the two bytes of the table count, and one that starts
        // before the bytes rewritten and reaches into them.
        font[post + 8..post + 16].copy_from_slice(&[0, 0, 0, 4, 0, 0, 0, 2]);
        refused(font.clone());
        font[post + 8..post + 16].copy_from_slice(&[0, 0, 0, 2, 0, 0, 0, 32]);
        refused(font);
        // A table that starts where the directory ends, as real fonts lay them out, is
        // kept: here `AAAA`, which sorts before `DMAP` and so comes first.
        let first = TestFont::new("Test Map")
            .with_table(b"AAAA", vec![1; 8])
            .with_table(
                b"DMAP",
                testing::cmap_of(&[(3, 1, testing::format4(&[(0x41, 0x41, 0, 0)], &[]))]),
            )
            .build();
        let end = 12 + 16 * usize::from(u16::from_be_bytes([first[4], first[5]]));
        assert_eq!(
            u32::from_be_bytes(first[20..24].try_into().unwrap()) as usize,
            end
        );
        let face = FontFace::from_bytes(first, 0).unwrap();
        let hidden = font_ref(face.data(), 0).unwrap();
        assert_eq!(
            hidden
                .table_data(Tag::new(b"AAAA"))
                .map(|d| d.as_bytes().to_vec()),
            Some(vec![1; 8])
        );

        // A collection of three faces whose first face's directory starts at byte 16,
        // inside the list of faces: its version is the second face's offset and its table
        // count the upper half of the third's, both 0x0001_0000, and its one record,
        // `DMAP`, follows the list.
        let dmap = testing::cmap_of(&[(3, 1, testing::format4(&[(0x41, 0x41, 0, 0)], &[]))]);
        let mut ttc = b"ttcf".to_vec();
        for value in [0x0001_0000_u32, 3, 16, 0x0001_0000, 0x0001_0000] {
            ttc.extend_from_slice(&value.to_be_bytes());
        }
        ttc.extend_from_slice(&[0; 4]); // the directory's search fields, after the list
        ttc.extend_from_slice(b"DMAP");
        ttc.extend_from_slice(&0_u32.to_be_bytes());
        ttc.extend_from_slice(&44_u32.to_be_bytes());
        ttc.extend_from_slice(&u32::try_from(dmap.len()).unwrap().to_be_bytes());
        ttc.extend_from_slice(&dmap);
        ttc.resize(0x0001_0100, 0);
        assert!(font_ref(&ttc, 0).unwrap().table_data(DMAP).is_some());
        refused(ttc);
    }

    #[test]
    fn hides_dmap_in_the_face_of_a_collection_that_has_it() {
        let ttc: Arc<[u8]> = testing::collection(&[mapped(false), mapped(true)]).into();
        let first = FontFace::from_bytes(ttc.clone(), 0).unwrap();
        assert!(std::ptr::eq(first.data(), &*ttc));
        let second = FontFace::from_bytes(ttc.clone(), 1).unwrap();
        assert_eq!(second.glyph_id('A'), Some(GlyphId::new(1)));
        assert!(
            font_ref(second.data(), 1)
                .unwrap()
                .table_data(DMAP)
                .is_none()
        );
        // The other face of the copy is as it was.
        assert_eq!(
            font_ref(second.data(), 0)
                .unwrap()
                .table_directory()
                .num_tables(),
            10
        );
        assert_eq!(
            second.data().get(..12 + 4 * 2 + 12),
            ttc.get(..12 + 4 * 2 + 12)
        );
    }

    #[test]
    fn reads_a_truetype_face() {
        let font = load(&TestFont::new("Test Sans")).unwrap();
        assert_eq!(font.units_per_em(), 1000);
        assert_eq!(font.glyph_count(), 5);
        assert_eq!(font.outline_format(), Some(OutlineFormat::TrueType));
        assert!(!font.is_variable());
        assert!(font.has_char_map());
        assert!(!font.is_symbol());
        assert_eq!(font.names().family(), Some("Test Sans"));
        assert_eq!(font.names().subfamily(), Some("Regular"));
        assert_eq!(font.names().postscript_name(), Some("TestSans-Regular"));
        assert_eq!(font.weight(), 400);
        assert!(!font.is_italic());
        assert_eq!(font.embedding().license(), EmbeddingLicense::Installable);
        assert_eq!(font.italic_angle(), Some(0.0));
        assert!(!font.is_fixed_pitch());
        assert_eq!(font.cap_height(), Some(700));
        assert_eq!(font.x_height(), Some(500));
        let bbox = font.bounding_box();
        assert_eq!(
            (bbox.x_min(), bbox.y_min(), bbox.x_max(), bbox.y_max()),
            (0, 0, 600, 850)
        );
    }

    #[test]
    fn maps_characters_to_glyphs_with_their_advances() {
        let font = load(&TestFont::new("Test Sans")).unwrap();
        let map = font.char_map();
        for (ch, glyph) in CHARS {
            assert_eq!(map.map(ch), Some(GlyphId::new(glyph)), "{ch:?}");
        }
        assert_eq!(map.map('B'), None);
        for (glyph, advance) in ADVANCES.iter().enumerate() {
            assert_eq!(
                font.advance_width(GlyphId::new(glyph as u16)),
                Some(*advance)
            );
        }
        assert_eq!(font.advance_width(GlyphId::new(5)), None);
    }

    #[test]
    fn keeps_all_three_sets_of_vertical_metrics() {
        let metrics = load(&TestFont::new("Test Sans")).unwrap().metrics();
        assert_eq!(metrics.hhea().ascender(), 800);
        assert_eq!(metrics.hhea().descender(), -200);
        assert_eq!(metrics.hhea().line_gap(), 90);
        let typo = metrics.typo().unwrap();
        assert_eq!(
            (typo.ascender(), typo.descender(), typo.line_gap()),
            (800, -200, 90)
        );
        let win = metrics.win().unwrap();
        assert_eq!((win.ascent(), win.descent()), (900, 250));
        assert!(!metrics.use_typo_metrics());
    }

    #[test]
    fn reads_the_code_pages_as_one_set_of_bits() {
        // The test font says Latin 1, bit 0.
        assert_eq!(
            load(&TestFont::new("Test Sans")).unwrap().code_pages(),
            Some(1)
        );
        // MS Gothic's bits as a font table gives them (csb0 0002009F): bit 17 is Japanese.
        // The second field follows the first: its lowest bit is bit 32, its highest bit 63.
        let mut data = TestFont::new("Test Sans").build();
        let tables = usize::from(u16::from_be_bytes([data[4], data[5]]));
        let record = (0..tables)
            .map(|i| 12 + 16 * i)
            .find(|&at| &data[at..at + 4] == b"OS/2")
            .unwrap();
        let table = u32::from_be_bytes(data[record + 8..record + 12].try_into().unwrap());
        let at = table as usize + 78;
        data[at..at + 4].copy_from_slice(&0x0002_009F_u32.to_be_bytes());
        data[at + 4..at + 8].copy_from_slice(&0x8000_0001_u32.to_be_bytes());
        let font = FontFace::from_bytes(data, 0).unwrap();
        assert_eq!(font.code_pages(), Some(0x8000_0001_0002_009F));
        // Version 0 of the table has no such fields, a font without the table no table.
        let version_0 = load(&TestFont::new("Test Sans").fs_type(0, 0)).unwrap();
        assert_eq!(version_0.code_pages(), None);
        let without_os2 = load(&TestFont::new("Test Sans").without_table(b"OS/2")).unwrap();
        assert_eq!(without_os2.code_pages(), None);
    }

    #[test]
    fn reads_the_script_metrics_as_stored() {
        // Issue #722: the test font's OS/2 table: subscripts 600 units high, 75 below the
        // baseline; superscripts 600 high, 350 above it.
        let font = load(&TestFont::new("Test Sans")).unwrap();
        let subscript = font.subscript_metrics().unwrap();
        assert_eq!((subscript.size(), subscript.offset()), (600, 75));
        let superscript = font.superscript_metrics().unwrap();
        assert_eq!((superscript.size(), superscript.offset()), (600, 350));
        // Each value from its own field: the test font's OS/2 table with ySubscriptYSize
        // 610, ySubscriptYOffset -20, ySuperscriptYSize 590 and ySuperscriptYOffset 330.
        let data = TestFont::new("Test Sans").build();
        let tables = usize::from(u16::from_be_bytes([data[4], data[5]]));
        let record = (0..tables)
            .map(|i| 12 + 16 * i)
            .find(|&at| &data[at..at + 4] == b"OS/2")
            .unwrap();
        let at = |field: usize| {
            u32::from_be_bytes(data[record + field..record + field + 4].try_into().unwrap())
                as usize
        };
        let mut os2 = data[at(8)..at(8) + at(12)].to_vec();
        for (offset, value) in [(12, 610i16), (16, -20), (20, 590), (24, 330)] {
            os2[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
        }
        let font = load(&TestFont::new("Test Sans").with_table(b"OS/2", os2)).unwrap();
        let subscript = font.subscript_metrics().unwrap();
        assert_eq!((subscript.size(), subscript.offset()), (610, -20));
        let superscript = font.superscript_metrics().unwrap();
        assert_eq!((superscript.size(), superscript.offset()), (590, 330));
        // Without an OS/2 table there are none.
        let without_os2 = load(&TestFont::new("Test Sans").without_table(b"OS/2")).unwrap();
        assert_eq!(without_os2.subscript_metrics(), None);
        assert_eq!(without_os2.superscript_metrics(), None);
    }

    #[test]
    fn reads_underline_and_strikeout_as_stored() {
        // The test font's post and OS/2 tables: underline at -100, 50 thick; strikeout at
        // 250, 50 thick.
        let font = load(&TestFont::new("Test Sans")).unwrap();
        let underline = font.underline_metrics().unwrap();
        assert_eq!((underline.position(), underline.thickness()), (-100, 50));
        let strikeout = font.strikeout_metrics().unwrap();
        assert_eq!((strikeout.position(), strikeout.thickness()), (250, 50));

        let without_post = load(&TestFont::new("Test Sans").without_table(b"post")).unwrap();
        assert_eq!(without_post.underline_metrics(), None);
        assert!(without_post.strikeout_metrics().is_some());
        let without_os2 = load(&TestFont::new("Test Sans").without_table(b"OS/2")).unwrap();
        assert_eq!(without_os2.strikeout_metrics(), None);
        assert!(without_os2.underline_metrics().is_some());

        // A version 3 post table with an underline above the baseline and no thickness:
        // returned as stored, not corrected.
        let mut post = Vec::new();
        post.extend_from_slice(&0x0003_0000_u32.to_be_bytes());
        post.extend_from_slice(&0_u32.to_be_bytes()); // italicAngle
        post.extend_from_slice(&30_i16.to_be_bytes()); // underlinePosition
        post.extend_from_slice(&0_i16.to_be_bytes()); // underlineThickness
        post.extend_from_slice(&[0; 20]); // isFixedPitch and the memory fields
        let odd = load(&TestFont::new("Test Sans").with_table(b"post", post.clone())).unwrap();
        let underline = odd.underline_metrics().unwrap();
        assert_eq!((underline.position(), underline.thickness()), (30, 0));

        // A post table cut short is a damaged face, not one without an underline.
        post.truncate(10);
        let err = load(&TestFont::new("Test Sans").with_table(b"post", post)).unwrap_err();
        assert!(
            matches!(err, Error::MalformedTable { table: "post", .. }),
            "{err:?}"
        );
    }

    #[test]
    fn symbol_fonts_map_the_low_range_like_windows() {
        let font = load(&TestFont::new("Test Symbol").symbol()).unwrap();
        assert!(font.is_symbol());
        assert_eq!(font.glyph_id('A'), Some(GlyphId::new(2)));
        assert_eq!(font.glyph_id('\u{F041}'), Some(GlyphId::new(2)));
    }

    #[test]
    fn reads_style_from_os2_and_head() {
        let font = load(&TestFont::new("Test Sans").style("Bold Italic", 700, true)).unwrap();
        assert_eq!(font.weight(), 700);
        assert!(font.is_italic());
        assert_eq!(font.italic_angle(), Some(-12.0));
        // Without OS/2, head.macStyle decides.
        let font = load(
            &TestFont::new("Test Sans")
                .style("Bold", 700, false)
                .without_table(b"OS/2"),
        )
        .unwrap();
        assert_eq!(font.weight(), 700);
        assert_eq!(font.metrics().win(), None);
        assert_eq!(font.cap_height(), None);
        assert_eq!(font.embedding(), EmbeddingPermissions::default());
    }

    #[test]
    fn reads_embedding_permissions() {
        let font = load(&TestFont::new("Test Sans").fs_type(0x0102, 4)).unwrap();
        assert!(!font.embedding().allows_embedding());
        assert!(!font.embedding().allows_subsetting());
    }

    #[test]
    fn reads_every_face_of_a_collection() {
        let regular = TestFont::new("Test Sans").build();
        let bold = TestFont::new("Test Sans").style("Bold", 700, false).build();
        let ttc = testing::collection(&[regular, bold]);
        assert_eq!(FontFace::face_count(&ttc).unwrap(), 2);
        let font = FontFace::from_bytes(ttc.clone(), 1).unwrap();
        assert_eq!(font.index(), 1);
        assert_eq!(font.names().subfamily(), Some("Bold"));
        assert_eq!(font.glyph_id('A'), Some(GlyphId::new(2)));
        assert!(matches!(
            FontFace::from_bytes(ttc, 2),
            Err(Error::FaceIndexOutOfRange { index: 2, count: 2 })
        ));
    }

    #[test]
    fn a_single_font_has_only_face_0() {
        let data = TestFont::new("Test Sans").build();
        assert_eq!(FontFace::face_count(&data).unwrap(), 1);
        assert!(matches!(
            FontFace::from_bytes(data, 1),
            Err(Error::FaceIndexOutOfRange { index: 1, count: 1 })
        ));
    }

    #[test]
    fn rejects_data_that_is_not_a_font() {
        for data in [&b""[..], b"hello, world", b"%PDF-1.4\n"] {
            assert!(matches!(
                FontFace::from_bytes(data, 0),
                Err(Error::NotAFont { .. })
            ));
            assert!(matches!(
                FontFace::face_count(data),
                Err(Error::NotAFont { .. })
            ));
        }
    }

    #[test]
    fn a_collection_whose_fonts_do_not_fit_is_not_a_font() {
        // Two fonts declared but the file ends after one offset; and no fonts at all.
        let short = b"ttcf\0\x01\0\0\0\0\0\x02\0\0\0\x10".to_vec();
        let empty = b"ttcf\0\x01\0\0\0\0\0\0".to_vec();
        for data in [short, empty] {
            assert!(matches!(
                FontFace::face_count(&data),
                Err(Error::NotAFont { .. })
            ));
            assert!(matches!(
                FontFace::from_bytes(data, 0),
                Err(Error::NotAFont { .. })
            ));
        }
    }

    #[test]
    fn a_face_needs_at_least_one_glyph() {
        // maxp version 0.5 with numGlyphs 0.
        let maxp = vec![0, 0, 0x50, 0, 0, 0];
        let err = load(&TestFont::new("Test Sans").with_table(b"maxp", maxp)).unwrap_err();
        assert!(
            matches!(err, Error::MalformedTable { table: "maxp", .. }),
            "{err}"
        );
    }

    #[test]
    fn reads_style_when_os2_has_no_usable_weight() {
        let weight = |font: TestFont| load(&font).unwrap().weight();
        // Weight class 0 or above 1000: the bold flags decide.
        assert_eq!(
            weight(TestFont::new("T").style("Bold", 700, false).weight_class(0)),
            700
        );
        assert_eq!(weight(TestFont::new("T").weight_class(1001)), 400);
        // macStyle alone marks the face bold.
        assert_eq!(weight(TestFont::new("T").weight_class(0).mac_style(1)), 700);
        assert_eq!(weight(TestFont::new("T").weight_class(0)), 400);
        // A valid weight class wins over the flags.
        assert_eq!(
            weight(TestFont::new("T").weight_class(500).mac_style(1)),
            500
        );
    }

    #[test]
    fn truetype_outlines_need_glyf_and_loca() {
        let font = load(&TestFont::new("Test Sans").without_table(b"loca")).unwrap();
        assert_eq!(font.outline_format(), None);
    }

    #[test]
    fn reports_missing_tables() {
        for (tag, name) in [
            (b"head", "head"),
            (b"maxp", "maxp"),
            (b"hhea", "hhea"),
            (b"hmtx", "hmtx"),
        ] {
            let err = load(&TestFont::new("Test Sans").without_table(tag)).unwrap_err();
            assert!(
                matches!(err, Error::MissingTable { face: 0, table } if table == name),
                "{err}"
            );
        }
    }

    #[test]
    fn optional_tables_may_be_missing() {
        let font = load(
            &TestFont::new("Test Sans")
                .without_table(b"cmap")
                .without_table(b"name")
                .without_table(b"post"),
        )
        .unwrap();
        assert!(!font.has_char_map());
        assert_eq!(font.glyph_id('A'), None);
        assert_eq!(font.names().family(), None);
        assert_eq!(font.italic_angle(), None);
    }

    #[test]
    fn reports_damaged_tables() {
        let err = load(&TestFont::new("Test Sans").with_table(b"hmtx", vec![0; 6])).unwrap_err();
        assert!(
            matches!(err, Error::MalformedTable { table: "hmtx", .. }),
            "{err}"
        );
        let err = load(&TestFont::new("Test Sans").with_table(b"OS/2", vec![0; 10])).unwrap_err();
        assert!(
            matches!(err, Error::MalformedTable { table: "OS/2", .. }),
            "{err}"
        );
        let err = load(&TestFont::new("Test Sans").with_table(b"cmap", vec![0; 2])).unwrap_err();
        assert!(
            matches!(err, Error::MalformedTable { table: "cmap", .. }),
            "{err}"
        );
    }

    #[test]
    fn tables_must_hold_the_records_they_declare() {
        // A cmap declaring 2 encoding records and holding none, one declaring 65535.
        for cmap in [vec![0, 0, 0, 2], vec![0, 0, 0xFF, 0xFF]] {
            let err = load(&TestFont::new("Test Sans").with_table(b"cmap", cmap)).unwrap_err();
            assert!(
                matches!(err, Error::MalformedTable { table: "cmap", .. }),
                "{err}"
            );
        }
        // A name table declaring 3 records and holding none.
        let err = load(&TestFont::new("Test Sans").with_table(b"name", vec![0, 0, 0, 3, 0, 6]))
            .unwrap_err();
        assert!(
            matches!(err, Error::MalformedTable { table: "name", .. }),
            "{err}"
        );
        // An hhea that declares no metrics at all.
        let mut hhea = testing::hhea();
        let len = hhea.len();
        hhea[len - 2..].fill(0);
        let err = load(&TestFont::new("Test Sans").with_table(b"hhea", hhea)).unwrap_err();
        assert!(
            std::error::Error::source(&err)
                .is_some_and(|cause| cause.to_string() == "numberOfHMetrics is 0"),
            "{err}"
        );
        // An hmtx with 2 of the 5 metrics hhea declares.
        let err = load(&TestFont::new("Test Sans").with_table(b"hmtx", vec![0; 8])).unwrap_err();
        assert!(
            matches!(err, Error::MalformedTable { table: "hmtx", .. }),
            "{err}"
        );
        assert!(
            std::error::Error::source(&err)
                .is_some_and(|cause| cause.to_string().contains("declares 5 records but holds")),
            "{err}"
        );
    }

    #[test]
    fn rejects_units_per_em_outside_the_opentype_range() {
        for units_per_em in [0, 15, 16385] {
            let err = load(&TestFont::new("Test Sans").units_per_em(units_per_em)).unwrap_err();
            assert!(matches!(err, Error::InvalidUnitsPerEm { .. }), "{err}");
        }
        load(&TestFont::new("Test Sans").units_per_em(16)).unwrap();
    }

    #[test]
    fn keeps_localized_and_typographic_names() {
        let font = load(
            &TestFont::new("Test Sans Light")
                .typographic("Test Sans", "Light")
                .localized_family(0x0804, "测试"),
        )
        .unwrap();
        let names = font.names();
        assert_eq!(names.family(), Some("Test Sans Light"));
        assert_eq!(names.typographic_family(), Some("Test Sans"));
        assert_eq!(names.typographic_subfamily(), Some("Light"));
        assert_eq!(
            names.families().collect::<Vec<_>>(),
            ["Test Sans Light", "测试"]
        );
    }

    #[test]
    fn damaged_fonts_give_errors_not_panics() {
        let data = TestFont::new("Test Sans").build();
        for len in 0..data.len() {
            let _ = FontFace::from_bytes(&data[..len], 0);
        }
        for at in 0..data.len() {
            for value in [0x00, 0x7F, 0xFF] {
                let mut damaged = data.clone();
                damaged[at] = value;
                if let Ok(font) = FontFace::from_bytes(damaged, 0) {
                    for ch in ['A', '\u{C1}', '\u{F041}'] {
                        if let Some(glyph) = font.glyph_id(ch) {
                            assert!(glyph.to_u16() < font.glyph_count());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn minimal_font_file_is_up_to_date() {
        // The doc examples read this file, so they also run from the published crate.
        // Regenerate it with OFFICEWRIGHT_UPDATE_TEST_FONT=1 after changing the builder.
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/minimal.ttf");
        let expected = TestFont::new("Officewright Test").build();
        if std::env::var_os("OFFICEWRIGHT_UPDATE_TEST_FONT").is_some() {
            std::fs::write(path, &expected).unwrap();
        }
        assert!(
            std::fs::read(path).unwrap() == expected,
            "{path} is stale; run the tests with OFFICEWRIGHT_UPDATE_TEST_FONT=1"
        );
    }
}
