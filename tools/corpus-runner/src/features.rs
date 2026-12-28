//! Which entries of the layout's report degrade a required feature, for gate row 12. The
//! required features are those the release criterion of Milestone 4 names: all of phase 1
//! of the plan and, of phase 2, footnotes and endnotes, picture cropping and rotation by
//! 90 degrees, basic text boxes and hyperlinks; but numbers in words and ordinals in
//! languages other than English and German, and borders of paragraphs in styles other than
//! single, thick and double, are not required of the first release. The rest of phase 2 and
//! what the plan leaves for later degrade with an entry and are not required; nor is what
//! phase 1 lays out otherwise on purpose and reports, such as floating tables laid out in
//! the text.
//!
//! An entry is told by its kind, `feature-unsupported`, and by words of its message. An
//! entry of that kind that no line below names is counted as degrading a required feature
//! until a line classes it, so that a new or reworded message cannot pass unseen. Every
//! message the layout and the translation into its IR wrote when these lines were made is
//! classed, but for those that name markup the translation does not know ("a block-level
//! w:… is left out", "an inline … element is left out", "an element in a run is left out")
//! and the note that more entries are not listed: text may be lost there, so they stay
//! unclassed on purpose.
//!
//! A link to a bookmark the document itself lacks leads nowhere in Word either. Its entry has
//! the words of one about a bookmark that is there and no page shows, so the run tells the two
//! apart by the document's markup ([`broken_links`]), and row 12 leaves the first out.

use std::collections::BTreeSet;

use crate::child::LayoutEntry;

/// What an entry of the layout's report does to the required features.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// It degrades the required feature of this name.
    Required(&'static str),
    /// It concerns no required feature.
    NotRequired,
    /// No line of [`MESSAGES`] names it; it counts as degrading a required feature.
    Unclassified,
}

