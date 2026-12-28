//! Resolving the formatting in effect (ECMA-376 Part 1, §17.7.2): the document defaults,
//! in a cell what the table's style gives, the paragraph's style, its list level, the
//! run's character style and direct formatting, combined as Word combines them (the list
//! level over the paragraph style, but for the indents of a style that names the list
//! itself, see `combination`).

mod character;
mod paragraph;
mod table;

pub(crate) use character::theme_color;
pub(crate) use paragraph::list_level;

use officewright_core::Pt;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::format::{CharacterFormat, ParagraphFormat};
use super::properties::ThemeFont;
use super::styles::StyleKind;
use super::views::{Paragraph, Run};
use super::{Document, Kind, Node};

use character::{CharacterLevel, Resolving};
use paragraph::ParagraphLevel;

/// Styles whose child elements Word ignores, `w:basedOn`, `w:pPr` and `w:rPr` among
/// them (MS-OI29500 §17.7.4.17(a)).
const IGNORED_STYLES: [&str; 3] = ["NoList", "DefaultParagraphFont", "TableNormal"];

/// Resolves the formatting in effect of paragraphs, runs, paragraph marks and list
/// labels, keeping what it has worked out about styles for the next ones: use one for a
/// whole document. It borrows the document; threads that format at the same time each
/// use their own.
#[derive(Debug)]
pub struct Formats<'a> {
    document: &'a Document,
    /// What each style gives to runs together with the styles it is based on.
    characters: StyleLevels<CharacterLevel>,
    /// What each paragraph style gives to paragraphs together with the styles it is
    /// based on.
    paragraphs: StyleLevels<ParagraphLevel>,
    character_defaults: Option<Arc<CharacterLevel>>,
    paragraph_defaults: Option<Arc<ParagraphLevel>>,
    /// The typeface each theme font stands for, once looked up.
    theme_fonts: HashMap<ThemeFont, Option<Arc<str>>>,
    /// Word's font when nothing gives one, shared by every run that has it.
    default_font: Arc<str>,
    /// The index of the default paragraph style, once looked up.
    default_paragraph_style: Option<Option<usize>>,
    /// The definition each list instance named so far uses.
    instances: HashMap<i64, Option<Arc<paragraph::InstanceDefinition>>>,
    /// The definition each definition an instance names leads to through
    /// `w:numStyleLink`.
    links: HashMap<i64, Option<i64>>,
    /// The list instance each numbering style named by a link so far names.
    numbering_styles: HashMap<usize, Option<i64>>,
    /// The parsed levels of each list definition used so far, which its instances
    /// share.
    definitions: HashMap<i64, Arc<paragraph::DefinitionLevels>>,
    /// What each level of a definition that paragraphs use gives to them and to their
    /// labels.
    level_layers: HashMap<(i64, usize), paragraph::LevelGives>,
    /// Each list instance's levels that paragraphs use, with the instance's overrides,
    /// and the numbers they start from.
    instance_levels: HashMap<(i64, usize), paragraph::InstanceLevel>,
    /// What each table style gives with the styles it is based on.
    table_styles: StyleLevels<table::TableStyleLevel>,
    /// What is worked out once per table, by the table's node.
    tables: HashMap<u32, Arc<table::TableContext>>,
    /// Where the rows of each table are among those its conditional formats count, by the
    /// table's node.
    counted_rows: HashMap<u32, table::CountedRows>,
    /// The table each row and cell of a table worked out so far belongs to.
    table_of: HashMap<u32, u32>,
    /// The index of the default table style, once looked up.
    default_table_style: Option<Option<usize>>,
    /// The defaults and a paragraph style with a list level laid over them, by the
    /// style and whether it names the list, where the level comes from and the table layer
    /// below the style, if any; at most [`MAX_COMBINATIONS`] at a time.
    combinations: HashMap<paragraph::CombinationKey, Arc<ParagraphLevel>>,
    /// What table styles give the paragraphs and runs of cells, by the table style and
    /// the set of conditions of the cells.
    table_texts: HashMap<(usize, u16), Arc<table::TableText>>,
    /// The id the last table text got.
    next_table_text: u64,
    /// Over each table text, by its id: the paragraph defaults with it laid over them.
    cell_paragraphs: HashMap<u64, Arc<ParagraphLevel>>,
    /// What each paragraph style gives with the styles it is based on, before anything
    /// lies below it: its cleared tab stops kept, to clear those of the table text a
    /// cell's paragraph lies on. Worked out once per style, whatever the number of table
    /// texts.
    paragraph_chains: StyleLevels<ParagraphLevel>,
    /// A paragraph style's chain laid over a table text, by the table text's id and the
    /// style, a left justification it takes from the default paragraph style given way
    /// where it does; at most [`MAX_CELL_LEVELS`] at a time.
    cell_levels: HashMap<(u64, usize), Arc<ParagraphLevel>>,
    /// The sizes, and whether the left justification, that the default paragraph style
    /// gives give way to a table style's ([MS-DOCX] 2.3.1
    /// `overrideTableStyleFontSizeAndJustification`), once worked out.
    table_style_wins: Option<TableStyleWins>,
    /// Whether each paragraph style takes each value that may give way to a table
    /// style's from the default paragraph style, by the style and the value, once worked
    /// out (`Formats::takes_from_default_style`): at most three for each of the
    /// [`MAX_STYLES`] styles.
    from_default_style: HashMap<(usize, GivingWay), bool>,
    /// How much work the caches saved, for tests.
    #[cfg(test)]
    work: Work,
}

