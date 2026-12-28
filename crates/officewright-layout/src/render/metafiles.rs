//! EMF and WMF pictures, drawn as vector graphics inside their frames, as Word draws them
//! (`word-rules/E-barcode-pictures.docx`: each picture is one drawing in Word's PDF, scaled
//! to the frame each way and cut to it), with their text in the fonts of the document (`text`).
//! Of their lines and shapes the PDF holds what shows (`cut`), inside the clips the pictures set
//! themselves too (`cut::clips`).

use std::collections::HashMap;

use officewright_core::Pt;
use officewright_metafile::{self as metafile, Limits, Metafile, Omission, Segment, Step};
use officewright_pdf as pdf;

use super::{Bounds, Drawn, ENLARGED, MAX_LINE_WIDTH, Notes, PDF_LIMIT, Painter, too_thick};
use crate::ir::ImageId;
use crate::report::{Location, ReportKind};

mod cut;
#[cfg(test)]
mod model;
mod text;

use cut::{Cropped, Cutter, Left, TooMany};
use text::{Said, Text};

/// The most that the EMF and WMF pictures of a document [`cost`] together, each counted every
/// time it is drawn. A picture of a few kilobytes in a header could otherwise make a PDF of any
/// size, and one shown many times on a page take any amount of memory, since all a page draws
/// is held at once. This much takes up to about 300 MB and 3 seconds, most of it for a line of
/// a million corners that is cut. What cutting a picture adds to it counts too ([`Cutter`]).
const MAX_COST: usize = 1 << 20;

/// What a path costs besides its segments, and a text besides its characters: its settings and
/// its place among what a page draws take about as much memory and time as this many of them.
const PATH_COST: usize = 8;

/// What a character of a text costs: each may be in another font than the one before it, which
/// takes a piece of the page's content of its own.
const CHARACTER_COST: usize = 6;

/// The miter limit of every line in a PDF, which officewright-pdf leaves at the default.
const MITER_LIMIT: f64 = 10.0;

/// The shortest sum of a line's dashes and gaps, in points: a line with a shorter pattern is
/// drawn without gaps, which nobody could see.
const MIN_DASHES: f64 = 0.05;

/// Why a picture that was read is drawn as a grey box.
enum Refused {
    /// Drawing it would cost more than there is room for.
    TooMany,
    /// Some of its text cannot be drawn, for this reason.
    Text(String),
    /// One of its own clips that is no upright rectangle may hide a part of what it draws.
    Clip,
}

impl From<TooMany> for Refused {
    fn from(_: TooMany) -> Self {
        Self::TooMany
    }
}

impl Refused {
    /// What the report says.
    fn message(&self) -> String {
        match self {
            Self::TooMany => too_many(),
            Self::Text(why) => without_text(why),
            Self::Clip => "EMF and WMF pictures with a clip other than an upright rectangle that \
                           may cut what they draw are drawn as grey boxes: the PDF would hold what \
                           the clip hides"
                .to_owned(),
        }
    }
}

/// The EMF and WMF pictures read so far, and what they may cost.
pub(super) struct Metafiles {
    read: HashMap<ImageId, Picture>,
    /// The most they cost in one layout pass, and what is left of it in this one.
    most: usize,
    left: usize,
}

/// A picture that was read.
struct Picture {
    /// `None` for one to draw as a grey box, and for one that there was no room to draw, which
    /// has a cost and is not kept, so that such pictures do not fill the memory.
    metafile: Option<Metafile>,
    /// What drawing it costs, or, where reading it ended early, more than there was room for.
    cost: usize,
    /// What the report says of it wherever it is used.
    messages: Vec<String>,
}

impl Default for Metafiles {
    fn default() -> Self {
        Self::allowing(MAX_COST)
    }
}

impl Metafiles {
    /// No pictures yet, those of each layout pass to cost at most `most`.
    pub(super) fn allowing(most: usize) -> Self {
        Self {
            read: HashMap::new(),
            most,
            left: most,
        }
    }

    /// Starts another layout pass, whose pictures have all the room again, since what the
    /// passes before it drew is dropped. There are few (`MAX_PASSES` in `pages`), so the time
    /// stays bounded.
    pub(super) fn start_pass(&mut self) {
        self.left = self.most;
    }

    /// What picture `id`, the file `data`, draws in the box `whole`, of which only `visible`
    /// shows; `None`, noted, for a picture to draw as a grey box: one that cannot be read, whose
    /// text `painter` cannot draw, that holds only what is not drawn yet, or one more than a
    /// document may draw.
    pub(super) fn draw(
        &mut self,
        id: ImageId,
        data: &[u8],
        whole: Bounds,
        visible: Bounds,
        painter: &mut Painter<'_, '_, '_>,
    ) -> Option<Vec<Drawn>> {
        let left = self.left;
        let picture = self
            .read
            .entry(id)
            .or_insert_with(|| Picture::read(data, left));
        // One that an earlier pass had no room for. A pass reads it once at most, since the
        // room only shrinks.
        if picture.metafile.is_none() && (1..=left).contains(&picture.cost) {
            *picture = Picture::read(data, left);
        }
        let Some(left) = left.checked_sub(picture.cost) else {
            picture.metafile = None;
            unsupported(&mut painter.notes, too_many());
            return None;
        };
        let messages = || picture.messages.iter().cloned();
        let Some(metafile) = &picture.metafile else {
            messages().for_each(|message| unsupported(&mut painter.notes, message));
            return None;
        };
        let Some(place) = Place::new(metafile, whole) else {
            unsupported(&mut painter.notes, ENLARGED.to_owned());
            return None;
        };
        let mut cutter = Cutter::new(&place, visible, left);
        let mut said = (Notes::default(), Vec::new());
        // The texts before anything else, so that nothing is left of a picture without them.
        let texts = painter.texts(metafile, &place, &mut cutter);
        let drawn = texts.and_then(|(texts, noted)| {
            let drawn = steps(metafile, &place, texts, visible, &mut cutter, &mut said)?;
            Ok((drawn, noted))
        });
        // The room is taken even when the picture then cannot be drawn, since the time is.
        self.left = cutter.left;
        let (drawn, noted) = match drawn {
            Ok(drawn) => drawn,
            Err(refused) => {
                if matches!(refused, Refused::TooMany) {
                    self.left = 0;
                }
                unsupported(&mut painter.notes, refused.message());
                return None;
            }
        };
        let (said, fonts) = said;
        painter.report(fonts, noted);
        let notes = &mut painter.notes;
        messages().for_each(|message| unsupported(notes, message));
        for (kind, location, message) in said.entries {
            notes.add(kind, &location, message);
        }
        Some(drawn)
    }
}

/// The message for a document whose pictures cost more than [`MAX_COST`].
fn too_many() -> String {
    format!(
        "EMF and WMF pictures past the first {MAX_COST} units of drawing in a document (one \
         for each line and dash, three for each curve, {CHARACTER_COST} for each character, \
         {PATH_COST} more for each path and text, and what cutting them at the edges of what shows \
         adds) are drawn as grey boxes"
    )
}

fn unsupported(notes: &mut Notes, message: String) {
    notes.add(
        ReportKind::FeatureUnsupported,
        &Location::default(),
        message,
    );
}

