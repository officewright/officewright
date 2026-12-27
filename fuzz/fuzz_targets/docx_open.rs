//! Opens the input as a Word document and walks everything the model read from it:
//! sections, headers, footers and notes, blocks, tables, inline content and runs, the
//! text, the programs of embedded fonts, and the XML of the drawings and of the elements
//! kept without being understood, which must read back as XML (the first 16 MiB of it,
//! `WRITE_BACK_BYTES`). The formatting in
//! effect of every paragraph, run, paragraph mark, table, row and cell is resolved, and
//! must not depend on what the resolver remembered from earlier ones. The document's
//! translation into the layout IR must be valid IR.
#![no_main]

use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use officewright_doc::{
    Block, BookmarkEnd, BookmarkStart, FieldInstruction, HeaderFooterKind, HorizontalRule, Inline,
    Limits, LineShape, LoadOptions, RowContent, RunContent, TableContent, TextBox, WrapPolygon,
};
use officewright_opc::xml::Input;

fuzz_target!(|data: &[u8]| {
    // Small enough that a bomb shows up as a limit, not as an out-of-memory crash.
    let limits = Limits::new()
        .with_max_part_size(1 << 20)
        .with_max_total_size(4 << 20)
        .with_max_nodes(1 << 18);
    let Ok(document) = LoadOptions::new().with_limits(limits).open_bytes(data) else {
        return;
    };
    let _ = document.text();
    let _ = document.diagnostics();
    if let Some(theme) = document.theme() {
        let _ = (theme.colors().map(|colors| colors.name()), theme.fonts());
    }
    for font in document.fonts() {
        let _ = (font.panose(), font.signature(), font.embedded().len());
        for embedded in font.embedded() {
            let _ = embedded.program().map(<[u8]>::len);
        }
    }
    let settings = document.settings();
    let _ = (
        settings.effective_compatibility_mode(),
        settings.compatibility_options().count(),
    );
    let numbering = document.numbering();
    for definition in numbering.definitions() {
        let _ = (
            definition.identifier(),
            definition.multi_level_type(),
            definition.name(),
        );
        let _ = (definition.levels(), definition.level(0));
    }
    for instance in numbering.instances() {
        let _ = (instance.definition(), instance.overrides());
    }
    let styles = document.styles();
    let _ = styles.default_run_properties();
    let _ = styles.default_paragraph_properties();
    for style in styles.iter() {
        let _ = (style.name(), style.based_on(), style.run_properties());
        let _ = style.paragraph_properties();
        let _ = (
            style.table_properties(),
            style.row_properties(),
            style.cell_properties(),
        );
        assert!(styles.get(style.id()).is_some());
    }
    let mut formats = document.formats();
    // A fresh resolver walks every style chain again, so only the first paragraphs and
    // runs are compared, each with a budget of its own: the checks stay, the cost does
    // not grow with their number × chain length.
    let (mut paragraphs_compared, mut runs_compared, mut cells_compared) = (0, 0, 0);
    let mut write_back = WriteBack::default();
    let mut blocks: Vec<Block<'_>> = document.sections().flat_map(|s| s.blocks()).collect();
    // The headers, footers and notes, each walked like the body. Each header and footer
    // is walked once, however many sections have it: thousands of sections may name or
    // inherit a few.
    let mut walked = HashSet::new();
    for section in document.sections() {
        for kind in [
            HeaderFooterKind::Default,
            HeaderFooterKind::First,
            HeaderFooterKind::Even,
        ] {
            for story in [section.header(kind), section.footer(kind)]
                .into_iter()
                .flatten()
            {
                if walked.insert(story) {
                    blocks.extend(story.blocks());
                }
            }
        }
    }
    for note in document.notes() {
        let _ = (note.id(), note.note_type(), note.is_endnote());
        blocks.extend(note.blocks());
    }
    while let Some(block) = blocks.pop() {
        match block {
            Block::Paragraph(paragraph) => {
                assert!(document.paragraph(paragraph.id()).is_some());
                let _ = paragraph.properties();
                let _ = paragraph.text();
                let _ = formats.paragraph_mark(paragraph);
                let _ = formats.list_label(paragraph);
                let format = formats.paragraph(paragraph);
                if paragraphs_compared < 256 {
                    paragraphs_compared += 1;
                    assert_eq!(format, paragraph.format());
                }
                for run in paragraph.runs() {
                    let format = formats.run(run);
                    if runs_compared < 256 {
                        runs_compared += 1;
                        assert_eq!(format, run.format());
                    }
                }
                let mut inlines: Vec<Inline<'_>> = paragraph.inlines().collect();
                while let Some(inline) = inlines.pop() {
                    match inline {
                        Inline::Run(run) => {
                            let _ = run.properties();
                            for item in run.content() {
                                match item {
                                    RunContent::Other(opaque) => {
                                        write_back.check(|| opaque.to_xml())
                                    }
                                    RunContent::FieldCode(code) => {
                                        read_instruction(code);
                                    }
                                    RunContent::Drawing(drawing) => {
                                        write_back.check(|| drawing.to_xml());
                                        let _ = (drawing.is_inline(), drawing.width());
                                        let _ = (drawing.height(), drawing.effect_extent());
                                        let _ = drawing.anchor();
                                        read_polygon(drawing.wrap_polygon());
                                        if let Some(picture) = drawing.picture() {
                                            let _ = (picture.crop(), picture.rotation());
                                            let _ = (
                                                picture.flip_horizontal(),
                                                picture.flip_vertical(),
                                            );
                                            let _ =
                                                picture.image().map(|image| image.bytes().len());
                                        }
                                        if let Some(text_box) = drawing.text_box() {
                                            read_text_box(text_box);
                                            blocks.extend(text_box.blocks());
                                        }
                                        if let Some(line) = drawing.line() {
                                            read_line(line);
                                        }
                                    }
                                    RunContent::VmlDrawing(drawing) => {
                                        write_back.check(|| drawing.to_xml());
                                        if let Some(line) = drawing.line() {
                                            read_line(line);
                                        }
                                        if let Some(rule) = drawing.horizontal_rule() {
                                            read_rule(rule);
                                        }
                                        for text_box in drawing.text_boxes() {
                                            read_text_box(text_box);
                                            blocks.extend(text_box.blocks());
                                        }
                                        if let Some(picture) = drawing.picture() {
                                            let _ = (picture.width(), picture.height());
                                            let _ = (picture.crop(), picture.rotation());
                                            let _ = (
                                                picture.flip_horizontal(),
                                                picture.flip_vertical(),
                                                picture.is_hidden(),
                                            );
                                            let _ = picture.anchor();
                                            read_polygon(picture.wrap_polygon());
                                            let _ =
                                                picture.image().map(|image| image.bytes().len());
                                        }
                                    }
                                    RunContent::Object(object) => {
                                        write_back.check(|| object.to_xml());
                                        if let Some(preview) = object.preview() {
                                            let _ = (preview.width(), preview.height());
                                            let _ = (preview.crop(), preview.rotation());
                                            let _ = (
                                                preview.flip_horizontal(),
                                                preview.flip_vertical(),
                                                preview.is_hidden(),
                                            );
                                            let _ = preview.anchor();
                                            read_polygon(preview.wrap_polygon());
                                            let _ =
                                                preview.image().map(|image| image.bytes().len());
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Inline::Hyperlink(link) => {
                            let _ = (link.target(), link.anchor(), link.doc_location());
                            let _ = (link.target_frame(), link.tooltip(), link.history());
                            inlines.extend(link.inlines());
                        }
                        Inline::BookmarkStart(start) => read_start(start, &mut write_back),
                        Inline::BookmarkEnd(end) => read_end(end, &mut write_back),
                        Inline::ContentControl(control) => inlines.extend(control.inlines()),
                        Inline::Revision(revision) => {
                            let _ = (revision.kind(), revision.author(), revision.date());
                            inlines.extend(revision.inlines());
                        }
                        Inline::SimpleField(field) => {
                            read_instruction(field.instruction());
                            inlines.extend(field.inlines());
                        }
                        Inline::Other(opaque) => write_back.check(|| opaque.to_xml()),
                        _ => {}
                    }
                }
            }
            Block::Table(table) => {
                assert!(document.table(table.id()).is_some());
                let _ = table.grid_columns().count();
                let _ = table.properties();
                let properties = formats.table_properties(table);
                let _ = formats.table_look(table);
                // What stands between the rows and between the cells, beside them.
                for content in table.content() {
                    match content {
                        TableContent::BookmarkStart(start) => read_start(start, &mut write_back),
                        TableContent::BookmarkEnd(end) => read_end(end, &mut write_back),
                        TableContent::Other(opaque) => write_back.check(|| opaque.to_xml()),
                        TableContent::Row(row) => {
                            for content in row.content() {
                                match content {
                                    RowContent::BookmarkStart(start) => {
                                        read_start(start, &mut write_back)
                                    }
                                    RowContent::BookmarkEnd(end) => read_end(end, &mut write_back),
                                    RowContent::Other(opaque) => {
                                        write_back.check(|| opaque.to_xml())
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                for row in table.rows() {
                    let _ = (row.properties(), row.table_property_exceptions());
                    let row_format = formats.row_properties(row);
                    for cell in row.cells() {
                        let _ = cell.properties();
                        let cell_format = formats.cell_properties(cell);
                        let _ = formats.cell_conditions(cell);
                        // A fresh resolver works the table out again: the first cells
                        // only, as for paragraphs and runs.
                        if cells_compared < 64 {
                            cells_compared += 1;
                            let mut fresh = document.formats();
                            assert_eq!(cell_format, fresh.cell_properties(cell));
                            assert_eq!(row_format, fresh.row_properties(row));
                            assert_eq!(properties, fresh.table_properties(table));
                        }
                        blocks.extend(cell.blocks());
                    }
                }
            }
            Block::ContentControl(control) => blocks.extend(control.blocks()),
            Block::BookmarkStart(start) => read_start(start, &mut write_back),
            Block::BookmarkEnd(end) => read_end(end, &mut write_back),
            Block::Other(opaque) => write_back.check(|| opaque.to_xml()),
            _ => {}
        }
    }
    // The translation into the layout IR gives IR the layout accepts.
    let translation = document.to_layout_ir();
    if let Err(err) = translation.document().validate() {
        panic!("{err}");
    }
});

/// The kept elements and drawings written back and read again. Each one's XML declares
/// every namespace it needs, so a small file of many elements that each need a long
/// namespace bound outside them writes back gigabytes (#283): the check stops after
/// [`WRITE_BACK_BYTES`] in all.
#[derive(Default)]
struct WriteBack {
    written: usize,
}

/// How many bytes of XML the target writes back and reads again at most.
const WRITE_BACK_BYTES: usize = 16 << 20;

impl WriteBack {
    fn check(&mut self, xml: impl FnOnce() -> String) {
        if self.written >= WRITE_BACK_BYTES {
            return;
        }
        let xml = xml();
        self.written = self.written.saturating_add(xml.len());
        check(&xml);
    }
}

/// An element kept as written, or a drawing, must write back as well-formed XML.
fn check(xml: &str) {
    let input = Input::decode(xml.as_bytes()).unwrap_or_else(|err| panic!("{err}: {xml}"));
    // Well-formedness is checked, not the limits the source met: the declarations the
    // output adds can take an element past the attributes its source had room for.
    let limits = officewright_opc::Limits::new()
        .with_max_xml_depth(1 << 20)
        .with_max_xml_attributes(usize::MAX);
    let mut reader = input.reader(&limits);
    while reader
        .read_event()
        .unwrap_or_else(|err| panic!("{err}: {xml}"))
        .is_some()
    {}
}

/// Reads a wrapping polygon, which has between 3 and 4096 points.
fn read_polygon(polygon: Option<WrapPolygon>) {
    if let Some(polygon) = polygon {
        assert!((3..=4096).contains(&polygon.points().len()));
        let _ = polygon.edited();
    }
}

/// Reads every property of a text box, whose blocks are walked like the body's: a text box
/// in a text box is left out as the document opens, so each is walked once.
fn read_text_box(text_box: TextBox<'_>) {
    let _ = (text_box.insets(), text_box.vertical_anchor());
    let _ = (text_box.grows_to_fit(), text_box.clips_overflow());
    let _ = (text_box.rotation(), text_box.text_direction());
    let _ = (
        text_box.is_word_art(),
        text_box.columns(),
        text_box.is_linked(),
    );
    let _ = (text_box.fill(), text_box.outline());
    let _ = (text_box.width(), text_box.height(), text_box.anchor());
    read_polygon(text_box.wrap_polygon());
    let _ = (text_box.is_in_group(), text_box.is_hidden());
}

/// Reads every property of a line.
fn read_line(line: LineShape<'_>) {
    let _ = (line.width(), line.height(), line.rises(), line.rotation());
    let _ = (line.outline(), line.anchor(), line.effect_extent());
    let _ = line.is_hidden();
}

/// Reads every property of a horizontal rule.
fn read_rule(rule: HorizontalRule<'_>) {
    let _ = (rule.width(), rule.height(), rule.share(), rule.align());
    let _ = (rule.is_shaded(), rule.fill(), rule.is_hidden());
}

/// Reads a bookmark's start, whose XML must read back.
fn read_start(start: BookmarkStart<'_>, write_back: &mut WriteBack) {
    let _ = (
        start.id(),
        start.name(),
        start.first_column(),
        start.last_column(),
    );
    write_back.check(|| start.to_xml());
}

/// Reads a bookmark's end, whose XML must read back.
fn read_end(end: BookmarkEnd<'_>, write_back: &mut WriteBack) {
    let _ = end.id();
    write_back.check(|| end.to_xml());
}

/// Reads a field instruction, which is written back as read.
fn read_instruction(text: &str) {
    let instruction = FieldInstruction::parse(text);
    assert_eq!(instruction.to_string(), text);
    if let Some(link) = instruction.hyperlink() {
        let _ = (link.target(), link.bookmark(), link.tooltip());
    }
}
