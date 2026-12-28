//! Reads EMF and WMF pictures and checks what they are said to draw: finite places, every
//! clip ended, and no more segments than the limit allows.
#![no_main]

use libfuzzer_sys::fuzz_target;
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
});