/// The message for a picture whose text cannot all be drawn, as `why` says: a chart without its
/// numbers and a diagram without its labels look complete and tell something else, while a grey
/// box shows that something is missing.
fn without_text(why: &str) -> String {
    format!("EMF and WMF pictures whose text cannot all be drawn are drawn as grey boxes: {why}")
}

/// What drawing `step` costs, in points of paths: most of the time goes into writing them and
/// compressing what is written. A curve has three. A text costs its characters and what is
/// behind, under and through them, even where it shows nothing: a picture may hold a million of
/// them.
fn cost(step: &Step) -> usize {
    let points = |segment: &Segment| match segment {
        Segment::Curve(..) => 3,
        _ => 1,
    };
    let (path, dashes) = match step {
        Step::Fill { path, .. } => (path, 0),
        Step::Stroke { path, pen, .. } => (path, pen.dashes.len()),
        Step::PushClip { path, .. } => (&**path, 0),
        Step::Text(text) => {
            let font = &text.font;
            let boxes = [
                text.background.is_some(),
                font.underline,
                font.strikethrough,
            ];
            // Each is a path of four lines.
            let boxes = boxes.into_iter().filter(|&drawn| drawn).count() * (PATH_COST + 4);
            return PATH_COST + CHARACTER_COST * text.text.chars().count() + boxes;
        }
        _ => return 0,
    };
    PATH_COST + dashes + path.segments().iter().map(points).sum::<usize>()
}

impl Picture {
    /// The picture in `data`; reading ends early for one that costs more than `left`.
    fn read(data: &[u8], left: usize) -> Self {
        let grey_box = |cost, messages| Self {
            metafile: None,
            cost,
            messages,
        };
        let own = Limits::default();
        let most = own.max_segments();
        let metafile = match Metafile::from_bytes(data, &own.with_max_segments(most.min(left))) {
            Ok(metafile) => metafile,
            Err(metafile::Error::LimitExceeded { maximum, .. })
                if maximum == left && left < most =>
            {
                return grey_box(left + 1, Vec::new());
            }
            Err(err) => {
                let message = format!(
                    "EMF and WMF pictures that cannot be read are drawn as grey boxes: {err}"
                );
                return grey_box(0, vec![message]);
            }
        };
        // Without a part of its text a picture tells something else, and without a clip the PDF
        // holds what the clip hides.
        let refused = metafile.omissions();
        let refused =
            refused.filter(|left_out| matches!(left_out, Omission::Text | Omission::Clips));
        let refused: Vec<String> = refused.map(left_out_of_it).collect();
        if !refused.is_empty() {
            return grey_box(0, refused);
        }
        let mut messages: Vec<String> = metafile.omissions().map(left_out_of_it).collect();
        let draws = |step: &Step| match step {
            Step::Fill { .. } | Step::Stroke { .. } => true,
            Step::Text(text) => shows(text),
            _ => false,
        };
        // A grey box shows that there is a picture, which an empty frame would not.
        if !messages.is_empty() && !metafile.steps().iter().any(draws) {
            messages.push(
                "EMF and WMF pictures that hold only what is not drawn are drawn as grey boxes"
                    .to_owned(),
            );
            return grey_box(0, messages);
        }
        Self {
            cost: metafile.steps().iter().map(cost).sum(),
            metafile: Some(metafile),
            messages,
        }
    }
}

/// Whether one would see `text`: more than spaces, or spaces on a box of their own or with a
/// line under or through them.
fn shows(text: &metafile::Text) -> bool {
    let font = &text.font;
    // The space of a symbol font is at U+F020.
    let blank = |ch: char| ch.is_whitespace() || ch == '\u{F020}';
    !text.text.chars().all(blank)
        || text.background.is_some()
        || font.underline
        || font.strikethrough
}

/// What the report says of something a picture holds and its steps leave out.
fn left_out_of_it(omission: Omission) -> String {
    let what = match omission {
        Omission::Text => {
            return without_text("some of it cannot be read, is mirrored or is part of a path");
        }
        Omission::Clips => {
            "EMF and WMF pictures with clips that are not followed, such as those joined out of \
             several areas, are drawn as grey boxes: the PDF would hold what the clips hide"
        }
        Omission::Mixing => {
            "drawing that mixes with the colours under it in EMF and WMF pictures covers them"
        }
        other => return format!("{other} in EMF and WMF pictures are not drawn"),
    };
    what.to_owned()
}

/// What a picture draws, each item in a clip to the box that all the picture's clips in effect
/// leave together, so that the PDF has one of them at a time however deep they lie in each other.
struct Inside {
    drawn: Vec<Drawn>,
    /// The box of the clip that has not ended, besides that of what shows of the picture.
    open: Option<Bounds>,
}

impl Inside {
    /// Draws `items` inside `clip`, or outside of any of the picture's own.
    fn draw(&mut self, clip: Option<Bounds>, items: impl IntoIterator<Item = Drawn>) {
        let mut items = items.into_iter().peekable();
        if items.peek().is_some() {
            self.go_on_in(clip);
            self.drawn.extend(items);
        }
    }

    /// Ends the clip that is open and starts `clip`, unless they are the same.
    fn go_on_in(&mut self, clip: Option<Bounds>) {
        if self.open == clip {
            return;
        }
        if self.open.is_some() {
            self.drawn.push(Drawn::PopClip);
        }
        if let Some((x, y, width, height)) = clip {
            // By its corners: a width would add its own rounding to that of the edge it leads to,
            // enough for viewers to draw a row of pixels past the clip.
            let (right, top) = (Pt(x.0 + width.0), Pt(y.0 + height.0));
            let mut edges = pdf::GraphicsPath::new(x, y);
            edges
                .line_to(x, top)
                .line_to(right, top)
                .line_to(right, y)
                .close();
            self.drawn.push(Drawn::PushClip(edges));
        }
        self.open = clip;
    }
}