/// How many paragraph style chains laid over table texts are kept at a time: each is one
/// level, so the bound keeps them small whatever the number of table texts and styles.
const MAX_CELL_LEVELS: usize = 4096;

/// How many times each kind of work was done, for tests that the caches are used.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct Work {
    /// Definitions whose link (`w:numStyleLink`) was read.
    pub(crate) links: usize,
    /// Numbering styles whose list reference was read.
    pub(crate) numbering_styles: usize,
    /// Definitions whose levels were parsed.
    pub(crate) definitions: usize,
    /// Levels of definitions parsed for what they give to paragraphs and labels.
    pub(crate) level_layers: usize,
    /// Levels of instances replaced by an override's level.
    pub(crate) replacements: usize,
    /// A style's level and a list level laid over each other.
    pub(crate) combinations: usize,
    /// Tables whose rows and cells were worked out.
    pub(crate) tables: usize,
    /// Rows counted to place each table's among those of the tables it is joined with.
    pub(crate) counted_rows: usize,
    /// Cells whose properties in effect were worked out.
    pub(crate) cells: usize,
    /// What a table style gives paragraphs and runs worked out for a set of conditions.
    pub(crate) table_texts: usize,
    /// What a paragraph style writes itself read for the style chains in cells.
    pub(crate) cell_style_reads: usize,
    /// Paragraph style chains laid over a table text.
    pub(crate) cell_levels: usize,
    /// Styles walked to tell whether they take a value from the default paragraph style.
    pub(crate) default_style_steps: usize,
}

impl<'a> Formats<'a> {
    pub(super) fn new(document: &'a Document) -> Self {
        Self {
            document,
            characters: StyleLevels::default(),
            paragraphs: StyleLevels::default(),
            character_defaults: None,
            paragraph_defaults: None,
            theme_fonts: HashMap::new(),
            default_font: Arc::from(character::DEFAULT_FONT),
            default_paragraph_style: None,
            instances: HashMap::new(),
            links: HashMap::new(),
            numbering_styles: HashMap::new(),
            definitions: HashMap::new(),
            level_layers: HashMap::new(),
            instance_levels: HashMap::new(),
            combinations: HashMap::new(),
            table_texts: HashMap::new(),
            next_table_text: 0,
            cell_paragraphs: HashMap::new(),
            paragraph_chains: StyleLevels::unsettled(),
            cell_levels: HashMap::new(),
            table_style_wins: None,
            from_default_style: HashMap::new(),
            table_styles: StyleLevels::default(),
            tables: HashMap::new(),
            counted_rows: HashMap::new(),
            table_of: HashMap::new(),
            default_table_style: None,
            #[cfg(test)]
            work: Work::default(),
        }
    }

