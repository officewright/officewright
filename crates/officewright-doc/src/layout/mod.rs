//! The document as the layout engine reads it: the translation of the model into the
//! layout IR of `officewright-layout`, on the way to PDF.
//!
//! The IR wants everything resolved: the formatting in effect of every paragraph, run,
//! paragraph mark and list label ([`Formats`]), lengths in points, colours as values.
//! What the IR cannot hold yet, or what the model does not read yet, is left out and
//! listed in [`Translation::left_out`], so that users know why the output differs from
//! Word's.

mod drawing;
mod inline;
mod links;
mod list;
mod notes;
mod paragraph;
mod render;
mod section;
mod shape;
mod style;
mod table;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use officewright_core::Pt;
use officewright_layout::ir;
use officewright_layout::{LayoutReport, Location, ReportEntry, ReportKind};

use crate::model::xml::Span;
use crate::model::{Block, Document, Formats, nested_form_fields};

#[cfg(test)]
thread_local! {
    /// Work the translation did on this thread, for tests of its cost: inlines added to
    /// paragraphs and field results, bytes of names and tags looked up to share run
    /// styles, run styles built, places tried to cut names, comparisons of compatibility
    /// flags, table cells copied where a horizontal merge should move them, cells whose
    /// properties in effect were worked out, paragraph properties not shared, and bytes
    /// of link addresses looked up and of link targets made, and steps taken to find the
    /// widths of table cells.
    pub(crate) static WORK: std::cell::Cell<Work> = const { std::cell::Cell::new(Work {
        inlines: 0,
        compared: 0,
        built: 0,
        cut_steps: 0,
        flags: 0,
        cell_copies: 0,
        cell_reads: 0,
        label_checks: 0,
        paragraph_props: 0,
        props_compared: 0,
        link_key_bytes: 0,
        link_target_bytes: 0,
        cell_widths: 0,
    }) };
}

/// The kinds of work [`WORK`] counts.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Work {
    pub(crate) inlines: usize,
    pub(crate) compared: usize,
    pub(crate) built: usize,
    pub(crate) cut_steps: usize,
    pub(crate) flags: usize,
    /// Table cells widened by a horizontal merge whose blocks were not where the cell
    /// was built: copies, where the cell should have been moved.
    pub(crate) cell_copies: usize,
    /// Cells whose properties in effect the formatting worked out.
    pub(crate) cell_reads: usize,
    /// Levels of list instances whose labels were looked at for what they draw.
    pub(crate) label_checks: usize,
    /// Paragraph properties not shared with an earlier paragraph's.
    pub(crate) paragraph_props: usize,
    /// Comparisons of paragraph properties with kept ones.
    pub(crate) props_compared: usize,
    /// Bytes of the keys of link addresses looked up: a hyperlink's anchor, a field's
    /// target and anchor.
    pub(crate) link_key_bytes: usize,
    /// Bytes of the link targets made.
    pub(crate) link_target_bytes: usize,
    /// Steps taken to find the widths of table cells in the grid: one for each column of a
    /// table's grid, and one for each cell.
    pub(crate) cell_widths: usize,
}

/// Counts work for [`WORK`].
#[cfg(test)]
fn work(count: impl FnOnce(&mut Work)) {
    let mut work = WORK.get();
    count(&mut work);
    WORK.set(work);
}

/// The most entries a translation lists, the last of which counts the others when there
/// are more.
const MAX_LEFT_OUT: usize = 1000;

/// Whether Word uses OpenType features in a document: ligatures and contextual
/// alternates, which it uses only when the compatibility setting
/// `enableOpenTypeFeatures` is on, off by default ([MS-DOCX] 2.3.3). Of the setting
/// written twice, the last counts, as for the other compatibility settings. The note
/// names kerning too, which the translation does not gate yet (see `translate_run_style`).
fn open_type_features(document: &Document) -> bool {
    document
        .settings()
        .compatibility_settings()
        .iter()
        .rev()
        .find(|setting| setting.name() == "enableOpenTypeFeatures")
        .and_then(|setting| setting.value())
        .is_some_and(|value| matches!(value.trim(), "1" | "true" | "on"))
}