/// The steps of `picture` drawn at `place` inside `visible`, cut to it by `cutter`, with what each
/// of its texts draws in `texts`; what the report then says of them and of the fonts of the texts
/// goes into the last.
fn steps<'t>(
    picture: &'t Metafile,
    place: &Place,
    texts: Vec<Text<'t>>,
    visible: Bounds,
    cutter: &mut Cutter<'t>,
    (notes, fonts): &mut (Notes, Vec<Said<'t>>),
) -> Result<Vec<Drawn>, Refused> {
    let mut texts = texts.into_iter();
    let (x, y, width, height) = visible;
    let edges = pdf::GraphicsPath::rect(x, y, width, height);
    let mut inside = Inside {
        drawn: vec![Drawn::PushClip(edges)],
        open: None,
    };
    let (mut thinned, mut other_corners) = (false, false);
    for step in picture.steps() {
        match step {
            Step::PushClip { path, rule, .. } => cutter.enter(path, fill_rule(*rule)),
            Step::PopClip => cutter.leave(),
            // One that the clips hide draws nothing.
            Step::Text(_) => {
                if let Some((text, mut said)) = texts.next() {
                    inside.draw(cutter.own(), text);
                    fonts.append(&mut said);
                }
            }
            Step::Fill {
                path, rule, color, ..
            } => {
                if !shown_whole(cutter, &place.around(path))? {
                    continue;
                }
                let path = cutter.fill(path, fill_rule(*rule))?;
                let fill = path.map(|path| Drawn::Fill(path, *color));
                inside.draw(cutter.own(), fill);
            }
            Step::Stroke { path, pen, .. } => {
                let width = place.width(pen);
                let pointed = pen.join == metafile::LineJoin::Miter;
                // As far as the line could show at its full width.
                let halves = if pointed { MITER_LIMIT } else { 1.0 };
                let Some(visible) = cutter.shown() else {
                    continue;
                };
                let ink = cutter.ink(path, width.min(MAX_LINE_WIDTH) / 2.0, pointed);
                if !shown_whole(cutter, &ink)? {
                    continue;
                }
                thinned |=
                    width > MAX_LINE_WIDTH && place.reaches(path, width / 2.0 * halves, visible);
                let lines = cutter.stroke(path, place.stroke(pen))?;
                // Where the picture's own limit is higher, a tip may show whose corner is past
                // the edge, of which nothing is left.
                let own = width.min(MAX_LINE_WIDTH) / 2.0 * pen.miter_limit;
                other_corners |= pointed
                    && pen.miter_limit != MITER_LIMIT
                    && (!lines.is_empty()
                        || pen.miter_limit > MITER_LIMIT && place.reaches(path, own, visible));
                let lines = lines.into_iter();
                let lines = lines.map(|(path, stroke)| Drawn::Stroke(path, stroke));
                inside.draw(cutter.own(), lines);
            }
            _ => {}
        }
    }
    inside.go_on_in(None);
    inside.drawn.push(Drawn::PopClip);
    if thinned {
        notes.add(ReportKind::ValueClamped, &Location::default(), too_thick());
    }
    if other_corners {
        unsupported(
            notes,
            format!(
                "pointed corners of lines in EMF and WMF pictures are cut off where they would be \
                 longer than {MITER_LIMIT} times the line's width, whatever other limit the \
                 picture sets"
            ),
        );
    }
    Ok(inside.drawn)
}

/// Whether what reaches no farther than `reach` shows, as far as the picture's clips of another
/// form than an upright rectangle go: wholly, or not at all. A picture of which one may hide a part
/// is not drawn.
fn shown_whole(cutter: &mut Cutter<'_>, reach: &Reached) -> Result<bool, Refused> {
    match cutter.left_of(reach)? {
        Left::Whole => Ok(true),
        Left::Nothing => Ok(false),
        Left::Unsure => Err(Refused::Clip),
    }
}

/// Where a picture's units are on the page.
struct Place {
    whole: Bounds,
    left: f64,
    top: f64,
    across: f64,
    down: f64,
}

impl Place {
    /// That of `picture`, stretched over the box `whole`; `None` for a box past all numbers.
    fn new(picture: &Metafile, (left, bottom, width, height): Bounds) -> Option<Self> {
        let place = Self {
            whole: (left, bottom, width, height),
            left: left.0,
            top: bottom.0 + height.0,
            across: width.0 / picture.width(),
            down: height.0 / picture.height(),
        };
        let numbers = [place.left, place.top, place.across, place.down];
        numbers.into_iter().all(f64::is_finite).then_some(place)
    }

    /// What `visible` leaves of the picture.
    fn cropped(&self, visible: Bounds) -> Cropped {
        Cropped::new(self.whole, visible)
    }

    /// `point` on the page.
    fn of(&self, point: metafile::Point) -> (f64, f64) {
        (
            self.left + point.x * self.across,
            self.top - point.y * self.down,
        )
    }

    /// Whether the box around `path` comes within `reach` of the box `visible`.
    fn reaches(&self, path: &metafile::Path, reach: f64, visible: Bounds) -> bool {
        self.around(path).comes_within(reach, visible)
    }

    /// The box around `path` on the page, with the points that bend its curves.
    fn around(&self, path: &metafile::Path) -> Reached {
        let mut reached = Reached::default();
        let mut add = |point: &metafile::Point| reached.add(self.of(*point));
        for segment in path.segments() {
            match segment {
                Segment::Move(to) | Segment::Line(to) => add(to),
                Segment::Curve(a, b, to) => [a, b, to].into_iter().for_each(&mut add),
                _ => {}
            }
        }
        reached
    }

    /// How long a unit of a line's width and dashes is on the page. A picture stretched more
    /// one way than the other gets lines of the width between: a hypothesis until a Word
    /// render, which could make them thicker in one direction.
    fn scale(&self) -> f64 {
        self.across.sqrt() * self.down.sqrt()
    }

    /// How wide `pen` is on the page.
    fn width(&self, pen: &metafile::Pen) -> f64 {
        pen.width * self.scale()
    }

    /// The line `pen` draws, at most [`MAX_LINE_WIDTH`] wide.
    fn stroke(&self, pen: &metafile::Pen) -> pdf::Stroke {
        let scale = self.scale();
        let stroke = pdf::Stroke::new(Pt(self.width(pen).clamp(0.0, MAX_LINE_WIDTH)), pen.color)
            .with_cap(match pen.cap {
                metafile::LineCap::Round => pdf::LineCap::Round,
                metafile::LineCap::Square => pdf::LineCap::Square,
                _ => pdf::LineCap::Butt,
            })
            .with_join(match pen.join {
                metafile::LineJoin::Round => pdf::LineJoin::Round,
                metafile::LineJoin::Bevel => pdf::LineJoin::Bevel,
                _ => pdf::LineJoin::Miter,
            });
        let dashes: Vec<Pt> = pen
            .dashes
            .iter()
            .map(|length| Pt((length * scale).clamp(0.0, PDF_LIMIT)))
            .collect();
        if dashes.iter().map(|length| length.0).sum::<f64>() < MIN_DASHES {
            return stroke;
        }
        stroke.with_dash(&dashes, Pt(0.0))
    }
}

/// The box around some points.
struct Reached {
    least: (f64, f64),
    most: (f64, f64),
}

impl Default for Reached {
    fn default() -> Self {
        Self {
            least: (f64::INFINITY, f64::INFINITY),
            most: (f64::NEG_INFINITY, f64::NEG_INFINITY),
        }
    }
}

impl Reached {
    fn add(&mut self, (x, y): (f64, f64)) {
        self.least = (self.least.0.min(x), self.least.1.min(y));
        self.most = (self.most.0.max(x), self.most.1.max(y));
    }

    /// The box with every edge `by` farther out.
    fn widened(self, by: f64) -> Self {
        Self {
            least: (self.least.0 - by, self.least.1 - by),
            most: (self.most.0 + by, self.most.1 + by),
        }
    }

    /// Whether the box comes within `reach` of `bounds`.
    fn comes_within(&self, reach: f64, (left, bottom, width, height): Bounds) -> bool {
        self.most.0 >= left.0 - reach
            && self.least.0 <= left.0 + width.0 + reach
            && self.most.1 >= bottom.0 - reach
            && self.least.1 <= bottom.0 + height.0 + reach
    }
}

fn fill_rule(rule: metafile::FillRule) -> pdf::FillRule {
    match rule {
        metafile::FillRule::NonZero => pdf::FillRule::Nonzero,
        _ => pdf::FillRule::EvenOdd,
    }
}

