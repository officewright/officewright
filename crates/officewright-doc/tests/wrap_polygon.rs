//! The wrapping polygons of the floating objects of `word-rules/E-wrap-tight.docx`
//! (DrawingML's `wp:wrapPolygon`), `E-wrap-vml.docx` (VML's `wrapcoords`) and the text box
//! documents next to them, as the reader gives them and as the translation passes them
//! into the layout IR as shares of the frame: Word's renders put the text of each case
//! around the outline it names. It reads `tests/corpus` at the root of the repository, so
//! it is left out of the published crate.
#![cfg(feature = "pdf")]

use std::path::Path;

use officewright_doc::{Block, Document, RunContent};
use officewright_layout::ir;

/// A polygon as the reader gives it: its points and whether it was edited.
type Polygon = Option<(Vec<(i64, i64)>, bool)>;

fn open(name: &str) -> officewright_doc::Result<Document> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/word-rules")
        .join(name);
    Document::open(path)
}

/// The polygon of each floating object of the body of a rule document, in order: a
/// picture or a text box, in DrawingML or VML.
fn polygons(document: &Document) -> Vec<Polygon> {
    let mut found = Vec::new();
    for section in document.sections() {
        for block in section.blocks() {
            let Block::Paragraph(paragraph) = block else {
                continue;
            };
            for item in paragraph.runs().flat_map(|run| run.content()) {
                let polygon = match item {
                    RunContent::Drawing(drawing) => match drawing.text_box() {
                        Some(text_box) => text_box.wrap_polygon(),
                        None => drawing.wrap_polygon(),
                    },
                    RunContent::VmlDrawing(drawing) => match drawing.picture() {
                        Some(picture) => picture.wrap_polygon(),
                        None => drawing.text_boxes().next().and_then(|b| b.wrap_polygon()),
                    },
                    _ => continue,
                };
                found.push(polygon.map(|polygon| (polygon.points().to_vec(), polygon.edited())));
            }
        }
    }
    found
}