impl Document {
    /// The document in the layout IR of `officewright-layout`, with what the IR does not
    /// hold listed in [`Translation::left_out`]. The IR, and so this function, is exempt
    /// from semver until 1.0.
    ///
    /// Not translated yet, and listed: the table properties of a table style's conditional
    /// formats and a row's table property exceptions, drawings that show neither a picture
    /// nor a text box (shapes, charts, groups, in DrawingML or VML) and other objects, the
    /// text boxes of a group of VML shapes, a reference to a note inside a text box,
    /// equations, and spacing given in line units on a document grid, which keeps its
    /// value in points.
    ///
    /// Also listed is what the IR has no place for yet: a row's own alignment and cell
    /// spacing where they differ from the table's, a row's hidden end mark, a cell's
    /// text fitting and diagonal borders, and the content of a cell that continues a
    /// horizontal merge. A cell that does not end with a paragraph, which Word refuses
    /// to open, gets an empty one, and that is listed too.
    ///
    /// And, once per document at the first place each is met, what the IR has no place for
    /// yet in sections, paragraphs, runs, pictures and text boxes: page borders, line
    /// numbers, the document grid, vertical text and the order of the columns of a
    /// right-to-left section; right-to-left paragraphs, text frames
    /// and drop caps; in a run that shows text and is not hidden, or in a list label that
    /// is not hidden, embossed, engraved, outlined and shadowed text, emphasis marks, Word
    /// 2010's effects of text (glow, shadow, reflection, outline, fill and 3-D) unless
    /// their values change nothing, and, with `enableOpenTypeFeatures` on, its forms and
    /// spacing of figures and stylistic sets other than the font's default; borders around
    /// text, in a run that is not hidden and shows text, a tab or a picture in the line; a
    /// picture's outline, its colour effects, its shadow, reflection, glow, soft edges and
    /// 3-D effects, and a shape it is cut to; in a text box, a link to the next box of a
    /// chain, a turn, vertical text, WordArt, columns, a shape other than a rectangle, a
    /// shadow or other effects, text cut off at its bottom, a negative inset, a fill of a
    /// gradient, a pattern or a picture, a line of a colour the IR does not hold, of dashes
    /// it has no style for or inside the frame, and a fill or a line partly transparent; a
    /// picture or an object in the line of a raised or lowered run; and a paragraph mark, a
    /// table row or a table cell deleted as a tracked change, which the IR keeps, and a
    /// paragraph mark moved away. A deleted mark is listed only where a paragraph or a
    /// table follows, in the same cell or story or in the next section: the last paragraph
    /// of a cell or a story is joined to nothing. A row in which the last paragraph mark of
    /// every cell is deleted or moved away is listed as a deleted row, since that is how
    /// Word writes a row it moves. Other tracked changes are taken as accepted and comments
    /// are left out, as Word's PDF of the document without markup shows them, so they are
    /// not listed.
    ///
    /// ```
    /// # fn main() -> officewright_doc::Result<()> {
    /// use officewright_doc::Document;
    ///
    /// let document = Document::open("tests/data/hello.docx")?;
    /// let translation = document.to_layout_ir();
    /// // The IR is valid for every document the reader opens.
    /// assert!(translation.document().validate().is_ok());
    /// assert_eq!(translation.document().sections().len(), 1);
    /// for entry in translation.left_out() {
    ///     println!("{entry}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[cfg_attr(not(feature = "unstable-ir"), doc(hidden))]
    pub fn to_layout_ir(&self) -> Translation {
        Translator::new(self).translate()
    }
}

/// A document translated into the layout IR, and what the translation left out.
#[cfg_attr(not(feature = "unstable-ir"), doc(hidden))]
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Translation {
    document: ir::Document,
    left_out: Vec<ReportEntry>,
}

impl Translation {
    /// The document in the IR.
    pub fn document(&self) -> &ir::Document {
        &self.document
    }

    /// The document in the IR, taken out of the translation.
    pub fn into_document(self) -> ir::Document {
        self.document
    }

    /// What the IR does not hold, or holds otherwise than Word lays it out, in document
    /// order; at most 1,000 entries, the last of which then counts the others.
    pub fn left_out(&self) -> &[ReportEntry] {
        &self.left_out
    }