#[cfg(test)]
mod tests {
    use officewright_core::{Color, PageSize};

    use super::*;
    use crate::fonts::Fonts;
    use crate::ir::{Document, ImageData, ImageFormat};
    use crate::render::{Images, Links};
    use crate::testing::{book, emf, minimal};

    /// Selects the stock object `number`: 0 the white brush, 4 the black, 5 none, 7 the black
    /// pen, 8 none.
    fn stock(number: i32) -> [i32; 1] {
        [i32::MIN | number]
    }

    const SELECT: u32 = 37;
    const RECTANGLE: u32 = 43;
    /// The state is saved, and restored.
    const SAVE: (u32, &[i32]) = (33, &[]);
    const RESTORE: (u32, &[i32]) = (34, &[-1]);
    const CLIP: u32 = 30;
    const FONT: u32 = 82;
    const TEXT: u32 = 84;
    /// A colour gradient, which is not drawn.
    const GRADIENT: (u32, &[i32]) = (118, &[]);

    pub(super) fn ids<const N: usize>() -> [ImageId; N] {
        let mut document = Document::default();
        std::array::from_fn(|n| document.add_image(ImageData::new(ImageFormat::Emf, vec![n as u8])))
    }

    pub(super) fn bounds(left: f64, bottom: f64, width: f64, height: f64) -> Bounds {
        (Pt(left), Pt(bottom), Pt(width), Pt(height))
    }

    /// What the picture `file` draws in `whole` inside `visible`, a line for each item, in the
    /// test font alone; `None` for a grey box. With what the report says of the picture.
    pub(super) fn drawn(
        metafiles: &mut Metafiles,
        id: ImageId,
        file: &[u8],
        whole: Bounds,
        visible: Bounds,
    ) -> (Option<Vec<String>>, Vec<String>) {
        let book = book(vec![minimal()]);
        let (lines, notes, _) =
            drawn_with(Fonts::new(&book), metafiles, id, file, (whole, visible));
        (lines, notes)
    }

    /// [`drawn`] in these fonts, with what the report says of them. Everything drawn is put into
    /// a PDF, which takes no value past its limits.
    pub(super) fn drawn_with(
        mut fonts: Fonts<'_>,
        metafiles: &mut Metafiles,
        id: ImageId,
        file: &[u8],
        boxes: (Bounds, Bounds),
    ) -> (Option<Vec<String>>, Vec<String>, Vec<String>) {
        let (drawn, notes) = painted(&mut fonts, metafiles, id, file, boxes);
        let mut pdf = pdf::Document::new();
        let page = pdf.add_page(PageSize::A4).expect("a page");
        // The display list may have set one clip around the picture.
        let around = pdf::GraphicsPath::rect(Pt(0.0), Pt(0.0), Pt(500.0), Pt(500.0));
        page.push_clip(&around).expect("a clip");
        let mut lines = drawn.as_ref().map(|_| Vec::new());
        let round = |length: f64| (length * 1000.0).round() / 1000.0 + 0.0;
        for item in drawn.into_iter().flatten() {
            let line = match item {
                Drawn::Fill(path, color) => {
                    page.fill_path(&path, color).expect("a fill");
                    format!(
                        "fill {:?} {}{}",
                        path.fill_rule(),
                        outline(&path),
                        named(color)
                    )
                }
                Drawn::Stroke(path, stroke) => {
                    page.stroke_path(&path, &stroke).expect("a stroke");
                    let dashes = stroke.dash().iter();
                    let dashes: Vec<f64> = dashes.map(|length| round(length.0)).collect();
                    let (cap, join) = (stroke.cap(), stroke.join());
                    let width = round(stroke.width().0);
                    let mut line = format!("stroke {width} {dashes:?} ");
                    if stroke.dash_phase() != Pt(0.0) {
                        line += &format!("from {} ", round(stroke.dash_phase().0));
                    }
                    line + &format!("{cap:?} {join:?} {}", outline(&path))
                }
                Drawn::PushClip(path) => {
                    page.push_clip(&path).expect("a clip");
                    format!("clip {:?} {}", path.fill_rule(), outline(&path))
                }
                Drawn::PopClip => {
                    page.pop_clip().expect("a clip to end");
                    "end".to_owned()
                }
                Drawn::Glyphs(run) => {
                    page.draw_glyphs(&run).expect("glyphs");
                    let text: String = run.clusters().map(|(text, _)| text).collect();
                    let places = run.glyphs().iter();
                    let places: Vec<f64> = places.map(|at| round(at.x().0)).collect();
                    let (size, x, y) = (round(run.size().0), round(run.x().0), round(run.y().0));
                    let mut line = format!("text {text:?} {size} at {x} {y} {places:?}");
                    for (what, value, usual) in [
                        ("wide", run.horizontal_scale(), 1.0),
                        ("turned", run.rotation(), 0.0),
                        ("leaning", run.skew(), 0.0),
                        ("bolder", run.stroke().unwrap_or_default().0, 0.0),
                    ] {
                        // The last digits of a turn are not the same on every platform.
                        if round(value) != usual {
                            line += &format!(" {what} {}", round(value));
                        }
                    }
                    line + &named(run.color())
                }
                _ => panic!("a metafile draws paths and text only"),
            };
            lines.get_or_insert_default().push(line);
        }
        page.pop_clip()
            .expect("every clip of the picture has ended");
        pdf.to_bytes().expect("a PDF");
        let report = fonts.into_report();
        let report = report.iter().map(|entry| entry.message().to_owned());
        (lines, notes, report.collect())
    }