/// Words of the messages of `feature-unsupported` entries, each with the required feature
/// it degrades, or `None` for an entry that degrades none. The first line whose words the
/// message contains classes it.
pub const MESSAGES: [(&str, Option<&str>); 161] = [
    // Paragraphs: borders and shading (phase 1).
    // Not required of the first release (decided 2026-12-28): phase 1 of the plan names single,
    // thick and double borders only. Outside documents have others: of 2,286,
    // thinThickSmallGap in 17, thickThinSmallGap in 16, dotted in 4, dashed in 1 (#1029).
    (
        "paragraph borders are not drawn yet in styles other than",
        None,
    ),
    // Required: borders in notes and beside the paragraph (w:bar).
    ("paragraph borders are not drawn", Some("paragraph borders")),
    ("a shading pattern of stripes or crosses", Some("shading")),
    // Footnotes and endnotes (phase 2, required).
    ("endnotes are not laid out", Some("notes")),
    (
        "footnotes referenced in tables nested in table cells",
        Some("notes"),
    ),
    (
        "notes that start their numbers again on each page",
        Some("notes"),
    ),
    (
        "the numbers of notes that start again on each page",
        Some("notes"),
    ),
    ("note references in headers and footers", Some("notes")),
    ("the rest of a footnote cut on a page", Some("notes")),
    (
        "a page number in a footnote that goes on to another page",
        Some("notes"),
    ),
    // Pictures: cropping and rotation (phase 2, required), PNG and JPEG anchored or inline
    // (phase 1), also in table cells.
    ("turned or mirrored", Some("pictures")),
    ("text leaves pictures turned by about", Some("pictures")),
    ("pictures cropped to nothing", Some("pictures")),
    ("pictures whose crop lies beside", Some("pictures")),
    ("pictures enlarged by their crop", Some("pictures")),
    ("the parts cut off cropped", Some("pictures")),
    ("a picture is drawn as a grey box:", Some("pictures")),
    (
        "floating objects in table cells are not drawn",
        Some("pictures"),
    ),
    // Tables (phase 1).
    // Not required of the first release (decided 2026-12-28), as other styles of paragraph
    // borders than single, thick and double.
    (
        "inset and outset borders of a table with spacing between its cells",
        None,
    ),
    (
        "rows that a vertically merged cell ties together",
        Some("tables"),
    ),
    ("the row's table property exceptions", Some("tables")),
    ("the row's own alignment", Some("tables")),
    ("the row's own cell spacing", Some("tables")),
    ("the row's hidden end mark", Some("tables")),
    ("a cell that continues a horizontal merge", Some("tables")),
    (
        "the table style's conditional formats are not applied",
        Some("tables"),
    ),
    // A limit of the layout, before the line it would match below.
    ("table header rows are not repeated past", None),
    ("table header rows are not repeated", Some("tables")),
    ("a page field in table header rows", Some("tables")),
    ("a page field in a table row cut over pages", Some("tables")),
    (
        "header rows of a table in a table cell are not repeated",
        Some("tables"),
    ),
    ("table borders are not drawn yet", Some("tables")),
    // Fields: PAGE, NUMPAGES and SECTIONPAGES (phase 1), and the formats of numbers.
    // Not required of the first release: numbers in words and ordinals in languages other than
    // English and German, in fields, lists and notes. Phase 1 of the plan names ordinals among
    // the formats of lists and no language, so for them this is an exception, decided
    // 2026-12-28; none of 2,286 outside documents has either.
    ("numbers in words and ordinals in languages", None),
    (
        "a page field in the body text shows the number",
        Some("fields"),
    ),
    (
        "a page field of a paragraph split over pages",
        Some("fields"),
    ),
    ("the number of pages changed in each of", Some("fields")),
    ("a continuation notice that does not fit", Some("notes")),
    (
        "footnotes in columns stand in the column of their reference",
        Some("notes"),
    ),
    // Basic text boxes (decision 15): their paragraphs, inside the box.
    ("a vml picture's text", Some("text boxes")),
    (
        "text taller than a text box that ends it in an ellipsis",
        Some("text boxes"),
    ),
    // Not required: what the plan leaves for later, or for after the first release.
    ("text does not wrap around floating objects", None),
    (
        "text does not wrap around the floating objects of headers",
        None,
    ),
    ("text wrapped tight or through a floating object", None),
    (
        "text above the paragraph that anchors a floating object",
        None,
    ),
    ("tables do not wrap around floating objects", None),
    (
        "the text of footnotes does not wrap around the floating objects",
        None,
    ),
    (
        "the continuation separator and notice of endnotes do not go around",
        None,
    ),
    ("floating tables that may not overlap others", None),
    ("a line beside a floating object whose room changes", None),
    ("go around a floating object it positions from a line", None),
    ("a line does not go around a floating object it holds", None),
    ("text in columns is laid out in one column", None),
    (
        "text in columns that a continuous section break joins",
        None,
    ),
    ("text in columns that endnotes follow", None),
    ("mirrored margins are not laid out", None),
    ("a gutter at the top of the page", None),
    ("a continuous section with another page size", None),
    (
        "columns that a continuous section follows are not balanced",
        None,
    ),
    (
        "text in the columns before the one that anchors a floating object",
        None,
    ),
    ("the columns of a right-to-left section", None),
    ("the document grid", None),
    ("spacing in line units on a document grid", None),
    ("vertical text", None),
    ("the body text of a section is laid out from the top", None),
    ("automatic hyphenation", None),
    ("the cell's text fitting", None),
    ("format are drawn as grey boxes", None),
    ("emf and wmf pictures", None),
    ("a drawing that shows no picture", None),
    ("a chart is left out", None),
    ("a vml drawing", None),
    ("a group of vml shapes", None),
    // Not required: lines and horizontal rules, shapes the plan leaves for later, drawn
    // without what these name.
    ("a line without a size", None),
    ("a turned line", None),
    ("a line's arrowheads", None),
    ("a line's partly transparent colour", None),
    ("a line in a gradient, a pattern", None),
    ("a line of two or three strokes", None),
    ("a line of dashes of the document's own lengths", None),
    ("a horizontal rule without a height", None),
    ("a horizontal rule's partly transparent", None),
    ("an embedded object", None),
    ("an equation is left out", None),
    ("a text box shaped other than as a rectangle", None),
    ("tables in text boxes", None),
    ("floating objects in text boxes", None),
    ("a chain of linked text boxes", None),
    ("a turned text box", None),
    ("the columns of a text box", None),
    ("wordart", None),
    ("line numbers (w:lnnumtype)", None),
    ("page borders (w:pgborders)", None),
    ("a right-to-left paragraph", None),
    ("a drop cap (w:framepr)", None),
    ("right-to-left text is laid out", None),
    ("right-to-left tables", None),
    // Not required: tracked changes are laid out as accepted (plan 1.3).
    ("as a tracked change", None),
    // Not required: effects on text and pictures the plan does not name.
    ("3-d text", None),
    ("a fill of text", None),
    ("an outline of text", None),
    ("a reflection of text", None),
    ("glowing text", None),
    ("text with a shadow effect", None),
    ("embossed text", None),
    ("engraved text", None),
    ("outlined text", None),
    ("shadowed text", None),
    ("emphasis marks", None),
    ("borders around text", None),
    ("stylistic sets", None),
    ("lining or old-style figures", None),
    ("proportional or tabular figures", None),
    ("a picture cut to a shape", None),
    (
        "a picture or an object in the line of a raised or lowered run",
        None,
    ),
    // Not required: laid out otherwise on purpose in phase 1, and reported.
    ("floating tables are laid out in the text", None),
    (
        "a text frame (w:framepr) is laid out as an ordinary paragraph",
        None,
    ),
    // Not required: details the plan does not name.
    ("a picture's ", None),
    ("a vml picture's ", None),
    ("a text box's ", None),
    ("the cell's diagonal borders", None),
    ("list numbers in a format the layout does not write", None),
    ("numbers in a format the layout does not write", None),
    ("numbers that their format cannot represent", None),
    // Markup Word itself never writes.
    ("the content of a cell merged into the cell above it", None),
    ("a picture bullet is left out", None),
    ("chapter numbers before page numbers", None),
    ("a page number (w:pgnum) inside a field", None),
    ("is laid out as justified", None),
    // Links (phase 2, required), but for those `broken_links` finds.
    (LINK_TO_BOOKMARK, Some("links")),
    // Not required: limits, and markup that is damaged or that Word does not make.
    ("bar tabs of a paragraph are drawn", None),
    ("a tab leader that would take more than", None),
    ("list labels longer than", None),
    ("pictures larger than", None),
    ("a picture's image is not in the package", None),
    ("a picture without a size", None),
    ("a text box without a size", None),
    (
        "copies of headers and footers in sections have reached their limit",
        None,
    ),
    ("a table nested more than", None),
    ("a table without rows", None),
    ("a row without cells", None),
    ("a symbol beyond u+ffff", None),
    ("a reference to ", None),
    ("a font name of more than", None),
    ("a language tag of more than", None),
    ("table rows of more than 63 cells", None),
    ("table columns wider than", None),
    ("cells past the columns of their table's grid", None),
    ("a line or table of a footnote taller than the body", None),
    ("headers and footers are left out past", None),
    ("embedded font program", None),
    ("lines thicker than", None),
    ("pages narrower or shorter than", None),
    ("has no height; the lines are single", None),
    ("a cell that does not end with a paragraph", None),
    // Not required: fonts the layout cannot use or embed, which rows 3 and 11 look at.
    ("the layout tables of", None),
    // Not required: text shaped past the layout's budget of work (#681), a guard against
    // pathological fonts and documents that no committed document reaches; the text is
    // drawn, without kerning, ligatures or mark positioning.
    ("shaping text in", None),
    ("shaping the document's text", None),
    ("is not drawn: ", None),
    ("is not installed: its symbols are drawn", None),
    // Not required: fields shown with their stored result, as phase 1 lays them out.
    ("fields other than page, numpages and sectionpages", None),
    // Not required: phase 1 names page numbers and stored results; Word draws a check box of
    // a legacy form from the field's data (#826).
    (
        "check boxes of legacy forms (formcheckbox) are not drawn",
        None,
    ),
];