    /// The document in the IR and what the translation left out, as a report the layout
    /// adds its own entries to.
    pub fn into_parts(self) -> (ir::Document, LayoutReport) {
        (self.document, self.left_out.into_iter().collect())
    }
}

/// One step of the place in the IR the translation is at.
#[derive(Clone, Copy, Debug)]
enum Step {
    Field(&'static str),
    Index(usize),
}

/// The state of one translation.
struct Translator<'a> {
    document: &'a Document,
    /// Whether the document's compatibility setting `enableOpenTypeFeatures` is on.
    open_type_features: bool,
    formats: Formats<'a>,
    ir: ir::Document,
    run_styles: style::RunStyles,
    /// The paragraph properties given to the IR so far, by a fingerprint of them, at most
    /// [`paragraph::SHARED_PER_FINGERPRINT`] for each: paragraphs with equal properties
    /// share one (#275).
    paragraph_props: paragraph::SharedProps,
    /// What a line of spacing in line units is in the section being translated: 12 pt
    /// without a document grid, the grid's pitch on one, none on a grid without a pitch,
    /// where the units keep their value in points.
    line_unit: Option<Pt>,
    /// What a character of an indent in character units is in the section being
    /// translated on a grid of characters; none off one, where it is a size of the
    /// paragraph's text.
    char_pitch: Option<Pt>,
    lists: list::Lists,
    /// A key per paragraph style, by its place among the styles, for contextual spacing.
    style_keys: HashMap<usize, ir::StyleKey>,
    left_out: Vec<ReportEntry>,
    /// Entries not listed once the list is full.
    omitted: usize,
    path: Vec<Step>,
    /// How many tables the current block is in.
    table_depth: usize,
    /// The translated blocks of each header and footer used so far, by story, and their
    /// weight, the bytes a copy of them takes.
    header_footers: HashMap<u32, (Vec<ir::Block>, usize)>,
    /// The weight of the headers and footers copied into sections so far.
    copied: usize,
    /// The IR note of each note referred to so far: whether it is an endnote, and its id.
    notes: HashMap<(bool, i64), ir::NoteId>,
    /// Whether the blocks being translated are a note's, which holds no note references.
    in_note: bool,
    /// Whether the blocks being translated are a text box's, which holds no note
    /// references.
    in_text_box: bool,
    /// How many notes the IR has.
    notes_added: usize,
    /// The IR image of each image of the package shown so far, by its place among the
    /// document's images.
    images: HashMap<u32, ir::ImageId>,
    /// The empty image of pictures whose image the package does not have.
    missing_image: Option<ir::ImageId>,
    /// What has been reported once for the document, a bit per [`Once`].
    reported: u64,
    /// The last paragraph translated, while its mark is deleted as a tracked change and
    /// that has not been listed yet: listed once a block follows it.
    deleted_mark: Option<PendingMark>,
    /// Whether the blocks translated last end with a paragraph whose mark is deleted as a
    /// tracked change: in a cell, Word marks so the last paragraph of every cell of a row
    /// it deletes or moves away.
    ends_deleted: bool,
    /// The bookmark start Word keeps of each name: the last (MS-OI29500 §17.13.6.2(c)),
    /// by where it was read.
    last_bookmarks: HashMap<&'a str, Span>,
    /// The marks that form fields begin with inside another field.
    nested_forms: HashSet<Span>,
    /// The names of the bookmarks met among blocks, between rows or between cells, which
    /// start at the next paragraph of their blocks, or end the last one.
    pending_bookmarks: Vec<String>,
    /// Whether the body being translated is the document's last.
    last_body: bool,
    /// The target of each link met, by what makes its address: none for a link left out.
    link_keys: HashMap<links::LinkKey<'a>, Option<Arc<ir::LinkTarget>>>,
    /// The distinct targets made: every link to one address shares its target.
    link_targets: HashSet<Arc<ir::LinkTarget>>,
    /// The bytes of the targets in [`link_targets`](Self::link_targets), at most
    /// [`MAX_LINK_BYTES`].
    link_bytes: usize,
    /// The width of the text the blocks being translated stand in: a column of their
    /// section's, a table cell's inside its margins, or a text box's inside its insets.
    /// That of a cell is its columns' in the table's grid, which Word may widen or narrow
    /// as it fits the table.
    text_width: Pt,
    /// The width of the text column or the text box the blocks being translated stand in:
    /// [`text_width`](Self::text_width), but in a table cell that of the text its table
    /// stands in, however deep the table is nested.
    column_width: Pt,
    /// The width of the text of the section being translated: [`text_width`](Self::text_width)
    /// in its body, and that of its notes, wherever their references are.
    section_width: Pt,
    /// The width of the lines of the paragraph being translated: [`text_width`](Self::text_width)
    /// less its indents at the start and the end.
    paragraph_width: Pt,
    /// The width of a horizontal rule that fills the text of the paragraph being
    /// translated: [`column_width`](Self::column_width) less the same indents.
    rule_width: Pt,
}