/// The polygon of each floating object of the body of a rule document in the layout IR, in
/// order, as `(x, y)` shares of the frame.
fn shares(document: &Document) -> Vec<Vec<(f64, f64)>> {
    document
        .to_layout_ir()
        .document()
        .sections()
        .iter()
        .flat_map(|section| section.blocks())
        .filter_map(|block| match block {
            ir::Block::Paragraph(paragraph) => Some(paragraph.inlines()),
            _ => None,
        })
        .flatten()
        .filter_map(|inline| match inline {
            ir::Inline::Anchored(object) => Some(
                object
                    .wrap_polygon()
                    .iter()
                    .map(|point| (point.x(), point.y()))
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

const WHOLE: [(i64, i64); 5] = [(0, 0), (0, 21600), (21600, 21600), (21600, 0), (0, 0)];
const POINTING_RIGHT: [(i64, i64); 4] = [(0, 0), (0, 21600), (21600, 10800), (0, 0)];
const DIAMOND: [(i64, i64); 5] = [
    (10800, 0),
    (0, 10800),
    (10800, 21600),
    (21600, 10800),
    (10800, 0),
];
const MIDDLE_HALF: [(i64, i64); 5] = [
    (5400, 5400),
    (5400, 16200),
    (16200, 16200),
    (16200, 5400),
    (5400, 5400),
];
const OPEN_TOP: [(i64, i64); 9] = [
    (0, 0),
    (0, 21600),
    (21600, 21600),
    (21600, 0),
    (18900, 0),
    (18900, 18900),
    (2700, 18900),
    (2700, 0),
    (0, 0),
];

fn polygon(points: &[(i64, i64)], edited: bool) -> Polygon {
    Some((points.to_vec(), edited))
}

#[test]
fn reads_the_polygon_each_drawingml_picture_wraps_around() {
    // Cases 01 and 06 write the polygon of the whole picture, not edited; 03, 04, 05 and
    // 07 edited ones, 08 the same U as 07 wrapped through; case 02 wraps square.
    assert_eq!(
        polygons(&open("E-wrap-tight.docx").unwrap()),
        [
            polygon(&WHOLE, false),
            None,
            polygon(&POINTING_RIGHT, true),
            polygon(&DIAMOND, true),
            polygon(&MIDDLE_HALF, true),
            polygon(&WHOLE, false),
            polygon(&OPEN_TOP, true),
            polygon(&OPEN_TOP, true),
        ]
    );
}

#[test]
fn reads_the_polygon_each_vml_picture_wraps_around() {
    // Case 04 writes wrapcoords of a triangle and case 08 of a U, wrapped tight and
    // through; case 03 is tight without wrapcoords, and the others wrap another way.
    assert_eq!(
        polygons(&open("E-wrap-vml.docx").unwrap()),
        [
            None,
            None,
            None,
            polygon(&POINTING_RIGHT, false),
            None,
            None,
            None,
            polygon(&OPEN_TOP, false),
            None,
        ]
    );
}

#[test]
fn reads_the_polygon_of_the_text_boxes_that_wrap_tight() {
    // The DrawingML box of case 03 is wrapped tight with the polygon of its whole frame;
    // the VML boxes write no wrapcoords.
    let mut expected = vec![None; 7];
    expected[2] = polygon(&WHOLE, false);
    assert_eq!(polygons(&open("E-wrap-textbox.docx").unwrap()), expected);
    assert_eq!(
        polygons(&open("E-wrap-vml-textbox.docx").unwrap()),
        vec![None; 6]
    );
}

#[test]
fn passes_on_the_polygon_of_each_drawingml_picture_as_shares_of_its_frame() {
    let shares_of = |points: &[(i64, i64)]| -> Vec<(f64, f64)> {
        points
            .iter()
            .map(|&(x, y)| (x as f64 / 21600.0, y as f64 / 21600.0))
            .collect()
    };
    let found = shares(&open("E-wrap-tight.docx").unwrap());
    assert_eq!(found.len(), 8);
    // Literal shares for the polygons whose points are simple fractions of the frame.
    assert_eq!(found[2], [(0.0, 0.0), (0.0, 1.0), (1.0, 0.5), (0.0, 0.0)]);
    assert_eq!(
        found[3],
        [(0.5, 0.0), (0.0, 0.5), (0.5, 1.0), (1.0, 0.5), (0.5, 0.0)]
    );
    assert_eq!(
        found[4],
        [
            (0.25, 0.25),
            (0.25, 0.75),
            (0.75, 0.75),
            (0.75, 0.25),
            (0.25, 0.25)
        ]
    );
    assert_eq!(
        found[6],
        [
            (0.0, 0.0),
            (0.0, 1.0),
            (1.0, 1.0),
            (1.0, 0.0),
            (0.875, 0.0),
            (0.875, 0.875),
            (0.125, 0.875),
            (0.125, 0.0),
            (0.0, 0.0)
        ]
    );
    assert_eq!(found[0], shares_of(&WHOLE));
    assert_eq!(found[5], shares_of(&WHOLE));
    assert_eq!(found[7], found[6]);
    // The picture wrapped square has no polygon.
    assert!(found[1].is_empty());
}

#[test]
fn passes_on_the_polygon_of_each_vml_picture_as_shares_of_its_frame() {
    let found = shares(&open("E-wrap-vml.docx").unwrap());
    assert_eq!(found.len(), 9);
    for (case, polygon) in found.iter().enumerate() {
        match case + 1 {
            4 => assert_eq!(*polygon, [(0.0, 0.0), (0.0, 1.0), (1.0, 0.5), (0.0, 0.0)]),
            8 => assert_eq!(polygon.len(), 9, "{polygon:?}"),
            n => assert!(polygon.is_empty(), "case {n:02}: {polygon:?}"),
        }
    }
    assert_eq!(found[7][5], (0.875, 0.875));
    assert_eq!(found[7][6], (0.125, 0.875));
}