    /// The formatting of a paragraph in effect.
    pub fn paragraph(&mut self, paragraph: Paragraph<'a>) -> ParagraphFormat {
        if !std::ptr::eq(paragraph.document(), self.document) {
            // A paragraph of another document takes that document's styles.
            return Formats::new(paragraph.document()).paragraph(paragraph);
        }
        let style = self.paragraph_style(Some(paragraph.node()));
        let table = self.table_text(paragraph.node());
        self.resolve_paragraph(style, &paragraph.properties(), table.as_deref())
    }

    /// The formatting of a run in effect.
    pub fn run(&mut self, run: Run<'a>) -> CharacterFormat {
        if !std::ptr::eq(run.document(), self.document) {
            return Formats::new(run.document()).run(run);
        }
        let direct = run.properties();
        let paragraph = paragraph_of(self.document, run.node());
        let table = paragraph.and_then(|paragraph| self.table_text(paragraph));
        let style = self.paragraph_style(paragraph);
        self.resolve_run(style, &direct, table.as_deref(), Resolving::Run)
    }

    /// The formatting of a paragraph's mark in effect, which decides, among other
    /// things, the height of an empty paragraph.
    pub fn paragraph_mark(&mut self, paragraph: Paragraph<'a>) -> CharacterFormat {
        if !std::ptr::eq(paragraph.document(), self.document) {
            return Formats::new(paragraph.document()).paragraph_mark(paragraph);
        }
        let direct = paragraph.properties().mark;
        let style = self.paragraph_style(Some(paragraph.node()));
        let table = self.table_text(paragraph.node());
        self.resolve_run(style, &direct, table.as_deref(), Resolving::Run)
    }