/// The most bytes of distinct link targets the translation makes: one target in the
/// relationships with another anchor in each of its links makes a target for each.
const MAX_LINK_BYTES: usize = 32 << 20;

/// A paragraph whose mark is deleted as a tracked change, until a block follows it. Its
/// place is built only when it is listed: most such paragraphs end a cell, and the path
/// to one in nested tables is long.
enum PendingMark {
    /// At this index among the blocks being translated.
    At(usize),
    /// The last paragraph of a section's body, at this place, carried into the next.
    Carried(Location),
}

/// How much had been listed at a point of the translation.
#[derive(PartialEq, Eq)]
struct Listed {
    entries: usize,
    omitted: usize,
    reported: u64,
}

/// The entry of a paragraph mark deleted as a tracked change.
const DELETED_MARK: &str = "a paragraph mark deleted or moved away as a tracked change (w:del or w:moveFrom) is kept, so the paragraph is not joined to the next as in Word's PDF of the document without markup, here and wherever else the document has one";

/// What the translation reports once per document, at the first place it meets it: a
/// feature that a document may use on every line, in every row or picture, or in every
/// section (a mail merge writes a section per letter), so that the report's 1,000
/// entries are not spent on one feature.
#[derive(Clone, Copy, Debug)]
#[repr(u64)]
enum Once {
    Emboss = 1,
    Imprint = 1 << 1,
    Outline = 1 << 2,
    Shadow = 1 << 3,
    EmphasisMark = 1 << 4,
    RunBorder = 1 << 5,
    RightToLeft = 1 << 6,
    Frame = 1 << 7,
    DropCap = 1 << 8,
    PageBorders = 1 << 9,
    LineNumbers = 1 << 10,
    DocumentGrid = 1 << 11,
    TextDirection = 1 << 12,
    DeletedMark = 1 << 13,
    DeletedRow = 1 << 14,
    PictureOutline = 1 << 15,
    PictureColor = 1 << 16,
    PictureEffects = 1 << 17,
    PictureShape = 1 << 18,
    DeletedCell = 1 << 19,
    Glow = 1 << 20,
    TextShadow = 1 << 21,
    Reflection = 1 << 22,
    TextOutline = 1 << 23,
    TextFill = 1 << 24,
    Text3d = 1 << 25,
    NumberForm = 1 << 26,
    NumberSpacing = 1 << 27,
    StylisticSets = 1 << 28,
    VmlPictureOutline = 1 << 29,
    VmlPictureColor = 1 << 30,
    VmlPictureText = 1 << 31,
    VmlPictureShadow = 1 << 32,
    VmlPictureBorder = 1 << 33,
    RaisedObject = 1 << 34,
    TextBoxLinked = 1 << 35,
    TextBoxRotated = 1 << 36,
    TextBoxVertical = 1 << 37,
    TextBoxWordArt = 1 << 38,
    TextBoxColumns = 1 << 39,
    TextBoxShape = 1 << 40,
    TextBoxEffects = 1 << 41,
    TextBoxClip = 1 << 42,
    TextBoxInsets = 1 << 43,
    TextBoxFill = 1 << 44,
    TextBoxPictureFill = 1 << 45,
    TextBoxLineColor = 1 << 46,
    TextBoxDash = 1 << 47,
    TextBoxTransparency = 1 << 48,
    TextBoxLineInside = 1 << 49,
    WrapLeftOut = 1 << 50,
    LinkBytes = 1 << 51,
    LongLinkField = 1 << 52,
    LineTurned = 1 << 53,
    LineArrowheads = 1 << 54,
    LineTransparency = 1 << 55,
    LineColor = 1 << 56,
    LineCompound = 1 << 57,
    LineDash = 1 << 58,
    RuleFill = 1 << 59,
    ColumnOrder = 1 << 60,
    FormCheckBox = 1 << 61,
}