/// How the layout's entry about a link to a bookmark that no page shows starts; the name
/// follows in quotes.
const LINK_TO_BOOKMARK: &str = "a link to the bookmark";

/// How much of a bookmark's name that entry quotes, as `render.rs` of the layout cuts it.
const QUOTED_NAME: usize = 64;

/// The messages of `entries` about links to bookmarks that are not among `bookmarks`, the names
/// the document has: links that are broken in the document itself. None is when its bookmarks
/// are not known. Names are compared without case, so that a link that may work counts as one;
/// `_top`, which Word writes for the top of the document, needs no bookmark.
pub fn broken_links(entries: &[LayoutEntry], bookmarks: Option<&BTreeSet<String>>) -> Vec<String> {
    let Some(bookmarks) = bookmarks else {
        return Vec::new();
    };
    let start = |name: &str| {
        let mut quoted: String = name.chars().take(QUOTED_NAME).collect();
        if quoted.len() < name.len() {
            quoted.push('…');
        }
        format!("{LINK_TO_BOOKMARK} {quoted:?},").to_lowercase()
    };
    let there: Vec<String> = bookmarks
        .iter()
        .map(String::as_str)
        .chain(["_top"])
        .map(start)
        .collect();
    entries
        .iter()
        .map(|entry| &entry.message)
        .filter(|message| {
            let message = message.to_lowercase();
            message.starts_with(LINK_TO_BOOKMARK)
                && !there.iter().any(|start| message.starts_with(start))
        })
        .cloned()
        .collect()
}