    /// The items that the picture `file` puts into the PDF, and what the report says of it.
    pub(super) fn painted(
        fonts: &mut Fonts<'_>,
        metafiles: &mut Metafiles,
        id: ImageId,
        file: &[u8],
        (whole, visible): (Bounds, Bounds),
    ) -> (Option<Vec<Drawn>>, Vec<String>) {
        let document = Document::default();
        let mut painter = Painter {
            document: &document,
            fonts,
            pdf_fonts: HashMap::new(),
            images: Images::default(),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        let drawn = metafiles.draw(id, file, whole, visible, &mut painter);
        let notes = painter.notes.entries.into_iter();
        (drawn, notes.map(|(_, _, message)| message).collect())
    }

    /// ` red`, and nothing for the other colours.
    fn named(color: Color) -> String {
        match (color.red(), color.green(), color.blue()) {
            (255, 0, 0) => " red".to_owned(),
            _ => String::new(),
        }
    }

    /// The numbers and operators of a path in one line.
    pub(super) fn outline(path: &pdf::GraphicsPath) -> String {
        let mut document = pdf::Document::new();
        document.set_compression(pdf::Compression::None);
        let page = document.add_page(PageSize::A4).expect("a page");
        page.push_clip(path).expect("a clip");
        let bytes = document.to_bytes().expect("a PDF");
        let text = String::from_utf8_lossy(&bytes);
        let path = text.split("stream\nq\n").nth(1).unwrap_or_default();
        let path = path.split("\nW").next().unwrap_or_default();
        path.replace('\n', " ")
    }

    /// What `file` draws in a frame of 50 by 40 pt with its lower left corner at 10, 20.
    fn in_frame(file: &[u8]) -> (Option<Vec<String>>, Vec<String>) {
        let frame = bounds(10.0, 20.0, 50.0, 40.0);
        let [id] = ids();
        drawn(&mut Metafiles::default(), id, file, frame, frame)
    }

    #[test]
    fn a_picture_fills_its_frame_each_way_and_is_cut_to_it() {
        // 100 units across become 50 pt and 200 units down 40: a black box from 20, 10 to
        // 60, 60 without an outline.
        let file = emf(
            100,
            200,
            &[
                (SELECT, &stock(4)),
                (SELECT, &stock(8)),
                (RECTANGLE, &[20, 10, 60, 60]),
            ],
        );
        let (lines, notes) = in_frame(&file);
        assert_eq!(
            lines.expect("a drawing"),
            [
                "clip Nonzero 10 20 50 40 re",
                "fill EvenOdd 20 58 m 40 58 l 40 48 l 20 48 l h",
                "end",
            ]
        );
        assert_eq!(notes, [""; 0]);
    }

    /// The lines of the drawing of `records` in a picture of 100 by 100 units in the frame of
    /// [`in_frame`], without the frame's own clip, and what the report says.
    fn inside(records: &[(u32, &[i32])]) -> (Vec<String>, Vec<String>) {
        let (lines, notes) = in_frame(&emf(100, 100, records));
        let mut lines = lines.expect("a drawing");
        assert_eq!(lines.remove(0), "clip Nonzero 10 20 50 40 re");
        assert_eq!(lines.pop().as_deref(), Some("end"));
        (lines, notes)
    }

    /// Creates the pen 1 of `style` and `width` with these dashes ([MS-EMF] 2.3.7.9): to be
    /// selected.
    fn pen(style: i32, width: i32, dashes: &[i32]) -> Vec<i32> {
        let mut pen = vec![1, 0, 0, 0, 0, style, width, 0, 0, 0, dashes.len() as i32];
        pen.extend(dashes);
        pen
    }

    const PEN: u32 = 95;
    /// A line across the picture in its middle: its bounds, two points and their halves.
    const LINE: (u32, &[i32]) = (87, &[0, 0, 99, 99, 2, 50 << 16, 50 << 16 | 100]);

    #[test]
    fn a_line_is_as_wide_as_the_scales_of_both_sides_make_it() {
        // 0.5 pt a unit across and 0.32 pt down: 0.4 pt between them.
        let frame = bounds(10.0, 20.0, 50.0, 32.0);
        let line = |style: i32, width: i32, dashes: &[i32]| {
            let pen = pen(style, width, dashes);
            let file = emf(100, 100, &[(PEN, &pen), (SELECT, &[1]), LINE]);
            let [id] = ids();
            let (lines, notes) = drawn(&mut Metafiles::default(), id, &file, frame, frame);
            assert_eq!(notes, [""; 0]);
            lines.expect("a drawing").remove(1)
        };
        let across = "10 36 m 60 36 l";
        // A geometric pen: solid, with round ends and corners; then with dashes, square ends
        // and bevelled corners, and with flat ends and mitred corners.
        assert_eq!(
            line(0x1_0000, 20, &[]),
            format!("stroke 8 [] Round Round {across}")
        );
        assert_eq!(
            line(0x1_1107, 5, &[10, 5]),
            format!("stroke 2 [4.0, 2.0] Square Bevel {across}")
        );
        assert_eq!(
            line(0x1_2200, 5, &[]),
            format!("stroke 2 [] Butt Miter {across}")
        );
        // Dashes nobody could see: none.
        let tiny = bounds(10.0, 20.0, 0.1, 0.1);
        let pen = pen(0x1_0007, 5, &[10, 5]);
        let file = emf(100, 100, &[(PEN, &pen), (SELECT, &[1]), LINE]);
        let [id] = ids();
        let (lines, _) = drawn(&mut Metafiles::default(), id, &file, tiny, tiny);
        let line = lines.expect("a drawing").remove(1);
        assert!(line.starts_with("stroke 0.005 [] "), "{line}");
    }

    #[test]
    fn a_line_thicker_or_with_longer_dashes_than_a_pdf_holds_is_made_to_fit() {
        // A unit of a line is the root of 0.5 by 0.4 pt long.
        let line = |style: i32, width: i32, dashes: &[i32]| {
            let pen = pen(style, width, dashes);
            inside(&[(PEN, &pen), (SELECT, &[1]), LINE])
        };
        let (lines, notes) = line(0x1_0007, 5, &[100_000, 5]);
        assert!(lines[0].starts_with("stroke 2.236 [32767.0, 2.236] "));
        assert_eq!(notes, [""; 0]);
        let (lines, notes) = line(0x1_0000, 20_000, &[]);
        assert!(lines[0].starts_with("stroke 4095.875 [] "), "{lines:?}");
        assert_eq!(notes, [too_thick()]);
        // One that would show only at its full width, and one that would not show even so.
        for (y, notes) in [(10_000, vec![too_thick()]), (30_000, Vec::new())] {
            let pen = pen(0x1_0000, 20_000, &[]);
            let level = [0, 0, 99, 99, 2, y << 16, y << 16 | 100];
            let drawn = inside(&[(PEN, &pen), (SELECT, &[1]), (87, &level)]);
            assert_eq!(drawn.1, notes, "{y}");
        }
    }

    #[test]
    fn a_limit_for_pointed_corners_that_the_pdf_does_not_have_is_reported() {
        let mitred = 0x1_2200;
        for (style, limit, x, reported) in [
            (mitred, Some(2), 50, true),
            (mitred, Some(20), 50, true),
            // The limit a PDF has, set and by default.
            (mitred, Some(10), 50, false),
            (mitred, None, 50, false),
            // No pointed corners, and a line that does not show.
            (0x1_0200, Some(2), 50, false),
            (0x1_1200, Some(2), 50, false),
            (mitred, Some(2), 500, false),
        ] {
            let limit = limit.map(|limit| [limit]);
            let pen = pen(style, 5, &[]);
            let at = |x: i32, y: i32| y << 16 | x;
            let corner = [0, 0, 99, 99, 3, at(x, 90), at(x, 10), at(x + 9, 90)];
            let mut records: Vec<(u32, &[i32])> = Vec::new();
            records.extend(limit.iter().map(|limit| (58, &limit[..])));
            records.extend([(PEN, &pen[..]), (SELECT, &[1]), (87, &corner)]);
            let (_, notes) = inside(&records);
            let named = notes.iter().any(|note| note.starts_with("pointed corners"));
            assert_eq!((named, notes.len()), (reported, usize::from(reported)));
        }
        // A corner 6 pt past the edge that would come to a point 62 pt before it with the limit
        // of the picture: nothing of it is there.
        let (whole, left) = (
            bounds(0.0, 0.0, 100.0, 100.0),
            bounds(0.0, 0.0, 50.0, 100.0),
        );
        let pen = pen(mitred, 8, &[]);
        let at = |x: i32, y: i32| y << 16 | x;
        for (limit, x, reported) in [(30, 56, 1), (10, 56, 0), (12, 99, 0)] {
            let corner = [0, 0, 99, 99, 3, at(x + 34, 48), at(x, 50), at(x + 34, 52)];
            let set: [(u32, &[i32]); 4] =
                [(58, &[limit]), (PEN, &pen), (SELECT, &[1]), (87, &corner)];
            let [id] = ids();
            let file = emf(100, 100, &set);
            let (lines, notes) = drawn(&mut Metafiles::default(), id, &file, whole, left);
            assert_eq!(lines.map(|lines| lines.len()), Some(2), "{limit}");
            assert_eq!(notes.len(), reported, "{limit}: {notes:?}");
        }
    }

    #[test]
    fn a_fill_keeps_its_fill_rule_and_a_clip_is_its_box() {
        for (mode, rule) in [(1, "EvenOdd"), (2, "Nonzero")] {
            let (lines, notes) = inside(&[
                (SELECT, &stock(8)),
                (19, &[mode]),
                // A path is begun, ended and made the clip.
                (59, &[]),
                (RECTANGLE, &[0, 0, 50, 50]),
                (60, &[]),
                (67, &[1]),
                (RECTANGLE, &[0, 0, 100, 100]),
            ]);
            assert_eq!(notes, [""; 0]);
            let square = "10 40 m 10 60 l 35 60 l 35 40 l h";
            let cut = "35 60 m 35 40 l 10 40 l 10 60 l h";
            assert_eq!(
                lines,
                [
                    format!("clip Nonzero {square}"),
                    format!("fill {rule} {cut}"),
                    "end".to_owned()
                ]
            );
        }
    }

    #[test]
    fn a_clip_beside_what_shows_hides_all_that_is_drawn_in_it() {
        // The left half of the picture shows, and the first clip is in its right half, with
        // another one inside; what is drawn after it shows.
        let (whole, frame) = (
            bounds(10.0, 20.0, 100.0, 40.0),
            bounds(10.0, 20.0, 50.0, 40.0),
        );
        let (upright, leaning) = (1.0_f32.to_bits() as i32, 0.1_f32.to_bits() as i32);
        let leaning = [upright, leaning, 0, upright, 0, 0];
        let text = [
            0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 76, 0, 0, 0, 0, 0, 0, 'A' as i32,
        ];
        let records: [(u32, &[i32]); 14] = [
            (SELECT, &stock(8)),
            (18, &[1]),
            SAVE,
            (CLIP, &[60, 0, 90, 100]),
            (RECTANGLE, &[0, 0, 100, 100]),
            SAVE,
            (35, &leaning),
            (CLIP, &[0, 0, 50, 50]),
            (RECTANGLE, &[0, 0, 100, 100]),
            (TEXT, &text),
            RESTORE,
            (RECTANGLE, &[0, 0, 100, 100]),
            RESTORE,
            (RECTANGLE, &[0, 0, 20, 100]),
        ];
        let file = emf(100, 100, &records);
        let [id] = ids();
        let (lines, notes) = drawn(&mut Metafiles::default(), id, &file, whole, frame);
        assert_eq!(notes, [""; 0]);
        assert_eq!(
            lines.expect("a drawing"),
            [
                "clip Nonzero 10 20 50 40 re",
                "fill EvenOdd 10 60 m 30 60 l 30 20 l 10 20 l h",
                "end",
            ]
        );
    }

    #[test]
    fn clips_nest_deeper_than_a_pdf_has_room_for() {
        // Two clips, the second after a quarter turn of the picture.
        let quarter = [
            0,
            1.0_f32.to_bits() as i32,
            (-1.0_f32).to_bits() as i32,
            0,
            0,
            0,
        ];
        let transform: (u32, &[i32]) = (35, &quarter);
        let turned = [
            SAVE,
            (CLIP, &[10, 10, 90, 90]),
            transform,
            (CLIP, &[0, -100, 50, 0]),
            (RECTANGLE, &[0, -100, 100, 0]),
            RESTORE,
            (SELECT, &stock(8)),
            (SELECT, &stock(4)),
            (RECTANGLE, &[0, 0, 10, 10]),
        ];
        let (lines, notes) = inside(&turned);
        assert_eq!(notes, [""; 0]);
        let kinds: Vec<_> = lines
            .iter()
            .map(|line| line.split(' ').next().unwrap_or_default())
            .collect();
        // The outline of the first rectangle is where the clips leave nothing of it.
        assert_eq!(kinds, ["clip", "fill", "end", "fill"], "{lines:?}");

        // Each clip leans a little more than the one before, so none joins another.
        for deep in [1, 2 * pdf::Page::MAX_CLIPS] {
            let one = 1.0_f32.to_bits() as i32;
            let leaning: Vec<[i32; 6]> = (0..deep)
                .map(|n| [one, (n as f32 / 1000.0).to_bits() as i32, 0, one, 0, 0])
                .collect();
            let mut records: Vec<(u32, &[i32])> = Vec::new();
            for transform in &leaning {
                records.extend([(35, &transform[..]), (CLIP, &[10, 10, 90, 90])]);
            }
            records.push((RECTANGLE, &[45, 40, 55, 50]));
            let (lines, notes) = inside(&records);
            let count = |what: &str| lines.iter().filter(|line| line.starts_with(what)).count();
            assert_eq!((count("clip"), count("end")), (1, 1), "{lines:?}");
            assert_eq!((count("fill"), count("stroke")), (1, 1));
            assert_eq!(notes, [""; 0]);
        }
    }

    #[test]
    fn what_a_crop_cuts_off_is_not_drawn() {
        // The left half of the picture shows, in the frame; the whole reaches past it.
        let (whole, frame) = (
            bounds(10.0, 20.0, 100.0, 40.0),
            bounds(10.0, 20.0, 50.0, 40.0),
        );
        let file = emf(
            100,
            100,
            &[
                (SELECT, &stock(8)),
                (RECTANGLE, &[0, 0, 20, 100]),
                (RECTANGLE, &[40, 0, 60, 100]),
                (RECTANGLE, &[60, 0, 100, 100]),
                (SELECT, &stock(7)),
                (SELECT, &stock(5)),
                (RECTANGLE, &[70, 0, 100, 100]),
            ],
        );
        let [id] = ids();
        let (lines, notes) = drawn(&mut Metafiles::default(), id, &file, whole, frame);
        assert_eq!(notes, [""; 0]);
        assert_eq!(
            lines.expect("a drawing"),
            [
                "clip Nonzero 10 20 50 40 re",
                "fill EvenOdd 10 60 m 30 60 l 30 20 l 10 20 l h",
                "fill EvenOdd 60 60 m 60 20 l 50 20 l 50 60 l h",
                "end",
            ]
        );
    }

    #[test]
    fn what_is_not_drawn_is_named_and_a_picture_of_nothing_else_is_a_grey_box() {
        let (lines, notes) = inside(&[GRADIENT, (RECTANGLE, &[0, 0, 10, 10])]);
        assert_eq!(lines.len(), 2);
        let gradients = "colour gradients in EMF and WMF pictures are not drawn";
        assert_eq!(notes, [gradients]);

        let (lines, notes) = in_frame(&emf(100, 100, &[GRADIENT]));
        assert_eq!(lines, None);
        assert_eq!(
            notes,
            [
                gradients,
                "EMF and WMF pictures that hold only what is not drawn are drawn as grey boxes",
            ]
        );
        // A picture that holds nothing shows nothing.
        let (lines, notes) = in_frame(&emf(100, 100, &[]));
        assert_eq!((lines.map(|lines| lines.len()), notes.len()), (Some(2), 0));

        // One that cannot be read, asked for twice, is read once and named each time.
        let mut metafiles = Metafiles::default();
        let [id] = ids();
        let frame = bounds(0.0, 0.0, 10.0, 10.0);
        let (lines, notes) = drawn(&mut metafiles, id, b"no picture", frame, frame);
        assert_eq!(lines, None);
        assert!(notes.concat().contains("cannot be read"), "{notes:?}");
        let again = drawn(&mut metafiles, id, &emf(1, 1, &[]), frame, frame);
        assert_eq!(again, (None, notes));
    }

    #[test]
    fn a_picture_whose_text_cannot_be_drawn_is_a_grey_box_whatever_else_it_holds() {
        const BOX: (u32, &[i32]) = (RECTANGLE, &[0, 0, 10, 10]);
        // The text's own background is left out, unless a picture says otherwise.
        const CLEAR: (u32, &[i32]) = (18, &[1]);
        const OPAQUE: (u32, &[i32]) = (18, &[2]);
        // One character, by the start of its text and its place in the record.
        let text = |ch: char| {
            [
                0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 76, 0, 0, 0, 0, 0, 0, ch as i32,
            ]
        };
        // The test font has no B.
        let (letter, space) = (text('B'), text(' '));
        let (letter, space) = ((TEXT, &letter[..]), (TEXT, &space[..]));
        // A font of 10 units, underlined or struck out, selected.
        let font = |lines: i32| {
            let mut font = [0; 24];
            (font[0], font[1], font[5], font[6]) = (1, -10, 400, lines);
            font
        };
        let (under, through) = (font(1 << 8), font(1 << 16));
        let (under, through) = ((FONT, &under[..]), (FONT, &through[..]));
        let select = (SELECT, &[1][..]);
        // A path around the text, which its letters would be a part of.
        let (begin, end) = ((59, &[][..]), (60, &[][..]));

        let missing = "no font has some of its characters of the Latin script";
        let path = "some of it cannot be read, is mirrored or is part of a path";
        for (records, why) in [
            (&[CLEAR, BOX, letter][..], missing),
            (&[CLEAR, letter, GRADIENT, BOX], missing),
            (&[CLEAR, letter], missing),
            (&[CLEAR, BOX, begin, letter, end], path),
        ] {
            let grey_box = (None, vec![without_text(why)]);
            assert_eq!(in_frame(&emf(100, 100, records)), grey_box, "{records:?}");
        }
        let symbol = font(2 << 24);
        // Spaces are drawn with their background and the lines under and through them, or not at
        // all.
        for (records, count) in [
            (&[OPAQUE, BOX, space][..], 4),
            (&[CLEAR, BOX, under, select, space], 4),
            (&[CLEAR, BOX, through, select, space], 4),
            (&[CLEAR, BOX, space], 2),
            // The space of a symbol font.
            (&[CLEAR, BOX, (FONT, &symbol), select, space], 2),
        ] {
            let (lines, notes) = inside(records);
            assert_eq!(
                (lines.len(), notes.len()),
                (count, 0),
                "{lines:?} {notes:?}"
            );
        }
        // A picture of a text alone holds something that is drawn, whatever else is not.
        let (letter, clear) = (text('A'), [CLEAR, GRADIENT]);
        let (lines, notes) = inside(&[clear[0], clear[1], (TEXT, &letter)]);
        assert_eq!((lines.len(), notes.len()), (1, 1), "{lines:?} {notes:?}");
        let (lines, notes) = in_frame(&emf(100, 100, &[CLEAR, GRADIENT, space]));
        assert_eq!((lines, notes.len()), (None, 2));
    }

    #[test]
    fn every_omission_has_a_message_that_names_the_pictures() {
        for omission in [
            Omission::Text,
            Omission::Bitmaps,
            Omission::Patterns,
            Omission::Gradients,
            Omission::Clips,
            Omission::Mixing,
            Omission::EmfPlus,
            Omission::Damaged,
            Omission::Other,
        ] {
            let message = left_out_of_it(omission);
            assert!(message.contains("EMF and WMF pictures"), "{message}");
        }
    }

    /// Two boxes, filled and not outlined: ten segments in two paths.
    const BOXES: [(u32, &[i32]); 3] = [
        (SELECT, &[i32::MIN | 8]),
        (RECTANGLE, &[0, 0, 10, 10]),
        (RECTANGLE, &[20, 20, 30, 30]),
    ];
    const COST: usize = 10 + 2 * PATH_COST;

    #[test]
    fn paths_and_texts_cost_what_drawing_them_takes() {
        let frame = bounds(0.0, 0.0, 10.0, 10.0);
        let pen = pen(0x1_0007, 5, &[10, 5, 20, 5]);
        let dashed = [(PEN, &pen[..]), (SELECT, &[1]), LINE];
        let clipped = [&[(CLIP, &[10, 10, 90, 90][..])], &BOXES[..]].concat();
        // Two spaces that show nothing, on no background.
        let spaces = [
            0, 0, 0, 0, 1, 0, 0, 0, 0, 2, 76, 0, 0, 0, 0, 0, 0, 0x20_0020,
        ];
        let spaces = [&[(18, &[1][..]), (TEXT, &spaces[..])], &BOXES[..]].concat();
        // A line of one curve from the corner, with 16-bit points.
        let curve: [(u32, &[i32]); 1] = [(85, &[0, 0, 99, 99, 4, 0, 50, 50 << 16, 50 << 16 | 50])];
        for (records, cost) in [
            (&BOXES[..], COST),
            (&dashed, 2 + 4 + PATH_COST),
            (&curve, 1 + 3 + PATH_COST),
            (&clipped, 5 + PATH_COST + COST),
            (&spaces, 2 * CHARACTER_COST + PATH_COST + COST),
        ] {
            let mut metafiles = Metafiles::default();
            let [id] = ids();
            let file = emf(100, 100, records);
            for times in 1..=2 {
                drawn(&mut metafiles, id, &file, frame, frame);
                assert_eq!(metafiles.left, MAX_COST - times * cost);
            }
        }
    }

    #[test]
    fn the_pictures_of_a_layout_pass_cost_so_much_at_most() {
        let [first, second] = ids();
        let frame = bounds(0.0, 0.0, 10.0, 10.0);
        let (file, empty) = (emf(100, 100, &BOXES), emf(100, 100, &[]));
        let grey_box = (None, vec![too_many()]);
        // What the first leaves is enough to read the second, or not even that.
        for most in [2 * COST - 1, COST + 1] {
            let mut metafiles = Metafiles::allowing(most);
            let mut draw = |id, file: &[u8]| {
                let drawn = drawn(&mut metafiles, id, file, frame, frame);
                (drawn, metafiles.left)
            };
            let ((lines, notes), left) = draw(first, &file);
            assert_eq!((lines.map(|lines| lines.len()), notes.len()), (Some(4), 0));
            assert_eq!(left, most - COST);
            // Neither another picture nor the same again; the pass reads neither again, or
            // it would draw the empty picture.
            for (id, file) in [(second, &file), (second, &empty), (first, &empty)] {
                assert_eq!(draw(id, file), (grey_box.clone(), left));
            }
            // Another pass has all the room again, and draws what the one before did not.
            metafiles.start_pass();
            let (lines, notes) = drawn(&mut metafiles, second, &file, frame, frame);
            assert_eq!((lines.map(|lines| lines.len()), notes.len()), (Some(4), 0));
            assert_eq!(metafiles.left, most - COST);
        }
        // One past all the room is never read again, and leaves it to the others.
        let mut metafiles = Metafiles::allowing(COST - 1);
        for _ in 0..2 {
            metafiles.start_pass();
            for file in [&file, &empty] {
                let refused = drawn(&mut metafiles, first, file, frame, frame);
                assert_eq!(refused, grey_box);
                assert!(metafiles.read[&first].metafile.is_none());
            }
            assert_eq!(metafiles.left, COST - 1);
        }
    }

    #[test]
    fn a_picture_enlarged_past_all_numbers_is_a_grey_box() {
        let [id] = ids();
        let file = emf(1, 1, &[(RECTANGLE, &[0, 0, 1, 1])]);
        let frame = bounds(0.0, 0.0, 10.0, 10.0);
        let mut metafiles = Metafiles::default();
        let endless = bounds(0.0, 0.0, f64::INFINITY, 10.0);
        let (lines, notes) = drawn(&mut metafiles, id, &file, endless, frame);
        assert_eq!((lines, notes), (None, vec![ENLARGED.to_owned()]));
        // One that numbers hold is drawn, whatever its size.
        let huge = bounds(0.0, 0.0, 1e300, 1e300);
        let (lines, _) = drawn(&mut metafiles, id, &file, huge, frame);
        assert_eq!(lines.map(|lines| lines.len()), Some(4));
    }

    /// ExtSelectClipRgn with a region of one box ([MS-EMF] 2.3.2.2), by this mode.
    fn region(mode: i32, sides: [i32; 4]) -> (u32, Vec<i32>) {
        let mut data = vec![48, mode, 32, 1, 1, 16, 0, 0, 100, 100];
        data.extend(sides);
        (75, data)
    }

    /// SelectClipPath with a triangle, by this mode.
    fn path_clip(mode: i32) -> Vec<(u32, Vec<i32>)> {
        let corners = [(27, [0, 0]), (54, [90, 0]), (54, [0, 90])];
        let mut records = vec![(59, vec![])];
        records.extend(corners.map(|(kind, at)| (kind, at.to_vec())));
        records.extend([(61, vec![]), (60, vec![]), (67, vec![mode])]);
        records
    }

    #[test]
    fn a_picture_with_a_clip_that_is_not_followed_is_a_grey_box() {
        let clip = || (CLIP, vec![0, 0, 90, 60]);
        // Below all of the clips, but for those that leave everything.
        let hidden = || (RECTANGLE, vec![30, 90, 50, 95]);
        let read = |records: Vec<(u32, Vec<i32>)>| {
            let records: Vec<(u32, &[i32])> = records.iter().map(|(k, n)| (*k, &n[..])).collect();
            in_frame(&emf(100, 100, &records))
        };
        let grey = (None, vec![left_out_of_it(Omission::Clips)]);
        let all = [0, 0, 100, 100];
        for records in [
            // Joined with what there is: RGN_OR and RGN_XOR.
            vec![clip(), region(2, [0, 60, 10, 70]), hidden()],
            vec![clip(), region(3, [0, 60, 10, 70]), hidden()],
            // The outside of a path by the winding rule.
            [vec![(19, vec![2])], path_clip(4), vec![hidden()]].concat(),
            // One more than are followed at one time.
            [vec![path_clip(1); 65].concat(), vec![hidden()]].concat(),
            // What seems to hide nothing is one too: all of the picture joined to a clip or to
            // none, a clip that another takes away before anything is drawn, and one after which
            // nothing is.
            vec![clip(), region(2, all), hidden()],
            vec![region(2, all), hidden()],
            vec![region(2, all), (75, vec![0, 5]), hidden()],
            vec![hidden(), region(3, all)],
        ] {
            assert_eq!(read(records.clone()), grey, "{records:?}");
        }
        // Clips that are followed: a part of a region, a region alone, 64 paths and none.
        for (records, lines) in [
            (vec![clip(), region(1, all), hidden()], 0),
            (vec![clip(), region(5, all), hidden()], 2),
            (
                [vec![path_clip(1); 64].concat(), vec![hidden()]].concat(),
                0,
            ),
            (vec![clip(), (75, vec![0, 5]), hidden()], 2),
        ] {
            let (drawn, notes) = read(records.clone());
            assert_eq!(notes, [""; 0], "{records:?}");
            let drawn = drawn.expect("a drawing");
            let shapes = drawn
                .iter()
                .filter(|l| l.starts_with("fill") || l.starts_with("stroke"));
            assert_eq!(shapes.count(), lines, "{records:?}: {drawn:?}");
        }
    }

    #[test]
    fn a_wmf_picture_with_a_region_as_its_clip_is_a_grey_box() {
        // A picture of 100 by 100 units, 1,440 in an inch ([MS-WMF] 2.3.2.3).
        let wmf = |records: &[(u16, &[i16])]| {
            let mut file = vec![0xCDD7_u16 as i16, 0x9AC6_u16 as i16];
            file.extend([0, 0, 0, 100, 100, 1440, 0, 0, 0]);
            file.extend([1, 9, 0x300, 0, 0, 0, 0, 0, 0]);
            for (kind, numbers) in records.iter().chain([&(0, &[][..])]) {
                file.extend([numbers.len() as i16 + 3, 0, *kind as i16]);
                file.extend(*numbers);
            }
            let bytes = file.iter().flat_map(|number| number.to_le_bytes());
            in_frame(&bytes.collect::<Vec<u8>>())
        };
        // CreateRegion, SelectClipRegion of the object 0, and Rectangle.
        let region: (u16, &[i16]) = (0x06FF, &[0; 11]);
        let clip: (u16, &[i16]) = (0x012C, &[0]);
        let shape: (u16, &[i16]) = (0x041B, &[95, 50, 90, 30]);
        assert_eq!(
            wmf(&[region, clip, shape]),
            (None, vec![left_out_of_it(Omission::Clips)])
        );
        // Without a region the record takes the clip away.
        let (lines, notes) = wmf(&[clip, shape]);
        assert_eq!((lines.map(|lines| lines.len()), notes), (Some(4), vec![]));
    }

    #[test]
    fn a_picture_that_is_a_grey_box_for_two_reasons_has_both_in_the_report() {
        // A text of the numbers of glyphs, which are not read.
        let mut glyphs = vec![0, 0, 0, 0, 1, 0, 0, 5, 5, 1, 76, 0x10, 0, 0, 0, 0, 0];
        glyphs.push(0x41);
        let (kind, joined) = region(2, [0, 0, 100, 100]);
        assert_eq!(
            in_frame(&emf(100, 100, &[(TEXT, &glyphs), (kind, &joined)])),
            (
                None,
                vec![
                    left_out_of_it(Omission::Text),
                    left_out_of_it(Omission::Clips)
                ]
            )
        );
    }
}