impl<'a> Translator<'a> {
    fn new(document: &'a Document) -> Self {
        Self {
            document,
            formats: document.formats(),
            ir: ir::Document::default(),
            run_styles: style::RunStyles::default(),
            paragraph_props: paragraph::SharedProps::default(),
            line_unit: Some(Pt(12.0)),
            char_pitch: None,
            lists: list::Lists::default(),
            style_keys: HashMap::new(),
            left_out: Vec::new(),
            omitted: 0,
            path: Vec::new(),
            table_depth: 0,
            open_type_features: open_type_features(document),
            header_footers: HashMap::new(),
            copied: 0,
            notes: HashMap::new(),
            in_note: false,
            in_text_box: false,
            notes_added: 0,
            images: HashMap::new(),
            missing_image: None,
            reported: 0,
            deleted_mark: None,
            ends_deleted: false,
            last_bookmarks: last_bookmarks(document),
            nested_forms: nested_form_fields(document),
            pending_bookmarks: Vec::new(),
            last_body: false,
            link_keys: HashMap::new(),
            text_width: Pt(0.0),
            column_width: Pt(0.0),
            section_width: Pt(0.0),
            paragraph_width: Pt(0.0),
            rule_width: Pt(0.0),
            link_targets: HashSet::new(),
            link_bytes: 0,
        }
    }

    /// Makes `width` that of the text column or text box the next blocks stand in, and
    /// gives the widths it replaces, `text_width` and `column_width`.
    fn enter_column(&mut self, width: Pt) -> (Pt, Pt) {
        let outer = (self.text_width, self.column_width);
        (self.text_width, self.column_width) = (width, width);
        outer
    }

    fn translate(mut self) -> Translation {
        let settings = section::settings(&mut self);
        self.ir = ir::Document::new(settings);
        for font in self.document.fonts() {
            self.ir.add_font(style::font_description(font));
        }
        let count = self.document.sections().count();
        for (index, model) in self.document.sections().enumerate() {
            self.path
                .extend([Step::Field("sections"), Step::Index(index)]);
            self.last_body = index + 1 == count;
            let section = section::section(&mut self, model);
            self.ir.add_section(section);
            self.path.truncate(self.path.len().saturating_sub(2));
        }
        self.note_separators();
        if self.omitted > 0 {
            let omitted = self.omitted;
            self.left_out.push(ReportEntry::new(
                ReportKind::FeatureUnsupported,
                Location::document(),
                format!("{omitted} more entries are not listed"),
            ));
        }
        #[cfg(test)]
        work(|work| work.cell_reads += self.formats.work().cells);
        Translation {
            document: self.ir,
            left_out: self.left_out,
        }
    }

    /// The blocks of a story or a cell, through content controls, which the IR does not
    /// have.
    fn blocks(&mut self, blocks: impl Iterator<Item = Block<'a>> + 'a) -> Vec<ir::Block> {
        self.blocks_in(Some("blocks"), blocks, false)
    }

    /// The blocks of a section's body: as [`Translator::blocks`], but continuing the
    /// bodies before it, since Word joins a paragraph whose mark is deleted at the end of
    /// one to the next, removing the section break.
    fn body_blocks(&mut self, blocks: impl Iterator<Item = Block<'a>> + 'a) -> Vec<ir::Block> {
        self.blocks_in(Some("blocks"), blocks, true)
    }

    /// A paragraph as a block, and whether its mark is deleted as a tracked change;
    /// translated here, so that its temporaries take no room in the frame of
    /// [`Translator::blocks_in`], which nested tables repeat (#187).
    #[inline(never)]
    fn paragraph_block(&mut self, paragraph: crate::model::Paragraph<'a>) -> (ir::Block, bool) {
        let (paragraph, deleted) = paragraph::paragraph(self, paragraph);
        (paragraph.into(), deleted)
    }