    /// The formatting in effect of the mark of a paragraph that has the default
    /// paragraph style and no properties of its own, such as the empty paragraph the
    /// translation into the layout IR adds to a cell that does not end with one.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn default_mark(&mut self) -> CharacterFormat {
        let style = self.paragraph_style(None);
        self.resolve_run(
            style,
            &super::properties::RunProperties::default(),
            None,
            Resolving::Run,
        )
    }

    /// The formatting of a list item's label, its number or bullet, in effect: the
    /// paragraph mark's, with the run properties of the list level laid over it, whose
    /// on/off values set the value as direct formatting does. Word does not allow the
    /// level's `w:rStyle`, `w:highlight`, `w:oMath` and `w:rPrChange` there (MS-OI29500
    /// §17.9.24(a)); a file that has them is read, and they are dropped, but for the
    /// highlight, which Word keeps and draws behind the label
    /// (word-rules/E-list-label-rstyle.docx, case 02, #308). None when the paragraph is
    /// not a list item.
    ///
    /// Word's renders of word-rules/E-list-label-format.docx and E-list-label-rstyle.docx
    /// (#299) show this, as [MS-DOC] ("Determining List Formatting of a Paragraph", part
    /// 3) lays it out: the level's values set over the mark's, an override's level in
    /// place of the definition's, and the level's linked paragraph style, which [MS-DOC]
    /// applies too, not reaching the label. Word takes the mark's formatting into the label
    /// but for its underline, whether the mark, its character style or the paragraph style
    /// gives it (E-list-label-format.docx, case 05, #330; E-list-label-mark-style.docx,
    /// cases 07 to 09), and for a highlight the mark itself does not have
    /// (E-list-label-mark-highlight.docx, #816); and so does this. No render shows an
    /// underline of a table style or the document defaults, nor a highlight of these or of
    /// the paragraph style: they are left out alike. The underline and the highlight of the
    /// level stay.
    ///
    /// What a level gives to labels is read once per level, however many paragraphs
    /// use it.
    pub fn list_label(&mut self, paragraph: Paragraph<'a>) -> Option<CharacterFormat> {
        if !std::ptr::eq(paragraph.document(), self.document) {
            return Formats::new(paragraph.document()).list_label(paragraph);
        }
        let properties = paragraph.properties();
        let style = self.paragraph_style(Some(paragraph.node()));
        let label = self.label_level(style, &properties)?;
        let table = self.table_text(paragraph.node());
        Some(self.resolve_run(
            style,
            &properties.mark,
            table.as_deref(),
            Resolving::Label(label.as_deref()),
        ))
    }

    /// The place among the styles of a paragraph's style: its own, else the default
    /// paragraph style; none for a paragraph of another document. For the translation
    /// into the layout IR, which keys contextual spacing by it.
    // reason: only the translation into the layout IR asks for it.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn paragraph_style_index(&mut self, paragraph: Paragraph<'a>) -> Option<usize> {
        if !std::ptr::eq(paragraph.document(), self.document) {
            return None;
        }
        self.paragraph_style(Some(paragraph.node()))
    }

    /// How many times a style's own properties were read, for tests of the work done.
    #[cfg(test)]
    pub(crate) fn style_reads(&self) -> usize {
        self.characters.reads + self.paragraphs.reads
    }

    /// How much other work was done, for tests that the caches are used.
    #[cfg(test)]
    pub(crate) fn work(&self) -> &Work {
        &self.work
    }

    /// How many table texts, paragraph defaults laid under styles in cells, style chains
    /// and those chains laid over table texts are kept, for tests of the bounds.
    #[cfg(test)]
    pub(crate) fn kept_table_texts(&self) -> (usize, usize, usize, usize) {
        (
            self.table_texts.len(),
            self.cell_paragraphs.len(),
            self.paragraph_chains.levels.len(),
            self.cell_levels.len(),
        )
    }

    /// How many combinations of a style and a list level are kept, for tests of the
    /// bound.
    #[cfg(test)]
    pub(crate) fn kept_combinations(&self) -> usize {
        self.combinations.len()
    }

    /// The index of the paragraph style of the paragraph `node`: the one worked out when
    /// the document was read (see [`assign_paragraph_styles`]), else the default
    /// paragraph style (the last, as
    /// [`Styles::default_style`](super::Styles::default_style) gives it).
    fn paragraph_style(&mut self, node: Option<&'a Node>) -> Option<usize> {
        let written = node.and_then(|node| match node.kind {
            Kind::Paragraph { style } => style,
            _ => None,
        });
        let document = self.document;
        written
            .and_then(|index| usize::try_from(index).ok())
            .or_else(|| {
                *self
                    .default_paragraph_style
                    .get_or_insert_with(|| default_paragraph_style(document))
            })
    }
}

/// The default paragraph style: the last paragraph style marked default.
fn default_paragraph_style(document: &Document) -> Option<usize> {
    document
        .styles
        .styles
        .iter()
        .take(MAX_STYLES)
        .rposition(|style| style.kind == StyleKind::Paragraph && style.is_default)
}

/// Whether the style at `index` is the default paragraph style, whose values equal to
/// the document defaults' Word does not keep as its own: it drops them from the copy it
/// saves, and draws the cells of word-rules/E-table-style-size-*.docx as if the style did
/// not give them, in the table style's size and justification whatever the setting
/// `overrideTableStyleFontSizeAndJustification` says (Normal's `w:sz` equal to the
/// defaults' and its `w:jc left`, #297). Defaults without run properties stand for
/// Word's own, so Normal's 11 pt equals them (word-rules/E-table-style-no-defaults.docx,
/// #698). Outside tables nothing changes: the defaults give the same value.
fn drops_values_equal_to_defaults(document: &Document, index: usize) -> bool {
    document
        .styles
        .styles
        .get(index)
        .is_some_and(|style| style.kind == StyleKind::Paragraph && style.is_default)
        && default_paragraph_style(document) == Some(index)
}

