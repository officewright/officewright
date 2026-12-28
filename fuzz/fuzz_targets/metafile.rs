//! Reads EMF and WMF pictures and checks what they are said to draw: finite places, every
//! clip ended, and no more segments than the limit allows. Each is then drawn into a PDF, whole
//! and cropped, which must succeed whatever the picture holds.
#![no_main]

use libfuzzer_sys::fuzz_target;
use officewright_core::{PageSize, Pt};
use officewright_font::FontBook;
use officewright_layout::ir::{
    Crop, Document, ImageData, ImageFormat, Inline, InlineObject, ObjectContent, PageSetup,
    Paragraph, Picture, RunStyle, Section, Size,
};
use officewright_layout::{RenderOptions, render_pdf};
use officewright_metafile::{Limits, Metafile, Path, Point, Segment, Step};

const MAX_SEGMENTS: usize = 100_000;

/// The number of a path's segments, all of whose points are finite.
fn checked(path: &Path) -> usize {
    let finite = |point: &Point| assert!(point.x.is_finite() && point.y.is_finite());
    let segments = path.segments();
    assert!(matches!(segments.first(), Some(Segment::Move(_))));
    for segment in segments {
        match segment {
            Segment::Move(to) | Segment::Line(to) => finite(to),
            Segment::Curve(a, b, to) => [a, b, to].into_iter().for_each(finite),
            _ => {}
        }
    }
    segments.len()
}

/// Draws the picture `data` twice on a page.
fn draw(data: &[u8]) {
    let mut document = Document::default();
    let image = document.add_image(ImageData::new(ImageFormat::Emf, data));
    let picture = |crop: Crop, width: f64, height: f64| {
        Inline::Object(InlineObject::new(
            ObjectContent::Picture(Picture::new(image).with_crop(Some(crop))),
            Size::new(Pt(width), Pt(height)),
        ))
    };
    let crop = Crop::default()
        .with_left(0.4)
        .with_bottom(0.3)
        .with_top(-0.1);
    let style = document.add_run_style(RunStyle::default());
    document.add_section(
        Section::new(PageSetup::new(PageSize::A4)).with_blocks([Paragraph::new(style)
            .with_inlines([
                picture(Crop::default(), 200.0, 100.0),
                picture(crop, 30.0, 150.0),
            ])
            .into()]),
    );
    if let Err(error) = render_pdf(&document, &FontBook::new(), &RenderOptions::new()) {
        panic!("the picture cannot be drawn: {error}");
    }
}

fuzz_target!(|data: &[u8]| {
    let limits = Limits::new().with_max_segments(MAX_SEGMENTS);
    let Ok(picture) = Metafile::from_bytes(data, &limits) else {
        return;
    };
    assert!(picture.width() > 0.0 && picture.width().is_finite());
    assert!(picture.height() > 0.0 && picture.height().is_finite());
    let (mut segments, mut clips) = (0, 0);
    for step in picture.steps() {
        match step {
            Step::Fill { path, .. } => segments += checked(path),
            Step::Stroke { path, pen, .. } => {
                segments += checked(path);
                assert!(pen.width > 0.0 && pen.width.is_finite());
                assert!(pen.dashes.len() <= 16);
                assert!(
                    pen.dashes
                        .iter()
                        .all(|&length| length >= 0.0 && length.is_finite())
                );
            }
            Step::PushClip { path, .. } => {
                segments += checked(path);
                clips += 1;
            }
            Step::PopClip => {
                assert!(clips > 0);
                clips -= 1;
            }
            _ => {}
        }
    }
    assert_eq!(clips, 0);
    assert!(segments <= MAX_SEGMENTS);
    draw(data);
});