    /// Blocks held in the field `field` of what is being translated, or, with none, in
    /// the list of blocks the current place names (a header, a note separator): the
    /// place of each is written as the layout's report writes it. A paragraph whose mark
    /// is deleted is listed once a paragraph or a table follows it in these blocks, or,
    /// when they `continues` the blocks before them (a section's body), in the next ones:
    /// the last paragraph of a cell or a story has nothing after it to be joined to.
    fn blocks_in(
        &mut self,
        field: Option<&'static str>,
        blocks: impl Iterator<Item = Block<'a>> + 'a,
        continues: bool,
    ) -> Vec<ir::Block> {
        // These blocks may be translated inside a paragraph (a note) or between bodies
        // (a header): what the blocks around them left pending waits for them to end. So
        // do the bookmarks a body left for its next paragraph while a story is translated;
        // a cell takes those left before it, between rows or cells.
        let outer = if continues {
            None
        } else {
            self.deleted_mark.take()
        };
        let outer_bookmarks = if field.is_none() {
            std::mem::take(&mut self.pending_bookmarks)
        } else {
            Vec::new()
        };
        let mut out = Vec::new();
        let mut ends_deleted = false;
        // A paragraph hidden whole, held out of `out` until a block follows it, and whether
        // its mark is deleted.
        let mut held: Option<(ir::Block, bool)> = None;
        let steps = if field.is_some() { 2 } else { 1 };
        // Content controls nest: walked with a stack of their blocks, never recursively.
        let mut pending: Vec<BlockStream<'a>> = vec![stream(blocks)];
        while let Some(top) = pending.last_mut() {
            let Some(block) = top.next() else {
                pending.pop();
                continue;
            };
            if let Some(field) = field {
                self.path.push(Step::Field(field));
            }
            self.path.push(Step::Index(out.len()));
            match block {
                Block::Paragraph(paragraph) => {
                    held = None;
                    self.joined();
                    let listed = self.listed();
                    let (block, deleted) = self.paragraph_block(paragraph);
                    ends_deleted = deleted;
                    // Left out, it is joined to nothing, whatever its mark. One that
                    // listed what it leaves out is kept with its entries: what it holds
                    // has no inline that shows whether Word hides it.
                    if self.listed() == listed && self.hidden_whole(&block) {
                        held = Some((block, deleted));
                    } else {
                        if deleted && !self.reported(Once::DeletedMark) {
                            self.deleted_mark = Some(PendingMark::At(out.len()));
                        }
                        out.push(block);
                    }
                }
                Block::ContentControl(control) => pending.push(stream(control.blocks())),
                Block::Table(table) => {
                    held = None;
                    self.joined();
                    ends_deleted = false;
                    // Word joins the tables that follow with nothing between them into one
                    // (#701), but not a table that floats: its re-saved copies of
                    // business/form-gsa-reseller-form.docx and form-gsa-pacs-series-form.docx
                    // keep a table and the floating table after it apart. A floating table
                    // is kept apart from the table after it too, which no reference shows
                    // yet.
                    let mut run = vec![table];
                    if matches!(top.peek(), Some(Block::Table(_))) && !self.table_floats(table) {
                        while let Some(&Block::Table(next)) = top.peek() {
                            if self.table_floats(next) {
                                break;
                            }
                            top.next();
                            run.push(next);
                        }
                    }
                    if let Some(table) = self.tables(&run) {
                        out.push(table.into());
                    }
                }
                // A bookmark among blocks starts at the next paragraph.
                Block::BookmarkStart(start) => self.bookmark_before(start),
                Block::BookmarkEnd(_) => {}
                Block::Other(other) => {
                    if !is_marker(other.local_name()) {
                        let name = other.local_name().to_owned();
                        self.leave_out(ReportKind::FeatureUnsupported, || {
                            format!("a block-level w:{name} is left out")
                        });
                    }
                }
            }
            self.path.truncate(self.path.len().saturating_sub(steps));
        }
        // The last block of these blocks is kept, hidden or not: a cell, a note or a story
        // ends with a paragraph.
        if let Some((block, deleted)) = held {
            if deleted && !self.reported(Once::DeletedMark) {
                self.deleted_mark = Some(PendingMark::At(out.len()));
            }
            out.push(block);
        }
        if continues {
            if let Some(PendingMark::At(index)) = self.deleted_mark {
                let at = self.location_at(self.path.len(), field, index);
                self.deleted_mark = Some(PendingMark::Carried(at));
            }
        } else {
            self.deleted_mark = outer;
        }
        if !continues || self.last_body {
            self.end_bookmarks(&mut out);
        }
        if !continues {
            // What has no paragraph here to end, in a story, a cell, a text box or a note,
            // is dropped, not passed on to another story or cell.
            self.pending_bookmarks.clear();
        }
        if field.is_none() {
            self.pending_bookmarks = outer_bookmarks;
        }
        self.ends_deleted = ends_deleted;
        out
    }