/// Works out once, after the styles are read, the paragraph style of every paragraph
/// whose `w:pStyle` names one the resolver uses, so that a run's formatting never reads
/// its paragraph's `w:pPr`; a paragraph's own formatting and its mark's read only the
/// properties of that paragraph. The `w:pStyle` is read as
/// [`Paragraph::properties`] reads it: through `mc:AlternateContent`, the last of several
/// winning. Each paragraph's own `w:pPr` is walked once, so the work grows with the size
/// of the document.
pub(crate) fn assign_paragraph_styles(document: &mut Document) {
    for index in 0..document.nodes.len() {
        let Some(node) = document.nodes.get(index) else {
            continue;
        };
        if !matches!(node.kind, Kind::Paragraph { .. }) {
            continue;
        }
        let names = &document.names;
        let style = node
            .properties
            .iter()
            .map(|&span| document.element(span))
            .find(|element| element.is(&names.w, "pPr"))
            .and_then(|p_pr| {
                p_pr.children_through_alternates(names.mc)
                    .filter(|child| child.is(&names.w, "pStyle"))
                    .last()
            })
            .and_then(|p_style| p_style.attribute(&names.w, "val"))
            .and_then(|id| style_index(document, id, StyleKind::Paragraph))
            .and_then(|index| u32::try_from(index).ok());
        if let Some(Node {
            kind: Kind::Paragraph { style: slot },
            ..
        }) = document.nodes.get_mut(index)
        {
            *slot = style;
        }
    }
}

/// What one level of the style hierarchy gives, for runs or for paragraphs.
trait Layer: Clone + Default {
    /// What the style at `index` writes itself; nothing for the styles whose children
    /// Word ignores.
    fn of_style(document: &Document, index: usize) -> Self;

    /// Lays `above` over this level: what it gives replaces what this one gives.
    fn overlay(&mut self, above: &Self);

    /// Drops what only a level below could use, once this level lies over the root.
    fn settle(&mut self) {}
}

/// What each style gives together with the styles it is based on, by the style's index
/// in the document's styles: one entry per style, whatever the length of the chains.
#[derive(Debug)]
struct StyleLevels<L> {
    levels: HashMap<usize, Arc<L>>,
    /// Whether each level is settled, as it is once it lies over the root; not for chains
    /// that are laid over another level later.
    settles: bool,
    /// How many times a style's own properties were read.
    #[cfg(test)]
    reads: usize,
}

impl<L> Default for StyleLevels<L> {
    fn default() -> Self {
        Self {
            levels: HashMap::new(),
            settles: true,
            #[cfg(test)]
            reads: 0,
        }
    }
}

impl<L> StyleLevels<L> {
    /// Levels that are not settled, for chains laid over another level later.
    fn unsettled() -> Self {
        Self {
            settles: false,
            ..Self::default()
        }
    }
}