/// The class of a report entry.
pub fn classify(kind: &str, message: &str) -> Class {
    if kind != "feature-unsupported" {
        return Class::NotRequired;
    }
    let message = message.to_lowercase();
    match MESSAGES.iter().find(|(words, _)| message.contains(words)) {
        Some((_, Some(feature))) => Class::Required(feature),
        Some((_, None)) => Class::NotRequired,
        None => Class::Unclassified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The messages the layout and the translation into its IR write at the time of
    /// writing, each with its class.
    #[test]
    fn the_messages_of_today_are_classed() {
        let cases = [
            (
                "paragraph borders are not drawn yet in notes",
                Class::Required("paragraph borders"),
            ),
            (
                "paragraph borders are not drawn yet beside the paragraph (w:bar)",
                Class::Required("paragraph borders"),
            ),
            (
                "paragraph borders are not drawn yet in styles other than single, thick, double, \
                 triple and those of thin and thick lines with small gaps: such a border is \
                 drawn as a plain line of its kind",
                Class::NotRequired,
            ),
            (
                "table borders are not drawn yet as Word draws them in styles with medium or \
                 large gaps, of waves, of stroked dashes or with a relief: such a border is \
                 drawn as one line of its width",
                Class::Required("tables"),
            ),
            (
                "inset and outset borders of a table with spacing between its cells are drawn as \
                 single lines",
                Class::NotRequired,
            ),
            (
                "endnotes are not laid out yet: their texts are left out",
                Class::Required("notes"),
            ),
            (
                "check boxes of legacy forms (FORMCHECKBOX) are not drawn, here and wherever else \
                 the document has them",
                Class::NotRequired,
            ),
            (
                "notes that start their numbers again on each page but that no page lays out \
                 are numbered through their section",
                Class::Required("notes"),
            ),
            (
                "the numbers of notes that start again on each page changed in each of 3 \
                 layouts; they show those of the one before the last",
                Class::Required("notes"),
            ),
            (
                "footnotes referenced in tables nested in table cells are not laid out yet: \
                 their texts are left out",
                Class::Required("notes"),
            ),
            (
                "a page number in a footnote that goes on to another page shows the number of \
                 one page only",
                Class::Required("notes"),
            ),
            (
                "footnotes in columns stand in the column of their reference, where Word sets \
                 those of a page in one block across its foot",
                Class::Required("notes"),
            ),
            (
                "text in columns that a continuous section break joins to another section is \
                 laid out in one column",
                Class::NotRequired,
            ),
            (
                "text in columns that endnotes follow is laid out in one column, as are the \
                 endnotes",
                Class::NotRequired,
            ),
            (
                "a continuous section with another page size or other margins, or after columns, \
                 starts on a new page",
                Class::NotRequired,
            ),
            (
                "columns that a continuous section follows are not balanced: each is filled \
                 before the next",
                Class::NotRequired,
            ),
            (
                "text in the columns before the one that anchors a floating object does not \
                 wrap around it yet: it runs over or under it",
                Class::NotRequired,
            ),
            (
                "the columns of a right-to-left section (w:bidi) are laid out from left to \
                 right, here and in every other section that has them",
                Class::NotRequired,
            ),
            (
                "turned or mirrored EMF and WMF pictures are drawn upright and not mirrored",
                Class::Required("pictures"),
            ),
            (
                "text leaves pictures turned by about 90 or 270 degrees the room of their upright \
                 frame in the compatibility modes of Word 2007 and older: they may cover text",
                Class::Required("pictures"),
            ),
            (
                "pictures cropped to nothing are drawn whole",
                Class::Required("pictures"),
            ),
            (
                "pictures enlarged by their crop past what a PDF holds are drawn as grey boxes",
                Class::Required("pictures"),
            ),
            (
                "the parts cut off cropped JPEG pictures that are damaged or of a rare kind are \
                 hidden, but stay in the PDF",
                Class::Required("pictures"),
            ),
            (
                "the parts cut off cropped pictures that would take too much time or memory to cut \
                 are hidden, but stay in the PDF",
                Class::Required("pictures"),
            ),
            (
                "pictures whose crop lies beside their image are left out",
                Class::Required("pictures"),
            ),
            (
                "a picture is drawn as a grey box: the PNG data is damaged",
                Class::Required("pictures"),
            ),
            (
                "rows that a vertically merged cell ties together are not split across pages",
                Class::Required("tables"),
            ),
            (
                "a PAGE field in table header rows repeated on later pages shows the number \
                 of the page they were first laid out for",
                Class::Required("tables"),
            ),
            (
                "text does not wrap around floating objects yet: it runs over or under them",
                Class::NotRequired,
            ),
            // The layout's words, `Pager::report_margins` in officewright-layout's pages.rs.
            (
                "mirrored margins are not laid out: even pages take the left and right margins \
                 of odd pages",
                Class::NotRequired,
            ),
            (
                "a gutter at the top of the page is laid out on its left",
                Class::NotRequired,
            ),
            // The layout's words, `report_shaping` in officewright-layout's itemize.rs.
            (
                "shaping text in \"Noto Sans\" takes more work than the layout allows for the \
                 length of the text; its text is drawn without kerning, ligatures or mark \
                 positioning",
                Class::NotRequired,
            ),
            (
                "shaping the document's text has taken more work than the layout allows for its \
                 length; the text in \"Noto Sans\" after that point is drawn without kerning, \
                 ligatures or mark positioning",
                Class::NotRequired,
            ),
            (
                "text does not wrap around the floating objects of headers, footers and notes \
                 yet: it runs over or under them",
                Class::NotRequired,
            ),
            (
                "text wrapped tight or through a floating object goes around its frame, not its \
                 outline",
                Class::NotRequired,
            ),
            (
                "text above the paragraph that anchors a floating object does not wrap around \
                 it yet: it runs over or under it",
                Class::NotRequired,
            ),
            (
                "tables do not wrap around floating objects yet: a table that reaches one runs \
                 over or under it",
                Class::NotRequired,
            ),
            (
                "the text of footnotes does not wrap around the floating objects and tables of \
                 the body yet: it runs over or under them",
                Class::NotRequired,
            ),
            (
                "the continuation separator and notice of endnotes do not go around floating \
                 objects and tables yet: they run over or under them",
                Class::NotRequired,
            ),
            (
                "floating tables that may not overlap others are not moved apart yet \
                 (w:tblOverlap): they run over each other where their places meet",
                Class::NotRequired,
            ),
            (
                "a line beside a floating object whose room changes its height is fitted to the \
                 room of the tallest it took",
                Class::NotRequired,
            ),
            (
                "the lines of a paragraph go around a floating object it positions from a line \
                 or a character as if it were positioned from its first line and the column's \
                 start",
                Class::NotRequired,
            ),
            (
                "a line does not go around a floating object it holds where going around it \
                 would take the object to the next page: it runs over or under it",
                Class::NotRequired,
            ),
            (
                "text does not wrap around floating objects yet: where a shape or drawing that \
                 is left out floats with text wrapping around it, the text stands as if it were \
                 not there, here and wherever else the document has one",
                Class::NotRequired,
            ),
            (
                "pictures in gif format are drawn as grey boxes",
                Class::NotRequired,
            ),
            (
                "EMF and WMF pictures whose text cannot all be drawn are drawn as grey boxes: some \
                 of it is right-to-left text",
                Class::NotRequired,
            ),
            (
                "EMF and WMF pictures whose text cannot all be drawn are drawn as grey boxes: some \
                 of it is in a font for vertical writing",
                Class::NotRequired,
            ),
            (
                "EMF and WMF pictures whose text cannot all be drawn are drawn as grey boxes: some \
                 of it cannot be read, is mirrored or is part of a path",
                Class::NotRequired,
            ),
            (
                "EMF and WMF pictures that cannot be read are drawn as grey boxes: metafile: a \
                 damaged header at byte 0",
                Class::NotRequired,
            ),
            (
                "EMF and WMF pictures past the first 1048576 units of drawing in a document (one \
                 for each line and dash, three for each curve, 6 for each character, 8 more for each \
                 path and text, and what cutting them at the edges of what shows adds) are drawn as \
                 grey boxes",
                Class::NotRequired,
            ),
            (
                "some clips in EMF and WMF pictures, such as those joined out of several areas, \
                 cut off nothing",
                Class::NotRequired,
            ),
            (
                "pointed corners of lines in EMF and WMF pictures are cut off where they would be \
                 longer than 10 times the line's width, whatever other limit the picture sets",
                Class::NotRequired,
            ),
            (
                "floating tables are laid out in the text where they are anchored",
                Class::NotRequired,
            ),
            (
                "a VML drawing that shows no picture or text box (a shape or group) is left \
                 out (w:pict)",
                Class::NotRequired,
            ),
            (
                "a reference to footnote 2, which is the separator, is left out",
                Class::NotRequired,
            ),
            (
                "a VML picture's text (v:textbox) is left out, here and wherever else the \
                 document has some",
                Class::Required("text boxes"),
            ),
            (
                "a VML picture's shadow (v:shadow) is not drawn, here and wherever else the \
                 document has one",
                Class::NotRequired,
            ),
            (
                "a chain of linked text boxes (wps:linkedTxbx, or mso-next-textbox in VML) is \
                 drawn with all its text in its first box",
                Class::NotRequired,
            ),
            (
                "vertical text (w:textDirection) is laid out horizontally, here and in every \
                 other section that has it",
                Class::NotRequired,
            ),
            (
                "a table row deleted or moved away as a tracked change (w:del) is kept",
                Class::NotRequired,
            ),
            (
                "table header rows are not repeated past 4000 shapes and glyphs that table \
                 rows draw again on later pages",
                Class::NotRequired,
            ),
            (
                "table header rows are not repeated on a page where they leave no room for \
                 the row after them",
                Class::Required("tables"),
            ),
            (
                "list numbers in words and ordinals in languages other than English and \
                 German are written in English",
                Class::NotRequired,
            ),
            (
                "note numbers in words and ordinals in languages other than English and \
                 German are written in English",
                Class::NotRequired,
            ),
            (
                "numbers in words and ordinals in languages other than English and German \
                 are written in English",
                Class::NotRequired,
            ),
            (
                "right-to-left text is laid out from left to right, its characters in the \
                 order they are stored",
                Class::NotRequired,
            ),
            // Lines and horizontal rules, which are not required.
            ("a line without a size is left out", Class::NotRequired),
            (
                "a turned line (a:xfrm rot, or rotation in VML) is drawn unturned, here and \
                 wherever else the document has one",
                Class::NotRequired,
            ),
            (
                "a line's arrowheads (a:headEnd and a:tailEnd, or startarrow and endarrow in \
                 VML) are not drawn, here and wherever else the document has them",
                Class::NotRequired,
            ),
            (
                "a line's partly transparent colour (a:alpha, or opacity in VML) is drawn \
                 opaque, here and wherever else the document has one",
                Class::NotRequired,
            ),
            (
                "a line in a gradient, a pattern or a colour the document does not define is \
                 drawn black, here and wherever else the document has one",
                Class::NotRequired,
            ),
            (
                "a line of two or three strokes (cmpd, or linestyle in VML) is drawn as one, \
                 here and wherever else the document has one",
                Class::NotRequired,
            ),
            (
                "a line of dashes of the document's own lengths (a:custDash, or numbers in \
                 dashstyle) is drawn with plain dashes, here and wherever else the document \
                 has one",
                Class::NotRequired,
            ),
            (
                "a horizontal rule without a height is left out",
                Class::NotRequired,
            ),
            (
                "a horizontal rule's partly transparent, gradient, pattern or picture fill is \
                 drawn in one opaque colour, or not at all, here and wherever else the \
                 document has one",
                Class::NotRequired,
            ),
            (
                "a VML drawing's shapes other than its first line or horizontal rule are left \
                 out (w:pict)",
                Class::NotRequired,
            ),
            (
                "a link to the bookmark \"Terms\", which no page shows, is left out",
                Class::Required("links"),
            ),
            // Markup the translation does not know: possibly text that is lost.
            ("a block-level w:altChunk is left out", Class::Unclassified),
            (
                "an inline foo element is left out (w:foo)",
                Class::Unclassified,
            ),
            ("12 more entries are not listed", Class::Unclassified),
        ];
        for (message, class) in cases {
            assert_eq!(classify("feature-unsupported", message), class, "{message}");
        }
    }

    #[test]
    fn only_unsupported_features_degrade_one() {
        for kind in [
            "font-substituted",
            "field-cached",
            "compat-ignored",
            "overflow",
        ] {
            assert_eq!(
                classify(kind, "paragraph borders are not drawn yet"),
                Class::NotRequired,
                "{kind}"
            );
        }
    }

    /// The words are compared in lower case, so each line must be written in lower case
    /// to match at all.
    #[test]
    fn the_words_are_in_lower_case() {
        for (words, _) in MESSAGES {
            assert_eq!(words, words.to_lowercase(), "{words}");
        }
    }
}