    /// Ends the last paragraph of `blocks` with the bookmarks met after it, which no
    /// paragraph of theirs follows: where Word puts what marks the end of a story or a
    /// cell. With no paragraph there, they stay pending.
    fn end_bookmarks(&mut self, blocks: &mut Vec<ir::Block>) {
        if self.pending_bookmarks.is_empty() {
            return;
        }
        let Some(at) = blocks
            .iter()
            .rposition(|block| matches!(block, ir::Block::Paragraph(_)))
        else {
            return;
        };
        if let ir::Block::Paragraph(paragraph) = blocks.remove(at) {
            let mut inlines = paragraph.inlines().to_vec();
            inlines.extend(self.pending_bookmarks.drain(..).map(ir::Inline::bookmark));
            blocks.insert(at, paragraph.with_inlines(inlines).into());
        }
    }

    /// Whether `block` is a paragraph hidden whole: its mark hidden (`w:vanish`), and all it
    /// holds hidden too, which Word lays out with no room at all. Word's reference of
    /// `word-rules/E-hidden-pictures.docx`, case 06, puts the line after such a paragraph
    /// right below the line before it (#666). A list item is kept: whether Word counts it
    /// in its list is not known. So is a paragraph that holds what has no run style, a
    /// bookmark, a link or an object, which may show or be linked to.
    fn hidden_whole(&self, block: &ir::Block) -> bool {
        let ir::Block::Paragraph(paragraph) = block else {
            return false;
        };
        let hidden =
            |style: ir::RunStyleId| self.ir.run_style(style).is_some_and(ir::RunStyle::hidden);
        // Text and what stands in a line of text, hidden: a field's result holds these too,
        // and fields nested in it keep the paragraph.
        let text = |inline: &ir::Inline| match inline {
            ir::Inline::Text { style, .. }
            | ir::Inline::Tab { style, .. }
            | ir::Inline::PositionTab { style, .. }
            | ir::Inline::Break { style, .. }
            | ir::Inline::Symbol { style, .. }
            | ir::Inline::SoftHyphen { style, .. }
            | ir::Inline::NoBreakHyphen { style, .. } => hidden(*style),
            _ => false,
        };
        hidden(paragraph.mark())
            && paragraph.list().is_none()
            && paragraph.inlines().iter().all(|inline| match inline {
                ir::Inline::Field(field) => {
                    hidden(field.style()) && field.result().iter().all(text)
                }
                inline => text(inline),
            })
    }

    /// What has been listed so far.
    fn listed(&self) -> Listed {
        Listed {
            entries: self.left_out.len(),
            omitted: self.omitted,
            reported: self.reported,
        }
    }

    /// Lists the paragraph whose deleted mark was pending, now that a block follows it,
    /// at the place of the block in [`Translator::blocks_in`].
    fn joined(&mut self) {
        let at = match self.deleted_mark.take() {
            None => return,
            Some(PendingMark::Carried(at)) => at,
            // Its index in place of the index of the block that follows it.
            Some(PendingMark::At(index)) => {
                self.location_at(self.path.len().saturating_sub(1), None, index)
            }
        };
        self.report_once_at(Once::DeletedMark, at, DELETED_MARK);
    }

    /// The key of a paragraph's style, for contextual spacing: one per style, by its
    /// place among the styles, so that a paragraph without `w:pStyle` has the key of
    /// the default paragraph style it takes, and no style id is hashed per paragraph.
    /// Without a paragraph style at all, the key 0, which no style has.
    fn style_key(&mut self, paragraph: crate::model::Paragraph<'a>) -> ir::StyleKey {
        let Some(style) = self.formats.paragraph_style_index(paragraph) else {
            return ir::StyleKey::default();
        };
        if let Some(&key) = self.style_keys.get(&style) {
            return key;
        }
        let number = u32::try_from(self.style_keys.len() + 1).unwrap_or(u32::MAX);
        let key = ir::StyleKey::new(number);
        self.style_keys.insert(style, key);
        key
    }