impl<L: Layer> StyleLevels<L> {
    /// What the style at `index` gives together with the styles it is based on, laid
    /// over `root`, the style's own properties winning (ECMA-376 §17.7.4.3; for toggle
    /// properties the first value found up the chain, §17.7.3). The root is the same for
    /// every call on one cache.
    ///
    /// Each style is worked out once, from the style it is based on. A style on a cycle
    /// of `w:basedOn`, which Word does not allow (MS-OI29500 §17.7.4.3(a)), is taken
    /// with its own properties only, so that the result does not depend on which style
    /// of the cycle is asked for first.
    fn level(&mut self, document: &Document, index: usize, root: &L) -> Arc<L> {
        if let Some(level) = self.levels.get(&index) {
            return Arc::clone(level);
        }
        // The styles up the chain that are not worked out yet, the asked one first, up
        // to one that is, the root, or the first style met twice.
        let mut path = Vec::new();
        let mut seen = HashSet::new();
        let mut current = Some(index);
        let mut base = None;
        let mut cycle_from = None;
        while let Some(style) = current {
            if let Some(level) = self.levels.get(&style) {
                base = Some(Arc::clone(level));
                break;
            }
            if !seen.insert(style) {
                cycle_from = path.iter().position(|&other| other == style);
                break;
            }
            path.push(style);
            current = parent(document, style);
        }
        // The styles of the cycle, if any, are at the end of `path`.
        let cycle: &[usize] = cycle_from
            .and_then(|from| path.get(from..))
            .unwrap_or_default();
        for &style in cycle {
            let mut level = root.clone();
            level.overlay(&self.own(document, style));
            if self.settles {
                level.settle();
            }
            self.levels.insert(style, Arc::new(level));
        }
        let tail = path
            .get(..cycle_from.unwrap_or(path.len()))
            .unwrap_or_default();
        let mut below = base.or_else(|| {
            let first = cycle.first()?;
            self.levels.get(first).map(Arc::clone)
        });
        for &style in tail.iter().rev() {
            let mut level = below.as_deref().unwrap_or(root).clone();
            level.overlay(&self.own(document, style));
            if self.settles {
                level.settle();
            }
            let level = Arc::new(level);
            self.levels.insert(style, Arc::clone(&level));
            below = Some(level);
        }
        self.levels
            .get(&index)
            .map_or_else(Arc::default, Arc::clone)
    }

    /// What the style at `index` writes itself.
    fn own(&mut self, document: &Document, index: usize) -> L {
        #[cfg(test)]
        {
            self.reads += 1;
        }
        let ignored = document
            .styles
            .styles
            .get(index)
            .is_none_or(|style| IGNORED_STYLES.contains(&&*style.id));
        if ignored {
            L::default()
        } else {
            L::of_style(document, index)
        }
    }
}

/// How many styles the resolver uses, the first ones of the styles part: as many as
/// Word's binary format has entries for, fewer than 0x0FFE ([MS-DOC] 2.9.274
/// Stshif.cstd), some of which may be empty. MS-OI29500 §17.7.4.17(c) says that Word
/// does not open a document with more than 4,079, yet Word 2010 saved LibreOffice's test
/// document `fdo76101.docx` with 4,091. The bound keeps what the resolver keeps per style
/// small. [`Styles::default_style`](super::Styles::default_style) looks among them too.
pub(crate) const MAX_STYLES: usize = 4093;