    /// Lists something left out at the current place.
    fn leave_out(&mut self, kind: ReportKind, message: impl FnOnce() -> String) {
        if self.room() {
            self.left_out
                .push(ReportEntry::new(kind, self.location(), message()));
        }
    }

    /// Whether the list has room for another entry, counting the entry as not listed
    /// when it has none. One place is kept for the entry that counts those not listed.
    fn room(&mut self) -> bool {
        let room = self.left_out.len() < MAX_LEFT_OUT - 1;
        if !room {
            self.omitted += 1;
        }
        room
    }

    /// Lists `message` the first time the document meets `once`, at that place.
    fn report_once(&mut self, once: Once, message: &'static str) {
        if !self.reported(once) {
            let at = self.location();
            self.report_once_at(once, at, message);
        }
    }

    /// Whether `once` has been listed.
    fn reported(&self, once: Once) -> bool {
        self.reported & once as u64 != 0
    }

    /// Lists `message` at the place `at`, unless `once` has been listed.
    fn report_once_at(&mut self, once: Once, at: Location, message: &'static str) {
        if !self.reported(once) {
            self.reported |= once as u64;
            if self.room() {
                self.left_out.push(ReportEntry::new(
                    ReportKind::FeatureUnsupported,
                    at,
                    String::from(message),
                ));
            }
        }
    }

    /// The current place in the IR.
    fn location(&self) -> Location {
        self.location_at(self.path.len(), None, None)
    }

    /// The place of the first `keep` steps of the current one, then the field `field`,
    /// then the item at `index`.
    fn location_at(
        &self,
        keep: usize,
        field: Option<&'static str>,
        index: impl Into<Option<usize>>,
    ) -> Location {
        let steps = self.path.get(..keep).unwrap_or(&self.path);
        let location = steps
            .iter()
            .fold(Location::document(), |location, step| match *step {
                Step::Field(name) => location.field(name),
                Step::Index(index) => location.index(index),
            });
        let location = match field {
            Some(name) => location.field(name),
            None => location,
        };
        match index.into() {
            Some(index) => location.index(index),
            None => location,
        }
    }
}

/// The bookmark start Word keeps of each name: the last of every story, read in the order
/// the reader reads them (MS-OI29500 §17.13.6.2(c)). Starts without a name are none.
fn last_bookmarks(document: &Document) -> HashMap<&str, Span> {
    let mut last = HashMap::new();
    for start in document.bookmark_starts() {
        if let Some(name) = start.name().filter(|name| !name.is_empty()) {
            last.insert(name, start.span());
        }
    }
    last
}

/// Blocks being walked, the next one looked at before it is taken.
type BlockStream<'a> = std::iter::Peekable<Box<dyn Iterator<Item = Block<'a>> + 'a>>;

/// `blocks` as a [`BlockStream`].
fn stream<'a>(blocks: impl Iterator<Item = Block<'a>> + 'a) -> BlockStream<'a> {
    let blocks: Box<dyn Iterator<Item = Block<'a>> + 'a> = Box::new(blocks);
    blocks.peekable()
}

/// Whether an element kept without being understood only marks a place, such as a
/// bookmark, and so needs no layout.
fn is_marker(local_name: &str) -> bool {
    matches!(
        local_name,
        "bookmarkStart"
            | "bookmarkEnd"
            | "commentRangeStart"
            | "commentRangeEnd"
            | "moveFromRangeStart"
            | "moveFromRangeEnd"
            | "moveToRangeStart"
            | "moveToRangeEnd"
            | "permStart"
            | "permEnd"
            | "proofErr"
            | "customXmlInsRangeStart"
            | "customXmlInsRangeEnd"
            | "customXmlDelRangeStart"
            | "customXmlDelRangeEnd"
            | "customXmlMoveFromRangeStart"
            | "customXmlMoveFromRangeEnd"
            | "customXmlMoveToRangeStart"
            | "customXmlMoveToRangeEnd"
    )
}