impl Formats<'_> {
    /// Forgets the table texts and what is laid over them, when there are too many.
    fn forget_table_texts(&mut self) {
        self.table_texts.clear();
        self.cell_paragraphs.clear();
        self.cell_levels.clear();
    }

    /// Whether, in a cell, the left justification that the default paragraph style gives
    /// gives way to the table style's: when the setting
    /// `overrideTableStyleFontSizeAndJustification` ([MS-DOCX] 2.3.1) is off. So does
    /// that of a style that takes it from the default style
    /// ([`takes_from_default_style`](Self::takes_from_default_style)).
    fn table_style_wins(&mut self) -> bool {
        self.table_style_override() != TableStyleWins::Never
    }

    /// The sizes that, in a cell, the default paragraph style gives way with to the table
    /// style's, and so does a style that takes its size from the default style
    /// ([`takes_from_default_style`](Self::takes_from_default_style)): none with the
    /// setting `overrideTableStyleFontSizeAndJustification` on, which it is from
    /// compatibility mode 15 when it is not written.
    ///
    /// With the setting off, only 12 pt. Word deviates here from [MS-DOCX] 2.3.1, which
    /// lets 11 or 12 pt give way with the setting off: in mode 14, Word draws the cells of
    /// word-rules/E-table-style-size-12pt-14.docx and
    /// E-table-style-defaults-size-13-12-14.docx in the table style's 14 pt over Normal's
    /// 12 pt, and those of E-table-style-defaults-size-14.docx,
    /// E-table-style-defaults-size-10-11-14.docx, E-table-style-defaults-size-right-14.docx
    /// and E-table-style-override-off-11pt-14.docx, the last with the setting written 0,
    /// in Normal's 11 pt (#506, #595). From mode 15, with the setting written 0, Word does
    /// the same: opened as written, unsaved, in Word (Office 16.0.17932.21216, on
    /// 2026-12-14), E-table-style-override-off-11pt.docx shows its cells in Normal's 11 pt
    /// and E-table-style-override-off-12pt.docx in the table style's 14 pt, both centred
    /// (#595). Word's references of the two cannot show it (see
    /// [`table_style_override`](Self::table_style_override)).
    fn sizes_giving_way(&mut self) -> &'static [Pt] {
        match self.table_style_override() {
            TableStyleWins::Never => &[],
            TableStyleWins::Off => &[Pt(12.0)],
        }
    }

    /// Whether the paragraph style at `index` takes `value` from the default paragraph
    /// style, so that in a cell it gives way to the table style's as the default style's
    /// own does: the default style itself, and a style based on it, through any number of
    /// styles, when no style on the way changes the value. A style that gives the value it
    /// inherits changes nothing, as Word keeps a style as what it changes from its base:
    /// in mode 14, Word draws the cells of word-rules/E-table-style-based-on-normal-14.docx
    /// in the styles BasedInherit, which gives no size, and BasedOwn, which gives Normal's
    /// 12 pt again and lost it in the copy Word saved, in the table style's 14 pt, as those
    /// in Normal (#697). The reference cannot tell BasedOwn's own 12 pt from an inherited
    /// one, since Word exports it from that copy; taking it as inherited is our choice, as
    /// is the same rule for a left justification, which no render shows a style inherit
    /// from a Normal whose left is its own.
    ///
    /// Each style's answer is kept, so a chain is walked once whatever the number of
    /// cells and styles on it; the walk stops at a style met twice, and a chain on a
    /// cycle that leaves the default style out does not reach it.
    fn takes_from_default_style(&mut self, index: usize, value: GivingWay) -> bool {
        let Some(default) = self.paragraph_style(None) else {
            return false;
        };
        let document = self.document;
        // The styles up the chain not worked out yet, the asked one first; each of them
        // takes the value from the default style when the last does.
        let mut path = Vec::new();
        let mut seen = HashSet::new();
        let mut current = Some(index);
        let mut taken = false;
        while let Some(style) = current {
            if style == default {
                taken = true;
                break;
            }
            if let Some(&known) = self.from_default_style.get(&(style, value)) {
                taken = known;
                break;
            }
            if !seen.insert(style) {
                break;
            }
            path.push(style);
            #[cfg(test)]
            {
                self.work.default_style_steps += 1;
            }
            // A style that changes the value takes it from no style above it.
            current = parent(document, style).filter(|&parent| !self.changes(style, parent, value));
        }
        for style in path {
            self.from_default_style.insert((style, value), taken);
        }
        taken
    }

    /// Whether the paragraph style at `style` gives `value` another value than `parent`,
    /// the style it is based on, each with the styles it is based on.
    fn changes(&mut self, style: usize, parent: usize, value: GivingWay) -> bool {
        match value {
            GivingWay::Size => self.changes_size(style, parent, false),
            GivingWay::SizeComplexScript => self.changes_size(style, parent, true),
            GivingWay::Justification => self.changes_justification(style, parent),
        }
    }

    /// What the setting `overrideTableStyleFontSizeAndJustification` gives, once worked
    /// out: on or off. Written, it is on with an on value and off with any other; of
    /// several, the last counts. Not written, it is on from compatibility mode 15 and off
    /// below. Written without the value it requires, it counts as not written: our choice,
    /// no render shows one.
    ///
    /// Word writes this setting, like the other settings of its group
    /// (`enableOpenTypeFeatures`, `doNotFlipMirrorIndents`,
    /// `differentiateMultirowTableHeaders`), only as 1: no copy Word saved in
    /// tests/corpus/resaved writes one of them 0, and Word left written 0s of
    /// `enableOpenTypeFeatures` and `differentiateMultirowTableHeaders` out of its copies
    /// too (#344). It writes this one on when it saves a document of mode 15 that does not
    /// write it (word-rules/E-table-style-size-12pt-none.docx and the copy Word saved of
    /// it), and it left the setting written 0 out of the copies it saved of
    /// E-table-style-override-off-11pt.docx and -12pt.docx, also of mode 15: Word reads
    /// the 0 as off, not as not written (#595). Those copies, and so Word's references of
    /// the two documents, which are exported from them, read as on, so they do not show
    /// how Word lays out a setting written off from mode 15. Word itself, opening the
    /// documents as written, lays them out with the setting off (#595).
    fn table_style_override(&mut self) -> TableStyleWins {
        if let Some(wins) = self.table_style_wins {
            return wins;
        }
        let settings = &self.document.settings;
        let written = settings
            .compatibility_settings()
            .iter()
            .rev()
            .find(|setting| setting.name() == "overrideTableStyleFontSizeAndJustification")
            .and_then(|setting| setting.value());
        let on = match written {
            Some(value) => matches!(value.trim(), "1" | "true" | "on"),
            None => settings.effective_compatibility_mode() >= super::CompatibilityMode::WORD_2013,
        };
        let wins = if on {
            TableStyleWins::Never
        } else {
            TableStyleWins::Off
        };
        self.table_style_wins = Some(wins);
        wins
    }
}

/// What the default paragraph style gives way to a table style with, by the setting
/// `overrideTableStyleFontSizeAndJustification`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableStyleWins {
    /// Nothing: the setting is on.
    Never,
    /// Normal's 12 pt and left justification: the setting is off.
    Off,
}

/// A value of the default paragraph style that, in a cell, may give way to the table
/// style's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum GivingWay {
    /// The size of runs.
    Size,
    /// The size of runs of complex script.
    SizeComplexScript,
    /// The justification of paragraphs.
    Justification,
}

/// How many combinations of a paragraph style and a list level the resolver keeps at a
/// time: each is a full set of paragraph properties, and the paragraphs of a document
/// mostly use a few.
const MAX_COMBINATIONS: usize = 1024;

/// The index of the last style of `kind` with this id, when it is among the styles the
/// resolver uses.
fn style_index(document: &Document, id: &str, kind: StyleKind) -> Option<usize> {
    let index = document.styles.by_id.get(id)?.of_kind(kind)?;
    let style = document.styles.styles.get(index)?;
    (style.kind == kind && index < MAX_STYLES).then_some(index)
}

/// The style the style at `index` is based on: none when its `w:basedOn` names no style
/// of its kind (ECMA-376 §17.7.4.3) or when Word ignores the style's children.
fn parent(document: &Document, index: usize) -> Option<usize> {
    let style = document.styles.styles.get(index)?;
    if IGNORED_STYLES.contains(&&*style.id) {
        return None;
    }
    style_index(document, style.based_on.as_deref()?, style.kind)
}

/// The paragraph a node is in, through the containers between them.
fn paragraph_of<'a>(document: &'a Document, node: &'a Node) -> Option<&'a Node> {
    let mut current = node;
    for _ in 0..document.nodes.len() {
        if matches!(current.kind, Kind::Paragraph { .. }) {
            return Some(current);
        }
        current = document.node(current.parent)?;
    }
    None
}

impl Document {
    /// A colour as written, in effect: a theme colour through the colour mapping and
    /// the theme, with its tint or shade; else the value written, or automatic.
    // reason: only the translation into the layout IR asks for it outside the resolver.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) fn resolve_color(&self, color: &super::properties::Color) -> super::ColorValue {
        character::resolve_color(self, color)
    }
}

/// Sets `slot` to `value` when there is one.
fn overwrite<T>(slot: &mut Option<T>, value: Option<T>) {
    if value.is_some() {
        *slot = value;
    }
}
