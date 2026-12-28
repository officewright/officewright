//! The text of EMF and WMF pictures, in the fonts of the document as the text around the
//! picture is: the picture says which font it asks for, how large, and where each text stands.
//!
//! A glyph for each character, as GDI puts them, without the ligatures and the kerning of the
//! font. No reference of Word shows such text yet: what follows neither from [MS-EMF],
//! [MS-WMF] nor from the documentation of GDI is a hypothesis until a Word render (#898).

use std::sync::Arc;

use officewright_core::Pt;
use officewright_font::{FaceId, FontFace, GlyphId};
use officewright_metafile::{self as metafile, FontSize, Metafile, Step, TextAlign, TextOrigin};
use officewright_pdf as pdf;
use unicode_script::{Script, UnicodeScript};

use super::super::{
    Bounds, Drawn, PDF_LIMIT, Painter, SYNTHETIC_BOLD_STROKE, SYNTHETIC_ITALIC_SKEW,
};
use super::cut::{Cropped, Cutter, Left, TooMany, shape};
use super::{Notes, Place, Reached, Refused, fill_rule, shown_whole, shows};
use crate::display::{Decoration, decoration};
use crate::fonts::{Choice, PictureFont};
use crate::ir::FontDesign;
use crate::itemize::{attaches, right_to_left};
use crate::lines::default_ignorable;
use crate::report::Location;
use crate::symbol::SymbolFont;

/// The least weight that is drawn in a bold face, that of FW_SEMIBOLD: a hypothesis.
const BOLD: u16 = 600;

/// How much narrower and wider than their own shapes glyphs are drawn at the most: what a PDF
/// glyph run takes.
const SCALES: (f64, f64) = (0.01, 10.0);

/// The share of a line's height above the baseline in a font without metrics of its own.
const ASCENT: f64 = 0.8;

/// How far in points a letter comes into what shows before it counts as seen: one that only
/// touches its edge is not.
const SEEN: f64 = 0.001;

/// Why a text cannot be drawn, for the report.
type Why = String;

/// What shows of a picture where a text is.
#[derive(Clone, Copy)]
struct Shown {
    /// The box around it.
    visible: Bounds,
    /// The same, without an end where the picture ends by itself.
    cropped: Cropped,
}

/// A character of a text and where it is, in points along the line from its start.
struct Letter<'t> {
    /// What the PDF gives as its text.
    character: char,
    glyph: GlyphId,
    x: f64,
    /// How wide it is in its font.
    width: f64,
    /// Which of the line's faces has the glyph.
    face: usize,
    /// What the report says of its font if it is drawn.
    said: Vec<Said<'t>>,
}

impl Letter<'_> {
    /// Whether it stands on the letter before it, over which it is drawn. A soft hyphen is
    /// drawn as a hyphen, and stands on nothing.
    fn is_mark(&self) -> bool {
        self.width <= 0.0 || attaches(self.character) && self.character != '\u{AD}'
    }
}

/// A text set in its font.
struct Line<'t> {
    letters: Vec<Letter<'t>>,
    faces: Vec<Choice>,
    /// How far its end is from its start, and the leftmost and rightmost points between.
    length: f64,
    least: f64,
    most: f64,
}

/// How `ch` of a text is drawn.
struct Found<'t> {
    /// What the PDF gives as its text, its glyph and the face that has it; `None` for a
    /// character that shows nothing.
    glyph: Option<(char, GlyphId, Choice)>,
    /// The font's own width of it, in ems.
    width: f64,
    said: Vec<Said<'t>>,
}

/// A font as large as a text asks for, in points.
struct Sized {
    size: f64,
    /// How much wider than its own shapes its glyphs are drawn.
    scale: f64,
    /// Its line above and below the baseline.
    ascent: f64,
    descent: f64,
}

/// The ink of a glyph from where it stands, in points along the line and up from it: its least
/// and its greatest point.
type Ink = ((f64, f64), (f64, f64));

/// What shows of a letter, or of one with the marks on it: the most of what does of each.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Seen {
    Nothing,
    /// Its place, but it has no ink, as a space.
    Blank,
    /// Some of its place, and the font does not say where in it its ink is.
    Perhaps,
    /// Some of its ink.
    Ink,
    /// Maybe a part: a clip that is no upright rectangle runs through its place.
    Cut,
}

/// What a text draws, and what the report says of its fonts if it is.
pub(super) type Text<'t> = (Vec<Drawn>, Vec<Said<'t>>);

/// What the report says of the fonts of a text once it is drawn.
#[derive(Clone)]
pub(super) enum Said<'t> {
    Substituted(Arc<PictureFont>),
    /// Symbols of this family are drawn as Unicode characters.
    Symbols(&'t str),
    /// This character of text in the family is drawn in another face, and whether the family's
    /// own font has it but not all of its script.
    Other(&'t str, FaceId, char, bool),
}

impl Said<'_> {
    /// Whether it names the font that `other`, of the same text, does.
    fn names(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Symbols(_), Self::Symbols(_)) => true,
            (Self::Other(_, face, _, some), Self::Other(_, other, _, others)) => {
                (face, some) == (other, others)
            }
            _ => false,
        }
    }
}

impl Painter<'_, '_, '_> {
    /// What each text of `picture` at `place` draws of what `cutter` and the clips it is in leave
    /// of it, and what the painter noted of the files of their fonts; or why one that shows cannot
    /// be drawn. Nothing of it is in the report yet: that is for [`report`](Self::report).
    pub(super) fn texts<'t>(
        &mut self,
        picture: &'t Metafile,
        place: &Place,
        cutter: &mut Cutter<'t>,
    ) -> Result<(Vec<Text<'t>>, Notes), Refused> {
        let before = std::mem::take(&mut self.notes);
        let drawn = self.drawn_texts(picture, place, cutter);
        let noted = std::mem::replace(&mut self.notes, before);
        drawn.map(|drawn| (drawn, noted))
    }

    /// Puts into the report what is `said` of the fonts of the texts that are in the PDF, and what
    /// was `noted` of the files of the fonts.
    pub(super) fn report(&mut self, said: Vec<Said<'_>>, noted: Notes) {
        for (kind, location, message) in noted.entries {
            self.notes.add(kind, &location, message);
        }
        let here = Location::default();
        for said in said {
            match said {
                Said::Substituted(font) => self.fonts.report_picture_font(&font),
                Said::Symbols(family) => self.fonts.report_symbols(family, &here),
                Said::Other(family, face, ch, true) => {
                    self.fonts.report_script(family, face, ch, &here);
                }
                Said::Other(family, face, ch, false) => {
                    self.fonts.report_fallback(family, face, ch, &here);
                }
            }
        }
    }

    fn drawn_texts<'t>(
        &mut self,
        picture: &'t Metafile,
        place: &Place,
        cutter: &mut Cutter<'t>,
    ) -> Result<Vec<Text<'t>>, Refused> {
        let texts = picture.steps().iter().filter_map(|step| match step {
            Step::Text(text) => Some(&**text),
            _ => None,
        });
        let mut after = texts.skip(1);
        let mut all = Vec::new();
        // Where the text before ended.
        let mut end = Ok(None);
        for step in picture.steps() {
            let text = match step {
                Step::Text(text) => &**text,
                Step::PushClip { path, rule, .. } => {
                    cutter.enter(path, fill_rule(*rule));
                    continue;
                }
                Step::PopClip => {
                    cutter.leave();
                    continue;
                }
                _ => continue,
            };
            let goes_on = after.next().is_some_and(|next| next.follows);
            let at = match end {
                Ok(at) => at,
                Err(_) if !text.follows => None,
                Err(why) if shows(text) => return Err(why),
                // Nothing to see at a place that is not known, where another may go on.
                Err(_) => {
                    all.push(Text::default());
                    continue;
                }
            };
            let at = at.filter(|_| text.follows).unwrap_or(place.of(text.at));
            let mut drawn = Text::default();
            end = Ok(None);
            let shown = cutter.shown().map(|visible| Shown {
                visible,
                cropped: place.cropped(visible),
            });
            if let Some(lie) = Lie::new(text, place, at).filter(|_| goes_on || shows(text)) {
                match self.text(text, &lie, (shown, &mut *cutter), &mut drawn) {
                    // One that does not show takes nothing away, unless another goes on where
                    // it would have ended.
                    Err((why, false)) => end = Err(why),
                    Err((why, true)) => return Err(why),
                    Ok(ended) => end = Ok(Some(ended)),
                }
            }
            all.push(drawn);
        }
        Ok(all)
    }

    /// Draws `text` where it lies and says where it ends: at its right end, or at its left one
    /// when it is placed by the right. Else why it cannot be drawn, and whether it would show;
    /// `shown` is `None` when the clips it is in leave nothing.
    fn text<'t>(
        &mut self,
        text: &'t metafile::Text,
        lie: &Lie,
        (shown, cutter): (Option<Shown>, &mut Cutter<'_>),
        (drawn, said): &mut Text<'t>,
    ) -> Result<(f64, f64), (Refused, bool)> {
        let (family, design) = family(&text.font);
        let (bold, italic) = (text.font.weight >= BOLD, text.font.italic);
        let font = self.fonts.for_picture(family, bold, italic, design);
        // Without a font for the family, not even a fallback, one that has its characters.
        let face = font.choice.face.or_else(|| {
            let mut characters = text.text.chars();
            characters.find_map(|ch| {
                let found = self.letter(ch, (family, &font));
                found.ok()?.glyph?.2.face
            })
        });
        let face = face.and_then(|face| self.fonts.face(face));
        let sized = Sized::new(text, face.as_ref().map(|face| face.face()), lie);
        let (line, trouble) = self.line(text, (family, &font), &sized, lie);
        let left = match text.align {
            TextAlign::Center => -line.length / 2.0,
            TextAlign::Right => -line.length,
            _ => 0.0,
        };
        let baseline = match text.origin {
            TextOrigin::Baseline => 0.0,
            TextOrigin::Bottom => sized.descent,
            _ => -sized.ascent,
        };
        let low = (left + line.least, baseline - sized.descent);
        let high = (left + line.most, baseline + sized.ascent);
        let too = |size: &str| {
            let (least, most) = (pdf::Font::MIN_SIZE.0, pdf::Font::MAX_SIZE.0);
            format!("some of it is {size} than fonts of {least} to {most} pt, those of a PDF")
        };
        let trouble = if sized.size < pdf::Font::MIN_SIZE.0 {
            Some(too("smaller"))
        } else if sized.size > pdf::Font::MAX_SIZE.0 {
            Some(too("larger"))
        } else {
            trouble
        };
        let face = match (trouble, face) {
            (None, Some(face)) => face,
            (why, _) => {
                let why = why.unwrap_or_else(|| "there is no font that can be read".to_owned());
                let comes = |shown: Shown| lie.comes_into(low, high, shown.visible);
                let seen = shows(text)
                    && shown.is_some_and(comes)
                    && cutter
                        .left_of(&lie.level(low, high))
                        .map_err(|why| (why.into(), true))?
                        != Left::Nothing;
                return Err((Refused::Text(why), seen));
            }
        };
        let ended = match text.align {
            TextAlign::Center => 0.0,
            TextAlign::Right => left,
            _ => left + line.length,
        };
        let ended = lie.of((ended, 0.0));
        // Letters that lean, are bold or reach out of their place come farther than the line.
        let out = sized.size * sized.scale.max(1.0);
        let (low_ink, high_ink) = ((low.0 - out, low.1 - out), (high.0 + out, high.1 + out));
        let comes = |shown: &Shown| lie.comes_into(low_ink, high_ink, shown.visible);
        let Some(shown) = shown.filter(|shown| shows(text) && comes(shown)) else {
            return Ok(ended);
        };
        if let Some(color) = text.background {
            let bar = ((left, low.1), (line.length, high.1 - low.1));
            let bar = lie.shown_bar(bar, shown.visible, cutter);
            drawn.extend(
                bar.map_err(|why| (why, true))?
                    .map(|bar| Drawn::Fill(bar, color)),
            );
        }
        let within = (lie, shown, &mut *cutter);
        let glyphs = self.runs(&line, (left, baseline), &sized, within, text.color);
        let (glyphs, mut own) = glyphs.map_err(|why| (why, true))?;
        if !glyphs.is_empty() {
            said.push(Said::Substituted(Arc::clone(&font)));
            said.append(&mut own);
        }
        drawn.extend(glyphs);
        let lines = [
            (text.font.underline, Decoration::Underline),
            (text.font.strikethrough, Decoration::Strikeout),
        ];
        let unit = sized.size / f64::from(face.face().units_per_em().max(1));
        for (_, which) in lines.into_iter().filter(|(asked, _)| *asked) {
            let (middle, thick) = decoration(face.face(), which, unit);
            let bottom = baseline + middle - thick / 2.0;
            let bar = ((left, bottom), (line.length, thick));
            let bar = lie.shown_bar(bar, shown.visible, cutter);
            let bar = bar.map_err(|why| (why, true))?;
            drawn.extend(bar.map(|bar| Drawn::Fill(bar, text.color)));
        }
        Ok(ended)
    }

    /// `text` set in `font`, that of `family`, and why it cannot be drawn, if so.
    fn line<'t>(
        &mut self,
        text: &metafile::Text,
        (family, font): (&'t str, &PictureFont),
        sized: &Sized,
        lie: &Lie,
    ) -> (Line<'t>, Option<Why>) {
        let mut line = Line {
            letters: Vec::new(),
            faces: Vec::new(),
            length: 0.0,
            least: 0.0,
            most: 0.0,
        };
        let mut trouble = None;
        if text.right_to_left || text.text.chars().any(right_to_left) {
            trouble = Some("some of it is right-to-left text".to_owned());
        } else if family.starts_with('@') {
            // GDI turns the East Asian characters of such a font in their places.
            trouble = Some("some of it is in a font for vertical writing".to_owned());
        }
        for (index, ch) in text.text.chars().enumerate() {
            let found = self.letter(ch, (family, font)).unwrap_or_else(|why| {
                trouble.get_or_insert(why);
                // As wide as it may be, so that the text counts where it may show.
                Found {
                    glyph: None,
                    width: 1.0,
                    said: Vec::new(),
                }
            });
            let own = found.width * sized.size * sized.scale;
            if let Some((character, glyph, choice)) = found.glyph {
                let known = line.faces.iter().position(|face| *face == choice);
                let face = known.unwrap_or(line.faces.len());
                if known.is_none() {
                    line.faces.push(choice);
                }
                let letter = Letter {
                    character,
                    glyph,
                    x: line.length,
                    width: own,
                    face,
                    said: found.said,
                };
                if line.letters.is_empty() && letter.is_mark() {
                    line.least = line.least.min(letter.x - sized.size * sized.scale);
                }
                line.letters.push(letter);
            }
            line.most = line.most.max(line.length + own);
            line.length += text.advances.get(index).map_or_else(
                || {
                    let space = if ch == ' ' { text.word_spacing } else { 0.0 };
                    own + (text.character_spacing + space) * lie.along
                },
                |advance| advance * lie.along,
            );
            line.least = line.least.min(line.length);
            line.most = line.most.max(line.length);
        }
        (line, trouble)
    }

    /// How `ch` of text in `font`, that of `family`, is drawn, or why it cannot be.
    fn letter<'t>(
        &mut self,
        ch: char,
        (family, font): (&'t str, &PictureFont),
    ) -> Result<Found<'t>, Why> {
        let nothing = Found {
            glyph: None,
            width: 0.0,
            said: Vec::new(),
        };
        // GDI draws a soft hyphen as a hyphen wherever it is.
        if ch.is_control() || default_ignorable(ch) && ch != '\u{AD}' {
            return Ok(nothing);
        }
        if reordered(ch) {
            let script = ch.script().full_name();
            return Err(format!("the letters of the {script} script join there"));
        }
        let chosen = font.choice;
        let mut said = Vec::new();
        let table = SymbolFont::of(family).filter(|_| !chosen.installed);
        let mut shown = ch;
        if let Some(symbol) = table.and_then(|table| table.unicode(u32::from(ch))) {
            said.push(Said::Symbols(family));
            shown = symbol;
        }
        let mut has = |ch| {
            chosen
                .face
                .is_some_and(|face| self.fonts.has_glyph(face, ch))
        };
        if let Some(low) = low_byte(shown).filter(|_| !has(shown)) {
            // A code of a symbol font in a font that is none is the character of its low byte,
            // a hypothesis; a space is one in every font.
            if chosen.installed && !chosen.symbol || low == ' ' {
                shown = low;
            }
        }
        if shown == '\u{A0}' && !has(shown) {
            shown = ' ';
        }
        // Another font has other pictures for a code of a symbol font, if any.
        let private = ('\u{E000}'..='\u{F8FF}').contains(&shown);
        let drawing = if private {
            has(shown).then_some(chosen)
        } else {
            self.fonts.drawing_picture(shown, font)
        };
        let Some(drawing) = drawing else {
            if shown.is_whitespace() {
                return Ok(nothing);
            }
            return Err(if private {
                format!("the symbols of \"{family}\" are in no other font")
            } else {
                let script = shown.script().full_name();
                format!("no font has some of its characters of the {script} script")
            });
        };
        if let Some(other) = drawing.face.filter(|_| drawing.face != chosen.face) {
            let own = chosen.face;
            let some = own.is_some_and(|face| self.fonts.has_glyph(face, shown));
            said.push(Said::Other(family, other, shown, some));
        }
        let face = drawing.face.and_then(|face| self.fonts.face(face));
        let glyph = face.as_ref().and_then(|face| face.face().glyph_id(shown));
        let (Some(face), Some(glyph)) = (face, glyph) else {
            return Ok(nothing);
        };
        let face = face.face();
        let width = f64::from(face.advance_width(glyph).unwrap_or_default());
        Ok(Found {
            glyph: Some((shown, glyph, drawing)),
            width: width / f64::from(face.units_per_em().max(1)),
            said,
        })
    }

    /// Where the ink of `glyph` in the face `choice` is, `Some(None)` for one without any; `None`
    /// where the font does not say it.
    fn ink(&mut self, choice: &Choice, glyph: GlyphId, sized: &Sized) -> Option<Option<Ink>> {
        let face = self.fonts.face(choice.face?)?;
        let around = face.face().glyph_bounding_box(glyph)?;
        let unit = sized.size / f64::from(face.face().units_per_em().max(1));
        let [left, bottom, right, top] = [
            around.x_min(),
            around.y_min(),
            around.x_max(),
            around.y_max(),
        ]
        .map(|edge| f64::from(edge) * unit);
        if left >= right || bottom >= top {
            return Some(None);
        }
        let lean = if choice.synthetic_italic {
            SYNTHETIC_ITALIC_SKEW
        } else {
            0.0
        };
        let bolder = if choice.synthetic_bold {
            sized.size * SYNTHETIC_BOLD_STROKE / 2.0
        } else {
            0.0
        };
        Some(Some((
            (left * sized.scale + lean * bottom - bolder, bottom - bolder),
            (right * sized.scale + lean * top + bolder, top + bolder),
        )))
    }

    /// Whether `letter` of `line`, which starts at `start`, shows. Where its font does not say
    /// where its ink is, the letter's width and the line's height count, as long as what shows
    /// does not end within that height at the edge of a crop or a clip: there the letter may be
    /// hidden, and the picture is a grey box.
    fn seen(
        &mut self,
        letter: &Letter<'_>,
        line: &Line<'_>,
        start: (f64, f64),
        sized: &Sized,
        (lie, shown, cutter): (&Lie, Shown, &mut Cutter<'_>),
    ) -> Result<Seen, TooMany> {
        let visible = shown.visible;
        let x = start.0 + letter.x;
        let choice = line.faces.get(letter.face);
        let ink = choice.and_then(|choice| self.ink(choice, letter.glyph, sized));
        if let Some(Some((low, high))) = ink {
            let of = |(along, up): (f64, f64)| (x + along, start.1 + up);
            let (low, high) = (of(low), of(high));
            if !lie.comes_into(low, high, visible) {
                return Ok(Seen::Nothing);
            }
            return Ok(match cutter.left_of(&lie.level(low, high))? {
                Left::Whole => Seen::Ink,
                Left::Nothing => Seen::Nothing,
                Left::Unsure => Seen::Cut,
            });
        }
        // Most marks are drawn to the left of their place.
        let em = sized.size * sized.scale;
        let back = if letter.is_mark() { em } else { 0.0 };
        let low = (x - back, start.1 - sized.descent);
        let high = (x + letter.width, start.1 + sized.ascent);
        if !lie.comes_into(low, high, visible) {
            return Ok(Seen::Nothing);
        }
        let left = cutter.left_of(&lie.level(low, high))?;
        Ok(if left == Left::Nothing {
            Seen::Nothing
        } else if letter.character.is_whitespace() || ink.is_some() {
            Seen::Blank
        } else if left == Left::Unsure {
            Seen::Cut
        } else if shown.cropped.holds_height([low, high].map(|(x, _)| {
            let ends = [low.1 + SEEN, high.1 - SEEN];
            ends.map(|y| lie.of((x, y)))
        })) {
            Seen::Ink
        } else {
            Seen::Perhaps
        })
    }

    /// The glyphs of `line`, which starts at `start` as `lie` measures, that show, and what the
    /// report says of the fonts of those alone; or why they cannot be drawn. What a crop or a clip
    /// hides of a text is not in the PDF: a letter is there, whole and with the marks on it, when
    /// some of its ink or of theirs shows.
    fn runs<'t>(
        &mut self,
        line: &Line<'t>,
        start: (f64, f64),
        sized: &Sized,
        (lie, visible, cutter): (&Lie, Shown, &mut Cutter<'_>),
        color: officewright_core::Color,
    ) -> Result<(Vec<Drawn>, Vec<Said<'t>>), Refused> {
        let mut shown = Vec::new();
        // Whether a letter shows, and whether one is hidden.
        let (mut some, mut hidden) = (false, false);
        for letters in line.letters.chunk_by(|_, next| next.is_mark()) {
            let mut most = Seen::Nothing;
            for letter in letters {
                let within = (lie, visible, &mut *cutter);
                most = most.max(self.seen(letter, line, start, sized, within)?);
            }
            match most {
                Seen::Ink => some = true,
                Seen::Blank => {}
                Seen::Cut => return Err(Refused::Clip),
                Seen::Perhaps => {
                    return Err(Refused::Text(
                        "the edge of what shows runs along a line of it whose font does not say \
                         where the ink of its letters is"
                            .to_owned(),
                    ));
                }
                Seen::Nothing => {
                    hidden = true;
                    continue;
                }
            }
            shown.extend(letters.iter().filter(|letter| {
                let (right, up) = lie.of((start.0 + letter.x, start.1));
                // Within what a PDF holds, with room for the rounding of a turn.
                right.abs().max(up.abs()) < PDF_LIMIT - 1.0
            }));
        }
        // The spaces of a text that is hidden tell how long its words are.
        if hidden && !some {
            return Ok(Default::default());
        }
        let mut said: Vec<Said<'t>> = Vec::new();
        for what in shown.iter().flat_map(|letter| &letter.said) {
            // Once for a word in another font, not for each of its letters.
            if !said.last().is_some_and(|last| last.names(what)) {
                said.push(what.clone());
            }
        }
        let mut drawn = Vec::new();
        for letters in shown.chunk_by(|a, b| a.face == b.face) {
            let choice = letters.first().and_then(|first| line.faces.get(first.face));
            let mut letters = letters.iter().peekable();
            let Some((choice, face)) = choice.and_then(|choice| Some((choice, choice.face?)))
            else {
                continue;
            };
            while let Some(first) = letters.peek().map(|first| first.x) {
                let Some(font) = self.font(face, choice.typographic_ascent) else {
                    let why = self.notes.entries.last().map(|(_, _, why)| why.clone());
                    return Err(Refused::Text(why.unwrap_or_default()));
                };
                let (x, y) = lie.of((start.0 + first, start.1));
                let mut run = pdf::GlyphRun::new(&font, Pt(sized.size), Pt(x), Pt(y))
                    .with_color(color)
                    .with_horizontal_scale(sized.scale)
                    .with_rotation(lie.degrees);
                if choice.synthetic_bold {
                    run = run.with_stroke(Pt(sized.size * SYNTHETIC_BOLD_STROKE));
                }
                if choice.synthetic_italic {
                    run = run.with_skew(SYNTHETIC_ITALIC_SKEW);
                }
                // Another run where a glyph would be too far from the start of this one.
                let held = |letter: &&&Letter| (letter.x - first).abs() < PDF_LIMIT;
                while let Some(letter) = letters.next_if(held) {
                    let placed = pdf::PlacedGlyph::new(letter.glyph, Pt(letter.x - first), Pt(0.0));
                    let mut text = [0; 4];
                    run.push_cluster(letter.character.encode_utf8(&mut text), [placed]);
                }
                drawn.push(Drawn::Glyphs(run));
            }
        }
        Ok((drawn, said))
    }
}

/// How a text lies on the page: from the point that places it along its line and up from it, at
/// a right angle. A picture stretched more one way than the other makes turned text as long as
/// the way it runs is stretched and as high as that keeps its area, but leans no letter: a
/// hypothesis until a Word render (#898).
struct Lie {
    at: (f64, f64),
    /// How far it is turned against the clock, with the sine and cosine of that.
    degrees: f64,
    sin: f64,
    cos: f64,
    /// How long a unit of the picture is along the line and up from it.
    along: f64,
    up: f64,
}

impl Lie {
    /// That of `text` in a picture at `place`, from the point `at` of the page; `None` for one
    /// past all numbers.
    fn new(text: &metafile::Text, place: &Place, at: (f64, f64)) -> Option<Self> {
        let (sin, cos) = text.angle.to_radians().sin_cos();
        // Quarter turns are exact.
        let exact = |side: f64| if side.abs() < 1e-9 { 0.0 } else { side };
        let (x, y) = (exact(cos) * place.across, exact(sin) * place.down);
        let along = x.hypot(y);
        let lie = Self {
            at,
            degrees: y.atan2(x).to_degrees() + 0.0,
            sin: y / along,
            cos: x / along,
            along,
            up: place.across * place.down / along,
        };
        let numbers = [at.0, at.1, lie.sin, lie.cos, lie.along, lie.up];
        numbers.into_iter().all(f64::is_finite).then_some(lie)
    }

    /// The point of the page `x` along the line and `y` up from it.
    fn of(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            self.at.0 + x * self.cos - y * self.sin,
            self.at.1 + x * self.sin + y * self.cos,
        )
    }

    /// The box around `bounds` of the page, along the line and up from it.
    fn box_around(&self, (left, bottom, width, height): Bounds) -> Reached {
        let mut around = Reached::default();
        for x in [left.0, left.0 + width.0] {
            for y in [bottom.0, bottom.0 + height.0] {
                let (x, y) = (x - self.at.0, y - self.at.1);
                around.add((x * self.cos + y * self.sin, y * self.cos - x * self.sin));
            }
        }
        around
    }

    /// Whether the box from `low` to `high`, along the line and up from it, comes into `bounds`
    /// of the page: when it does so both ways, that of the line and that of the page.
    fn comes_into(&self, low: (f64, f64), high: (f64, f64), bounds: Bounds) -> bool {
        let mut turned = Reached::default();
        turned.add(low);
        turned.add(high);
        let around = self.box_around(bounds);
        self.level(low, high).comes_within(-SEEN, bounds)
            && turned.most.0 >= around.least.0 + SEEN
            && turned.least.0 <= around.most.0 - SEEN
            && turned.most.1 >= around.least.1 + SEEN
            && turned.least.1 <= around.most.1 - SEEN
    }

    /// The box of the page around that from `low` to `high`, along the line and up from it.
    fn level(&self, low: (f64, f64), high: (f64, f64)) -> Reached {
        let mut level = Reached::default();
        for corner in [low, high, (low.0, high.1), (high.0, low.1)] {
            level.add(self.of(corner));
        }
        level
    }

    /// [`bar`](Self::bar), or why it is not known what the clips of `cutter` leave of it.
    fn shown_bar(
        &self,
        bar: ((f64, f64), (f64, f64)),
        visible: Bounds,
        cutter: &mut Cutter<'_>,
    ) -> Result<Option<pdf::GraphicsPath>, Refused> {
        let ((left, bottom), (length, height)) = bar;
        let reach = self.level((left, bottom), (left + length, bottom + height));
        match self.bar(bar, visible) {
            Some(path) => Ok(shown_whole(cutter, &reach)?.then_some(path)),
            None => Ok(None),
        }
    }

    /// What shows in `visible` of the box from `corner`, `length` along the line and `height`
    /// up; `None` when nothing does.
    fn bar(
        &self,
        (corner, (length, height)): ((f64, f64), (f64, f64)),
        visible: Bounds,
    ) -> Option<pdf::GraphicsPath> {
        let within = self.box_around(visible);
        let (left, bottom) = (corner.0.max(within.least.0), corner.1.max(within.least.1));
        let right = (corner.0 + length).min(within.most.0);
        let top = (corner.1 + height).min(within.most.1);
        if !(left < right && bottom < top) {
            return None;
        }
        if self.degrees == 0.0 {
            let (x, y) = self.of((left, bottom));
            let (width, height) = (Pt(right - left), Pt(top - bottom));
            return Some(pdf::GraphicsPath::rect(Pt(x), Pt(y), width, height));
        }
        let corners = [(left, bottom), (right, bottom), (right, top), (left, top)];
        shape(corners.map(|corner| self.of(corner)), visible)
    }
}

impl Sized {
    /// The size of `face`, if there is one, for `text` that lies so.
    fn new(text: &metafile::Text, face: Option<&FontFace>, lie: &Lie) -> Self {
        // GDI's lines are as high as the font's `usWinAscent` and `usWinDescent`.
        let line = face.map(|face| {
            let em = f64::from(face.units_per_em().max(1));
            let metrics = face.metrics();
            let (ascent, descent) = metrics.win().map_or_else(
                || {
                    let line = metrics.hhea();
                    (f64::from(line.ascender()), -f64::from(line.descender()))
                },
                |line| (f64::from(line.ascent()), f64::from(line.descent())),
            );
            (ascent / em, descent / em)
        });
        let line = line.filter(|(ascent, descent)| ascent + descent > 0.0);
        let (ascent, descent) = line.unwrap_or((ASCENT, 1.0 - ASCENT));
        let size = match text.size {
            FontSize::Line(height) => height * lie.up / (ascent + descent),
            FontSize::Em(size) => size * lie.up,
            _ => 0.0,
        };
        let scale = match (text.average_width, face) {
            (Some(width), Some(face)) => width * lie.along / (average_width(face) * size),
            _ => text.stretch * lie.along / lie.up,
        };
        Self {
            size,
            // Of a font without widths none is known.
            scale: if scale.is_nan() { 1.0 } else { scale }.clamp(SCALES.0, SCALES.1),
            ascent: ascent * size,
            descent: descent * size,
        }
    }
}

/// The average width of the characters of `face` in ems, as versions 0 to 2 of the OS/2 table
/// define it (`xAvgCharWidth`): the small letters and the space, each counted as often as it
/// comes in a thousand characters of English. Arial and Times New Roman still say that one,
/// which the tables of the fonts with their metrics do not. Later versions count all glyphs
/// alike, which makes the average of Calibri a quarter larger: that this one serves for every
/// font is a hypothesis until a Word render (#898).
fn average_width(face: &FontFace) -> f64 {
    const SHARES: [u16; 26] = [
        64, 14, 27, 35, 100, 20, 14, 42, 63, 3, 6, 35, 20, 56, 56, 17, 4, 49, 56, 71, 31, 10, 18,
        3, 18, 2,
    ];
    let characters = face.char_map();
    let width = |ch: char| {
        let glyph = characters.map(ch).unwrap_or(GlyphId::NOTDEF);
        f64::from(face.advance_width(glyph).unwrap_or_default())
    };
    let letters = ('a'..='z').zip(SHARES);
    let sum: f64 = letters
        .map(|(letter, share)| f64::from(share) * width(letter))
        .sum();
    (sum + 166.0 * width(' ')) / 1000.0 / f64::from(face.units_per_em().max(1))
}

/// The family that `font` asks for and what is known of its design. GDI takes Arial for one it
/// knows nothing of, and the common font of the design where no family is named: hypotheses.
fn family(font: &metafile::Font) -> (&str, FontDesign) {
    let (common, design) = match font.design {
        metafile::FontDesign::Serif => ("Times New Roman", FontDesign::Serif),
        metafile::FontDesign::Monospace => ("Courier New", FontDesign::Monospace),
        _ => ("Arial", FontDesign::SansSerif),
    };
    match font.family.trim() {
        "" => (common, design),
        family => (family, design),
    }
}

/// The character of the low byte of `code`, one of a symbol font.
fn low_byte(code: char) -> Option<char> {
    let code = u32::from(code);
    (0xF020..=0xF0FF)
        .contains(&code)
        .then_some(code & 0xFF)
        .and_then(char::from_u32)
}

/// Whether `ch` is of a script whose letters change their shapes and places beside each other,
/// from the left to the right, so that a glyph for each character does not write it.
fn reordered(ch: char) -> bool {
    matches!(
        ch.script(),
        Script::Devanagari
            | Script::Bengali
            | Script::Gurmukhi
            | Script::Gujarati
            | Script::Oriya
            | Script::Tamil
            | Script::Telugu
            | Script::Kannada
            | Script::Malayalam
            | Script::Sinhala
            | Script::Tibetan
            | Script::Myanmar
            | Script::Khmer
            | Script::Mongolian
            | Script::Balinese
            | Script::Javanese
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::{bounds, drawn_with, ids};
    use super::super::{CHARACTER_COST, MAX_COST, Metafiles, PATH_COST};
    use super::*;
    use crate::fonts::Fonts;
    use crate::ir::{Document, FontDescription};
    use crate::testing::{
        book, emf, minimal, patched, remapped, renamed, with_combining_acute, with_family,
        with_ideograph, with_side_bearing, with_soft_hyphen, with_symbol_cmap,
    };

    const TEST: &str = "Officewright Test";

    /// A record of an EMF picture.
    type Record = (u32, Vec<i32>);

    /// What a picture draws, `None` for a grey box, what the report says of it, and what it says
    /// of the fonts.
    type Said = (Option<Vec<String>>, Vec<String>, Vec<String>);

    /// What a font record asks for ([MS-EMF] 2.2.13).
    #[derive(Clone, Copy)]
    struct Asked<'a> {
        family: &'a str,
        height: i32,
        width: i32,
        /// In tenths of a degree.
        turned: i32,
        weight: i32,
        /// Italic, underlined, struck out, and the character set.
        flags: [u8; 4],
        /// Its pitch and family.
        design: i32,
    }

    /// 20 units high.
    const PLAIN: Asked<'_> = Asked {
        family: TEST,
        height: -20,
        width: 0,
        turned: 0,
        weight: 400,
        flags: [0; 4],
        design: 0,
    };

    /// Makes a font and selects it.
    fn font(asked: Asked<'_>) -> Vec<Record> {
        let mut font = vec![0; 24];
        (font[0], font[1], font[2]) = (1, asked.height, asked.width);
        (font[3], font[5]) = (asked.turned, asked.weight);
        (font[6], font[7]) = (i32::from_le_bytes(asked.flags), asked.design << 24);
        for (at, unit) in asked.family.encode_utf16().enumerate() {
            font[8 + at / 2] |= i32::from(unit) << (16 * (at % 2));
        }
        vec![(82, font), (37, vec![1])]
    }

    /// Writes `text` at `at` with these advances, or those of the font.
    fn write(text: &str, at: [i32; 2], advances: &[i32]) -> Record {
        let units: Vec<u16> = text.encode_utf16().collect();
        let after = 76 + 4 * units.len().div_ceil(2) as i32;
        let after = if advances.is_empty() { 0 } else { after };
        let mut record = vec![0, 0, 0, 0, 1, 0, 0, at[0], at[1], units.len() as i32, 76];
        record.extend([0, 0, 0, 0, 0, after]);
        record.extend(units.chunks(2).map(|pair| {
            let high = pair.get(1).copied().unwrap_or_default();
            i32::from(pair[0]) | i32::from(high) << 16
        }));
        record.extend(advances);
        (84, record)
    }

    /// Texts are placed as `mode` says ([MS-EMF] 2.1.32), and move the current position by 1.
    fn align(mode: i32) -> Record {
        (22, vec![mode])
    }

    /// The text's own background is left out, and its point is on the baseline.
    fn on_the_baseline() -> Vec<Record> {
        vec![(18, vec![1]), align(24)]
    }

    /// What `records` draw in a picture of 100 by 100 units, the part `visible` of which shows
    /// of the box `whole`.
    fn picture(fonts: Fonts<'_>, records: &[Record], whole: Bounds, visible: Bounds) -> Said {
        let records: Vec<(u32, &[i32])> = records
            .iter()
            .map(|(kind, data)| (*kind, &data[..]))
            .collect();
        let file = emf(100, 100, &records);
        let [id] = ids();
        let mut metafiles = Metafiles::default();
        let (lines, notes, report) = drawn_with(fonts, &mut metafiles, id, &file, (whole, visible));
        // Without the clip to the picture's own box.
        let lines = lines.map(|lines| lines[1..lines.len() - 1].to_vec());
        (lines, notes, report)
    }

    /// The box of a picture whose unit is a point.
    fn square() -> Bounds {
        bounds(0.0, 0.0, 100.0, 100.0)
    }

    /// What `parts` draw on 100 by 100 pt from the page's corner on, in the test font, of which
    /// the report has nothing to say.
    fn drawn(parts: &[&[Record]]) -> Vec<String> {
        drawn_over(square(), parts)
    }

    fn drawn_over(whole: Bounds, parts: &[&[Record]]) -> Vec<String> {
        let book = book(vec![minimal()]);
        let (lines, notes, report) = picture(Fonts::new(&book), &parts.concat(), whole, whole);
        assert_eq!((notes, report), (Vec::new(), Vec::new()));
        lines.expect("a drawing")
    }

    /// The reason why `parts` are a grey box of which nothing else is said.
    fn refused(fonts: Vec<Vec<u8>>, parts: &[&[Record]]) -> String {
        let book = book(fonts);
        let said = picture(Fonts::new(&book), &parts.concat(), square(), square());
        let (lines, notes, report) = said;
        assert_eq!((lines, report), (None, Vec::new()));
        assert_eq!(notes.len(), 1, "{notes:?}");
        notes.concat()
    }

    #[test]
    fn a_text_stands_where_the_picture_puts_it_in_the_font_it_asks_for() {
        // A unit is a point across and two down.
        let whole = bounds(0.0, 0.0, 100.0, 200.0);
        let one = |asked, advances: &[i32]| {
            let text = [write("AA A", [10, 50], advances)];
            drawn_over(whole, &[&on_the_baseline(), &font(asked), &text])
        };
        // 20 units high are 40 pt, and half as wide as that: 12 pt for the letter's 600 of 1000
        // and 5 for the space's 250.
        let plain = "text \"AA A\" 40 at 10 100 [0.0, 12.0, 24.0, 29.0] wide 0.5";
        assert_eq!(one(PLAIN, &[]), [plain]);
        // The picture's own places, a point for each unit.
        let placed = "text \"AA A\" 40 at 10 100 [0.0, 10.0, 30.0, 60.0] wide 0.5";
        assert_eq!(one(PLAIN, &[10, 20, 30, 5]), [placed]);
        // The height of the line, 1.15 of the size.
        let line = Asked {
            height: 23,
            ..PLAIN
        };
        assert_eq!(one(line, &[]), [plain]);
        // As wide on average as 10 units: the font's own average is 0.4585 of its size, since
        // it shows the letters it lacks as its box of 500.
        let wider = "text \"AA A\" 40 at 10 100 [0.0, 13.086, 26.172, 31.625] wide 0.545";
        assert_eq!(one(Asked { width: 10, ..PLAIN }, &[]), [wider]);
        // The lines 100 below the baseline and 250 above it, 50 thick.
        let all = Asked {
            flags: [0, 1, 1, 0],
            ..PLAIN
        };
        let lines = ["fill Nonzero 10 94 41 2 re", "fill Nonzero 10 108 41 2 re"];
        assert_eq!(one(all, &[]), [plain, lines[0], lines[1]]);
        // By the top of its line, 900 above the baseline, on the box GDI paints behind it.
        let text = [(25, vec![0xFF]), write("AA A", [10, 50], &[])];
        assert_eq!(
            drawn_over(whole, &[&font(PLAIN), &text]),
            [
                "fill Nonzero 10 54 41 46 re red",
                "text \"AA A\" 40 at 10 64 [0.0, 12.0, 24.0, 29.0] wide 0.5",
            ]
        );
    }

    #[test]
    fn a_text_lies_by_its_alignment_whichever_way_it_is_turned() {
        // 24 pt long, 18 above the baseline and 5 below it.
        let one = |turned, mode: i32| {
            let asked = Asked { turned, ..PLAIN };
            let set = [vec![(18, vec![1]), align(mode)], font(asked)].concat();
            drawn(&[&set, &[write("AA", [50, 50], &[])]]).concat()
        };
        let level = |x: f64, y: f64| format!("text \"AA\" 20 at {x} {y} [0.0, 12.0]");
        for (mode, x, y) in [
            (24, 50.0, 50.0),
            (24 | 2, 26.0, 50.0),
            (24 | 6, 38.0, 50.0),
            (0, 50.0, 32.0),
            (8, 50.0, 55.0),
            (8 | 6, 38.0, 55.0),
        ] {
            assert_eq!(one(0, mode), level(x, y), "{mode}");
            // A quarter turn against the clock: what was to the right is up, what was up is to
            // the left.
            let (across, up) = (x - 50.0, y - 50.0);
            let quarter = level(50.0 - up, 50.0 + across) + " turned 90";
            assert_eq!(one(900, mode), quarter, "{mode}");
            let half = level(50.0 - across, 50.0 - up) + " turned 180";
            assert_eq!(one(1800, mode), half, "{mode}");
            let back = level(50.0 + up, 50.0 - across) + " turned -90";
            assert_eq!(one(2700, mode), back, "{mode}");
        }
        // By 30 degrees, with the line's top at the point: 18 pt down from it, at a right angle.
        let (x, y) = (50.0 + 9.0, 50.0 - 15.588);
        assert_eq!(one(300, 0), level(x, y) + " turned 30");
    }

    #[test]
    fn a_turned_text_takes_its_background_and_its_lines_along() {
        let asked = Asked {
            turned: 900,
            flags: [0, 1, 0, 0],
            ..PLAIN
        };
        let set = [vec![align(24), (24, vec![0xFF])], font(asked)].concat();
        assert_eq!(
            drawn(&[&set, &[write("AA", [50, 50], &[])]]),
            [
                // From 5 to the right of the baseline to 18 to its left, 24 pt up.
                "fill Nonzero 55 50 m 55 74 l 32 74 l 32 50 l h",
                "text \"AA\" 20 at 50 50 [0.0, 12.0] turned 90 red",
                "fill Nonzero 53 50 m 53 74 l 52 74 l 52 50 l h red",
            ]
        );
    }

    #[test]
    fn a_stretched_picture_makes_turned_text_as_long_as_its_way() {
        // Two points a unit across, four down.
        let whole = bounds(0.0, 0.0, 200.0, 400.0);
        let one = |turned| {
            let set = [on_the_baseline(), font(Asked { turned, ..PLAIN })].concat();
            drawn_over(whole, &[&set, &[write("AA", [50, 50], &[10, 10])]]).concat()
        };
        assert_eq!(one(0), "text \"AA\" 80 at 100 200 [0.0, 20.0] wide 0.5");
        // Up the page a unit is four points long, and the letters are 20 units of two high.
        assert_eq!(
            one(900),
            "text \"AA\" 40 at 100 200 [0.0, 40.0] wide 2 turned 90"
        );
        // At 45 degrees the way is steeper on the page, and the area stays.
        let long = 10_f64.sqrt();
        let (size, step) = (20.0 * 8.0 / long, 10.0 * long);
        let round = |length: f64| (length * 1000.0).round() / 1000.0;
        assert_eq!(
            one(450),
            format!(
                "text \"AA\" {} at 100 200 [0.0, {}] wide {} turned {}",
                round(size),
                round(step),
                round(long * long / 8.0),
                round(2_f64.atan().to_degrees())
            )
        );
    }

    #[test]
    fn a_text_goes_on_where_the_one_before_it_ended() {
        // At the current position, which each text moves by a length only its font knows.
        let two = |turned, mode: i32, second: &str| {
            let asked = Asked { turned, ..PLAIN };
            let start = vec![(18, vec![1]), align(mode | 1), (27, vec![50, 50])];
            let set = [start, font(asked)].concat();
            let texts = [write("AA", [0, 0], &[]), write(second, [0, 0], &[])];
            drawn(&[&set, &texts, &[write("A", [0, 0], &[])]])
        };
        let line = |text: &str, x: f64, y: f64, places: &str| {
            format!("text \"{text}\" 20 at {x} {y} [{places}]")
        };
        assert_eq!(
            two(0, 24, "A"),
            [
                line("AA", 50.0, 50.0, "0.0, 12.0"),
                line("A", 74.0, 50.0, "0.0"),
                line("A", 86.0, 50.0, "0.0"),
            ]
        );
        // Spaces show nothing, but move it by 5 pt each.
        let ends: Vec<String> = two(0, 24, "  ").into_iter().skip(1).collect();
        assert_eq!(ends, [line("A", 84.0, 50.0, "0.0")]);
        // To the left from a right end, not at all from a middle.
        assert_eq!(two(0, 24 | 2, "A")[2], line("A", 2.0, 50.0, "0.0"));
        assert_eq!(two(0, 24 | 6, "A")[2], line("A", 44.0, 50.0, "0.0"));
        // Up the page.
        let turned = line("A", 50.0, 86.0, "0.0") + " turned 90";
        assert_eq!(two(900, 24, "A")[2], turned);
    }

    #[test]
    fn what_the_picture_does_not_show_of_its_text_is_not_drawn() {
        let long = "A".repeat(100);
        let text = [write(&long, [-120, 50], &[])];
        let set = [on_the_baseline(), font(PLAIN)].concat();
        let records = [set.clone(), text.to_vec()].concat();
        // From 600 to 700 pt of a picture of 1000, and the text begins 1200 before it: of its
        // letters of 120 pt each the one that is there.
        let book = book(vec![minimal()]);
        let (whole, visible) = (
            bounds(-600.0, 0.0, 1000.0, 1000.0),
            bounds(0.0, 0.0, 100.0, 1000.0),
        );
        let (lines, notes, _) = picture(Fonts::new(&book), &records, whole, visible);
        let line = lines.expect("a drawing").concat();
        assert_eq!(line, "text \"A\" 200 at 0 500 [0.0]");
        assert_eq!(notes, [""; 0]);

        // Beside the picture on each side by more than a letter's size, whatever the text:
        // nothing, and nothing in the report.
        let other = Asked {
            family: "Not There",
            ..PLAIN
        };
        for asked in [PLAIN, other] {
            for text in ["AA", "B\u{5D0}"] {
                for at in [[-65, 50], [125, 50], [50, -30], [50, 145]] {
                    let set = [vec![(18, vec![2]), align(24)], font(asked)].concat();
                    assert_eq!(drawn(&[&set, &[write(text, at, &[])]]), [""; 0], "{at:?}");
                }
            }
        }
        // Turned beside a corner, the upper left one and the lower right one: the box around it
        // on the page comes near the picture, but not its own.
        let turned = Asked {
            turned: 450,
            ..PLAIN
        };
        let set = [on_the_baseline(), font(turned)].concat();
        let shown = |at| drawn(&[&set, &[write("AAAA", at, &[])]]).len();
        assert_eq!((shown([-10, 60]), shown([-50, 10])), (1, 0));
        assert_eq!((shown([85, 110]), shown([95, 165])), (1, 0));
    }

    #[test]
    fn letters_that_a_crop_hides_are_not_in_the_pdf() {
        let set = |turned| {
            let asked = Asked { turned, ..PLAIN };
            [on_the_baseline(), font(asked)].concat()
        };
        let shown = |turned, text, at| drawn(&[&set(turned), &[write(text, at, &[])]]);
        // Letters 12 pt wide, 18 pt up from the baseline and 5 pt down in a picture of 100:
        // past its right edge, past its left one, where the second only touches it, and at both.
        assert_eq!(
            shown(0, "AAAA", [70, 50]),
            ["text \"AAA\" 20 at 70 50 [0.0, 12.0, 24.0]"]
        );
        assert_eq!(
            shown(0, "AAAA", [-24, 50]),
            ["text \"AA\" 20 at 0 50 [0.0, 12.0]"]
        );
        assert_eq!(
            shown(0, "AAAA", [-23, 50]),
            ["text \"AAA\" 20 at -11 50 [0.0, 12.0, 24.0]"]
        );
        // Letters whose ink, 14 pt up from the baseline, only touches the upper or the lower edge,
        // and ones that come over it.
        for (y, lines) in [(0, 0), (1, 1), (114, 0), (113, 1)] {
            assert_eq!(shown(0, "A", [50, y]).len(), lines, "{y}");
        }
        // Upwards, from below the lower edge to above the upper one.
        assert_eq!(
            shown(900, "AAAA", [50, 124]),
            ["text \"AA\" 20 at 50 0 [0.0, 12.0] turned 90"]
        );
        assert_eq!(
            shown(900, "AAAA", [50, 20]),
            ["text \"AA\" 20 at 50 80 [0.0, 12.0] turned 90"]
        );
        // Of one that crosses a corner aslant only what is in it: the third letter begins 24 pt
        // along, 17 to the right and 17 up.
        assert_eq!(
            shown(450, "AAAAAA", [80, 30]),
            ["text \"AAA\" 20 at 80 70 [0.0, 12.0, 24.0] turned 45"]
        );
        // Beside the right edge, where only the box around it on the page is clear of it, and
        // before the lower left corner, where only the letter's own is.
        assert_eq!(shown(450, "A", [115, 50]), [""; 0]);
        let after = shown(450, "AA", [-11, 111]).concat();
        assert!(after.starts_with("text \"A\" 20 at -2.5"), "{after}");
    }

    /// In a font with CFF outlines.
    const NOTO: Asked<'_> = Asked {
        family: "Noto Sans",
        ..PLAIN
    };

    /// What `text`, asked for as `asked` with its baseline from `at` on, draws in `visible` of a
    /// picture as large as [`square`] in Noto Sans, which has CFF outlines, without a word about
    /// it.
    fn in_noto(asked: Asked<'_>, text: &str, at: [i32; 2], visible: Bounds) -> Vec<String> {
        let records = [font(asked), vec![write(text, at, &[])]].concat();
        let (lines, notes, report) = with_noto(&records, visible);
        assert_eq!((notes, report), (Vec::new(), Vec::new()));
        lines.expect("a drawing")
    }

    /// What `records` draw in `visible` of a picture as large as [`square`], where Noto Sans is
    /// the only font.
    fn with_noto(records: &[Record], visible: Bounds) -> Said {
        let noto = include_bytes!("../../../../../tests/fonts/noto/NotoSans-Regular.otf");
        let book = book(vec![noto.to_vec()]);
        let records = [&on_the_baseline()[..], records].concat();
        picture(Fonts::new(&book), &records, square(), visible)
    }

    /// What `records` draw in a picture as large as [`square`], in a font [`without_boxes`].
    fn with_unknown_ink(records: &[Record]) -> Said {
        let book = book(vec![without_boxes(minimal())]);
        let records = [&on_the_baseline()[..], &font(PLAIN), records].concat();
        picture(Fonts::new(&book), &records, square(), square())
    }

    /// The letters that `lines`, with one text or none, draw.
    fn letters(lines: Vec<String>) -> String {
        let texts = texts_of(&lines);
        assert!(texts.len() <= 1, "{lines:?}");
        texts.concat()
    }

    /// `font`, made from the test font, with glyphs of `A` and `Á` that do not say where their ink
    /// is: from their side bearing on, their boxes go past the numbers a box can have.
    fn without_boxes(font: Vec<u8>) -> Vec<u8> {
        with_side_bearing(with_side_bearing(font, 2, i16::MAX), 4, i16::MAX)
    }

    #[test]
    fn letters_of_cff_outlines_that_a_crop_hides_are_not_in_the_pdf() {
        let (lower, upper) = (
            bounds(0.0, 0.0, 100.0, 50.0),
            bounds(0.0, 50.0, 100.0, 50.0),
        );
        // Of a size of 20, an H is 14.28 high and stands on the baseline, an x is 10.7 high, a g
        // goes down 4.8, and a hyphen is 4.6 to 6.4 up.
        for (y, visible, shown) in [
            (50, lower, "g"),
            (51, lower, "Hgx"),
            (54, lower, "Hgx"),
            (55, lower, "Hgx-"),
            (45, lower, ""),
            (46, lower, "g"),
            (65, upper, ""),
            (64, upper, "H"),
            (60, upper, "Hgx"),
            (57, upper, "Hgx"),
            (56, upper, "Hgx-"),
        ] {
            assert_eq!(
                letters(in_noto(NOTO, "Hgx-", [10, y], visible)),
                shown,
                "{y}"
            );
        }
        // An H 14.8 wide, its ink from 2 to 12.8 of that.
        let one = |x| letters(in_noto(NOTO, "H", [x, 50], square()));
        assert_eq!(
            [-13, -12, 97, 98, 99].map(one),
            ["", "H", "H", "H", ""].map(str::to_owned)
        );
        // A mark stands left of its place, and a space has no ink.
        assert_eq!(in_noto(NOTO, "\u{301}", [101, 50], square()).len(), 1);
        assert_eq!(in_noto(NOTO, "\u{301}", [107, 50], square()), [""; 0]);
        assert_eq!(in_noto(NOTO, "H H", [10, 50], lower), [""; 0]);
    }

    #[test]
    fn cff_letters_past_the_edge_of_their_own_picture_are_not_in_the_pdf() {
        // Nothing is cropped. Below the picture, whose lower edge is at 100, above it, and beside
        // it, by as little as leaves no ink in it, and a point less.
        let shown = |text, at| in_noto(NOTO, text, at, square()).len();
        for (text, outside, inside) in [
            ("SECRET", [5, 115], [5, 114]),
            ("SECRET", [5, -1], [5, 0]),
            ("H", [99, 50], [98, 50]),
            ("H", [-13, 50], [-12, 50]),
        ] {
            assert_eq!(shown(text, outside), 0, "{outside:?}");
            assert_eq!(shown(text, inside), 1, "{inside:?}");
        }
    }

    #[test]
    fn a_row_hidden_up_to_its_ink_is_not_in_the_pdf() {
        // The lower and the upper half of the picture show. The line is 18 pt high above its
        // baseline and 5 pt below, and the ink of an A is 14 pt high.
        let (lower, upper) = (
            bounds(0.0, 0.0, 100.0, 50.0),
            bounds(0.0, 50.0, 100.0, 50.0),
        );
        let book = book(vec![minimal()]);
        let shown = |asked, text: &str, at, visible| {
            let records = [on_the_baseline(), font(asked), vec![write(text, at, &[])]].concat();
            let (lines, notes, report) = picture(Fonts::new(&book), &records, square(), visible);
            assert_eq!(notes, [""; 0]);
            (lines.expect("a drawing"), !report.is_empty())
        };
        // Nor do its spaces tell where its words end, and the report names no font for it.
        let missing = Asked {
            family: "Not There",
            ..PLAIN
        };
        for (y, visible, there) in [
            (50, lower, false),
            (51, lower, true),
            (64, upper, false),
            (63, upper, true),
        ] {
            let (lines, report) = shown(missing, "A A", [10, y], visible);
            assert_eq!((lines.len(), report), (there.into(), there), "{y}");
        }
        // Of its background and the line under it what shows is there.
        let lined = Asked {
            flags: [0, 1, 0, 0],
            ..missing
        };
        let (lines, report) = shown(lined, "A A", [10, 50], lower);
        assert_eq!((lines.len(), report), (1, false), "{lines:?}");
        assert!(lines[0].starts_with("fill"), "{lines:?}");
        // The ink of the acute is 2 to 5 pt right of its place.
        for (x, there) in [(-5, false), (-4, true), (97, true), (98, false)] {
            let (lines, _) = shown(PLAIN, "\u{B4}", [x, 30], square());
            assert_eq!(lines.len(), usize::from(there), "{x}");
        }
        // A letter that leans comes 4.7 pt farther to the right, and one made bold a third of a
        // point farther each way.
        let leaning = Asked {
            flags: [1, 0, 0, 0],
            ..PLAIN
        };
        let bold = Asked {
            weight: 700,
            ..PLAIN
        };
        for (asked, at, there) in [
            (PLAIN, [-14, 30], false),
            (leaning, [-14, 30], true),
            (leaning, [-17, 30], false),
            (bold, [10, 50], true),
        ] {
            let (lines, _) = shown(asked, "A", at, if at[1] == 30 { square() } else { lower });
            assert_eq!(lines.len(), usize::from(there), "{at:?}");
        }
    }

    #[test]
    fn the_ink_of_a_letter_is_where_it_is_drawn() {
        // How many texts are left of an A at `x`, whose ink is 12 pt wide.
        let left = |fonts, asked, x| {
            let book = book(fonts);
            let records = [
                on_the_baseline(),
                font(asked),
                vec![write("A", [x, 30], &[])],
            ];
            let (lines, notes, _) =
                picture(Fonts::new(&book), &records.concat(), square(), square());
            assert_eq!(notes, [""; 0]);
            lines.expect("a drawing").len()
        };
        // It starts at the letter's place, but 6 pt right of it where the left side bearing says
        // so, although the box in the glyph's entry is the same.
        let moved = || vec![with_side_bearing(minimal(), 2, 300)];
        for (x, plain, bearing) in [(-13, 0, 1), (-19, 0, 0), (93, 1, 1), (95, 1, 0)] {
            assert_eq!(left(vec![minimal()], PLAIN, x), plain, "{x}");
            assert_eq!(left(moved(), PLAIN, x), bearing, "{x}");
        }
        // The ink of letters twice as wide, and how far it is from their place, is twice as wide.
        let wide = |fonts| {
            let face = FontFace::from_bytes(minimal(), 0).unwrap();
            let width = (40.0 * average_width(&face)).round() as i32;
            let asked = Asked { width, ..PLAIN };
            [-35, -23, 87, 93].map(|x| left(Vec::clone(&fonts), asked, x))
        };
        assert_eq!(wide(vec![minimal()]), [0, 1, 1, 1]);
        assert_eq!(wide(moved()), [1, 1, 1, 0]);
    }

    #[test]
    fn a_letter_without_ink_makes_no_grey_box() {
        // The exclamation mark has the glyph of the space.
        let blank = remapped(minimal(), 0, 0x20, 0x21);
        let book = book(vec![blank]);
        let lined = Asked {
            flags: [0, 1, 0, 0],
            ..PLAIN
        };
        let records = [
            on_the_baseline(),
            font(lined),
            vec![write("!A", [10, 50], &[])],
        ];
        let lower = bounds(0.0, 0.0, 100.0, 50.0);
        let (lines, notes, _) = picture(Fonts::new(&book), &records.concat(), square(), lower);
        assert_eq!(notes, [""; 0]);
        // The line under the text alone.
        assert_eq!(lines.map(|lines| lines.len()), Some(1));
    }

    #[test]
    fn a_row_that_may_be_hidden_makes_the_picture_a_grey_box() {
        let lower = bounds(0.0, 0.0, 100.0, 50.0);
        // The no-break space of the second font has the glyph of an A.
        let fonts = [
            without_boxes(minimal()),
            without_boxes(remapped(minimal(), 1, 0x41, 0xA0)),
        ];
        let [letters, spaces] = fonts.map(|font| book(vec![font]));
        let drawn = |fonts, asked, text: &str, at, visible| {
            let records = [on_the_baseline(), font(asked), vec![write(text, at, &[])]].concat();
            picture(Fonts::new(fonts), &records, square(), visible)
        };
        // The line is 18 pt high above its baseline and 5 pt below.
        for (y, visible, lines) in [
            // Above what shows, across its edge, and below that.
            (40, lower, Some(0)),
            (50, lower, None),
            (60, lower, None),
            (75, lower, Some(1)),
            // Across the picture's own edges, where no crop hides anything.
            (98, lower, Some(1)),
            (5, square(), Some(1)),
        ] {
            let (found, notes, report) = drawn(&letters, PLAIN, "AA A", [10, y], visible);
            assert_eq!(found.map(|found| found.len()), lines, "{y}");
            assert_eq!(report, [""; 0]);
            let why = "the edge of what shows runs along a line of it whose font does not say";
            assert_eq!(notes.len(), usize::from(lines.is_none()), "{notes:?}");
            assert!(notes.iter().all(|note| note.contains(why)), "{notes:?}");
        }
        // Spaces have no ink to be hidden, whatever the font says.
        let lined = Asked {
            flags: [0, 1, 0, 0],
            ..PLAIN
        };
        let blank = |text| drawn(&spaces, lined, text, [10, 55], lower).1;
        assert_eq!(blank("  "), [""; 0]);
        assert_eq!(blank("\u{A0}\u{A0}"), [""; 0]);
        // A letter turned in a strip narrower than the line is high: its foot shows where it begins
        // and its head where it ends, but nowhere both.
        let strip = bounds(44.0, 0.0, 12.0, 100.0);
        let turned = |turned| Asked { turned, ..PLAIN };
        assert_eq!(drawn(&letters, turned(450), "A", [50, 50], strip).0, None);
        // Upwards across the edge: the letters are there up to the one that it cuts.
        let (found, notes, _) = drawn(&letters, turned(900), "AAAAAA", [50, 90], lower);
        assert_eq!(notes, [""; 0]);
        let found = found.expect("a drawing").concat();
        assert!(found.starts_with("text \"AAAA\" 20 at 50 10"), "{found}");
    }

    #[test]
    fn a_mark_shows_with_the_letter_it_stands_on() {
        let book = book(vec![with_combining_acute(minimal())]);
        let shown = |at| {
            let text = write("A\u{301}A\u{301}", at, &[12, 0, 12, 0]);
            let records = [on_the_baseline(), font(PLAIN), vec![text]].concat();
            let (lines, notes, _) = picture(Fonts::new(&book), &records, square(), square());
            assert_eq!(notes, [""; 0]);
            lines.expect("a drawing")
        };
        // Each mark is placed at the end of its letter, and its ink is right of there. One in the
        // picture has its letter with it, also where that is past the left edge.
        assert_eq!(
            shown([-12, 50]),
            ["text \"A\\u{301}A\\u{301}\" 20 at -12 50 [0.0, 12.0, 12.0, 24.0]"]
        );
        assert_eq!(
            shown([-24, 50]),
            ["text \"A\\u{301}\" 20 at -12 50 [0.0, 12.0]"]
        );
        // One past the right edge is there with its letter.
        assert_eq!(
            shown([88, 50]),
            ["text \"A\\u{301}\" 20 at 88 50 [0.0, 12.0]"]
        );
    }

    #[test]
    fn a_mark_without_a_letter_and_a_soft_hyphen_show_by_themselves() {
        let shown = |font_file, text: &str, at| {
            let book = book(vec![font_file]);
            let text = write(text, at, &[12, 12]);
            let records = [on_the_baseline(), font(PLAIN), vec![text]].concat();
            let (lines, notes, _) = picture(Fonts::new(&book), &records, square(), square());
            assert_eq!(notes, [""; 0]);
            lines.expect("a drawing")
        };
        let mark = |at| shown(with_combining_acute(minimal()), "\u{301}A", at);
        let both = |x| format!("text \"\\u{{301}}A\" 20 at {x} 50 [0.0, 12.0]");
        assert_eq!(mark([10, 50]), [both(10)]);
        // At the left edge, at the right one, and past it.
        assert_eq!(mark([0, 50]), [both(0)]);
        let alone = |x| [format!("text \"\\u{{301}}\" 20 at {x} 50 [0.0]")];
        assert_eq!(mark([99, 50]), alone(99));
        assert_eq!(mark([101, 50]), [""; 0]);
        // A font that does not say where the mark's ink is may have it left of its place.
        let unknown = |x| {
            let font = without_boxes(with_combining_acute(minimal()));
            shown(font, "\u{301}", [x, 50])
        };
        assert_eq!(unknown(101), alone(101));
        assert_eq!(unknown(121), [""; 0]);
        // The hyphen after a letter that is hidden, and one that is hidden after a letter.
        let hyphen = |text, at| shown(with_soft_hyphen(minimal()), text, at);
        let dash = |x| [format!("text \"\\u{{ad}}\" 20 at {x} 50 [0.0]")];
        assert_eq!(hyphen("\u{AD}A", [90, 50]), dash(90));
        assert_eq!(hyphen("A\u{AD}", [-12, 50]), dash(0));
        assert_eq!(
            hyphen("A\u{AD}", [90, 50]),
            ["text \"A\" 20 at 90 50 [0.0]"]
        );
    }

    /// The clip to the box from the left and top to the right and bottom, inside those before.
    fn clip(sides: [i32; 4]) -> Record {
        (30, sides.to_vec())
    }

    /// The clip to the triangle of these corners.
    fn clip_to_triangle([a, b, c]: [[i32; 2]; 3]) -> Vec<Record> {
        let corners = [(27, a), (54, b), (54, c)].map(|(kind, at)| (kind, at.to_vec()));
        let mut records = vec![(59, vec![])];
        records.extend(corners);
        records.extend([(61, vec![]), (60, vec![]), (67, vec![1])]);
        records
    }

    fn save() -> Record {
        (33, vec![])
    }

    fn restore() -> Record {
        (34, vec![-1])
    }

    /// [`write`], shown in the box `sides` only, that of the text's own record.
    fn write_in(sides: [i32; 4], text: &str, at: [i32; 2]) -> Record {
        let (kind, mut record) = write(text, at, &[]);
        record[11] = 4;
        record[12..16].copy_from_slice(&sides);
        (kind, record)
    }

    /// The texts among these lines, without what comes after their letters.
    fn texts_of(lines: &[String]) -> Vec<String> {
        let texts = lines.iter().filter_map(|line| line.strip_prefix("text \""));
        let texts = texts.filter_map(|text| text.split('"').next());
        texts.map(str::to_owned).collect()
    }

    #[test]
    fn a_text_that_a_clip_of_the_picture_hides_is_not_in_the_pdf() {
        let set = [on_the_baseline(), font(PLAIN)].concat();
        // 12 pt a letter, 14 up from the baseline: in the clip, and beside it to the right and
        // below.
        let found = |at| {
            let parts = [clip([0, 0, 40, 40]), write("A", at, &[])];
            texts_of(&drawn(&[&set, &parts])).len()
        };
        assert_eq!(
            (found([10, 30]), found([70, 30]), found([10, 80])),
            (1, 0, 0)
        );
        // Its first two letters, the second of which the edge cuts.
        let parts = [clip([0, 0, 40, 40]), write("AAAA", [20, 30], &[])];
        assert_eq!(
            drawn(&[&set, &parts]),
            [
                "clip Nonzero 0 60 m 0 100 l 40 100 l 40 60 l h",
                "text \"AA\" 20 at 20 70 [0.0, 12.0]",
                "end"
            ]
        );
        // After the clip has ended the same text is there.
        let hidden = [
            save(),
            clip([0, 0, 40, 40]),
            write("AAA", [60, 80], &[]),
            restore(),
        ];
        assert_eq!(drawn(&[&set, &hidden]), [""; 0]);
        let after = [write("AAA", [60, 80], &[])];
        assert_eq!(texts_of(&drawn(&[&set, &hidden, &after])), ["AAA"]);
    }

    #[test]
    fn the_box_of_a_text_s_own_record_counts_for_that_text_alone() {
        let set = [on_the_baseline(), font(PLAIN)].concat();
        let found = |parts: &[Record]| texts_of(&drawn(&[&set, parts]));
        let hidden = write_in([0, 0, 10, 10], "AAA", [40, 70]);
        assert_eq!(found(std::slice::from_ref(&hidden)), [""; 0]);
        // One before it and one after it.
        let (first, second) = (write("A", [5, 50], &[]), write("AA", [40, 90], &[]));
        assert_eq!(found(&[first, hidden, second]), ["A", "AA"]);
        // The letters in the box, and in a clip that has not ended too.
        let part = write_in([40, 40, 60, 80], "AAA", [40, 70]);
        assert_eq!(found(std::slice::from_ref(&part)), ["AA"]);
        assert_eq!(found(&[clip([0, 0, 50, 90]), part.clone()]), ["A"]);
        assert_eq!(found(&[clip([0, 0, 40, 90]), part]), [""; 0]);
    }

    #[test]
    fn a_text_that_cannot_be_drawn_makes_no_grey_box_where_a_clip_hides_it() {
        let missing = Asked {
            family: "Not There",
            ..PLAIN
        };
        let set = [on_the_baseline(), font(missing)].concat();
        for text in ["AB", "\u{5D0}", "\u{915}"] {
            for hidden in [
                vec![
                    save(),
                    clip([0, 0, 20, 20]),
                    write(text, [50, 80], &[]),
                    restore(),
                ],
                vec![write_in([0, 0, 20, 20], text, [50, 80])],
                // In a clip that leaves nothing, in the box of a triangle beside it, and in that
                // box but not in the triangle.
                vec![
                    save(),
                    clip([200, 0, 220, 20]),
                    write(text, [50, 80], &[]),
                    restore(),
                ],
                [
                    vec![save()],
                    clip_to_triangle([[0, 0], [40, 0], [0, 40]]),
                    vec![write(text, [50, 80], &[]), restore()],
                ]
                .concat(),
                [
                    vec![save()],
                    clip_to_triangle([[0, 0], [100, 0], [0, 100]]),
                    vec![write(text, [80, 80], &[]), restore()],
                ]
                .concat(),
            ] {
                // Nothing of it is in the report, not even its font.
                assert_eq!(drawn(&[&set, &hidden]), [""; 0], "{text:?}");
            }
            // Where some of it would show, it is one.
            for shown in [
                vec![clip([0, 0, 55, 90]), write(text, [50, 80], &[])],
                vec![write_in([0, 0, 55, 90], text, [50, 80])],
                [
                    clip_to_triangle([[0, 0], [100, 0], [0, 100]]),
                    vec![write(text, [40, 50], &[])],
                ]
                .concat(),
            ] {
                let said = refused(vec![minimal()], &[&set, &shown]);
                assert!(said.contains("whose text cannot all be drawn"), "{said}");
            }
        }
    }

    #[test]
    fn a_text_goes_on_from_one_that_a_clip_hides() {
        let set = [
            vec![(18, vec![1]), align(24 | 1), (27, vec![30, 50])],
            font(PLAIN),
        ]
        .concat();
        let texts = [
            write_in([0, 0, 10, 10], "AA", [0, 0]),
            write("A", [0, 0], &[]),
        ];
        // The first is 24 pt long.
        let lines = drawn(&[&set, &texts]);
        assert_eq!(lines, ["text \"A\" 20 at 54 50 [0.0]"]);
    }

    #[test]
    fn a_text_goes_on_from_the_end_of_spaces() {
        let set = [
            vec![(18, vec![1]), align(24 | 1), (27, vec![50, 50])],
            font(PLAIN),
        ]
        .concat();
        // Two spaces of 5 pt.
        let texts = [write("  ", [0, 0], &[]), write("A", [0, 0], &[])];
        assert_eq!(drawn(&[&set, &texts]), ["text \"A\" 20 at 60 50 [0.0]"]);
    }

    #[test]
    fn the_bars_of_a_text_end_at_the_edges_of_a_clip() {
        let lined = Asked {
            flags: [0, 1, 1, 0],
            ..PLAIN
        };
        let set = [vec![align(24)], font(lined)].concat();
        let bars = |sides| {
            let parts = [clip(sides), write("AAA", [20, 50], &[])];
            let mut lines = drawn(&[&set, &parts]);
            lines.retain(|line| line.starts_with("fill"));
            lines
        };
        // The background is 18 high above the baseline and 5 deep; the lines are 1 thick, one
        // 2 below the baseline and one 5 above it.
        assert_eq!(
            bars([0, 0, 30, 90]),
            [
                "fill Nonzero 20 45 10 23 re",
                "fill Nonzero 20 47 10 1 re",
                "fill Nonzero 20 54 10 1 re",
            ]
        );
        assert_eq!(
            bars([0, 0, 30, 48]),
            ["fill Nonzero 20 52 10 16 re", "fill Nonzero 20 54 10 1 re"]
        );
        // Where no letter shows but the background does.
        assert_eq!(bars([0, 0, 30, 34]), ["fill Nonzero 20 66 10 2 re"]);
        assert_eq!(bars([0, 0, 10, 90]), [""; 0]);
    }

    #[test]
    fn a_letter_at_the_edge_of_a_clip_of_another_form_makes_a_grey_box() {
        let set = [on_the_baseline(), font(PLAIN)].concat();
        let corner = clip_to_triangle([[0, 0], [100, 0], [0, 100]]);
        let parts = |at| [corner.clone(), vec![write("AA", at, &[])]].concat();
        // The upper left half of the picture: well in it, past its edge, and across it.
        assert_eq!(texts_of(&drawn(&[&set, &parts([10, 40])])), ["AA"]);
        assert_eq!(drawn(&[&set, &parts([70, 90])]), [""; 0]);
        let reason = "with a clip other than an upright rectangle that may cut what they draw";
        let cut = |parts: &[Record]| refused(vec![minimal()], &[&set, parts]);
        let said = cut(&parts([45, 50]));
        assert!(said.contains(reason), "{said}");
        // So does a background past its edge, where the letters are in it: down to 5 below the
        // baseline.
        let bar = [
            vec![(18, vec![2])],
            clip_to_triangle([[0, 0], [87, 0], [0, 87]]),
        ]
        .concat();
        assert_eq!(
            texts_of(&drawn(&[&bar, &set, &[write("AA", [10, 50], &[])]])),
            ["AA"]
        );
        let set = [vec![align(24)], font(PLAIN)].concat();
        let cut = |parts: &[Record]| refused(vec![minimal()], &[&set, parts]);
        let said = cut(&[bar, vec![write("AA", [10, 50], &[])]].concat());
        assert!(said.contains(reason), "{said}");
    }

    #[test]
    fn the_place_of_a_letter_counts_for_a_clip_where_its_font_does_not_say_where_its_ink_is() {
        let one = |at| {
            let half = clip_to_triangle([[0, 0], [100, 0], [0, 100]]);
            with_unknown_ink(&[half, vec![write("AA", at, &[])]].concat())
        };
        // In the upper left half of the picture, in the other half, and across the edge between.
        let (lines, notes, _) = one([10, 40]);
        assert_eq!(
            (letters(lines.expect("a drawing")), notes),
            ("AA".to_owned(), vec![])
        );
        let (lines, notes, report) = one([70, 90]);
        assert_eq!((lines, notes, report), (Some(vec![]), vec![], vec![]));
        // The place of the letters is across it here, and where their ink would be is not.
        for at in [[45, 50], [38, 37], [50, 65]] {
            let (lines, notes, _) = one(at);
            let reason = "with a clip other than an upright rectangle that may cut what they draw";
            assert_eq!((lines, notes.len()), (None, 1), "{notes:?}");
            assert!(notes[0].contains(reason), "{notes:?}");
        }
    }

    #[test]
    fn a_clip_cuts_a_text_of_cff_outlines_letter_by_letter() {
        // A crop, a clip, and the box of the text's own record hide the same letters. The sizes
        // are those of `letters_of_cff_outlines_that_a_crop_hides_are_not_in_the_pdf`; an H and
        // an x have their ink from 2 on, and an H is 14.8 wide.
        for (sides, at, shown) in [
            ([0, 50, 100, 100], [10, 50], "g"),
            ([0, 50, 100, 100], [10, 51], "Hgx"),
            ([0, 50, 100, 100], [10, 55], "Hgx-"),
            ([0, 50, 100, 100], [10, 45], ""),
            ([0, 0, 100, 50], [10, 65], ""),
            ([0, 0, 100, 50], [10, 64], "H"),
            ([0, 0, 100, 50], [10, 60], "Hgx"),
            ([20, 0, 80, 100], [7, 50], "gx-"),
            ([20, 0, 80, 100], [8, 50], "Hgx-"),
            ([20, 0, 80, 100], [77, 50], "H"),
            ([20, 0, 80, 100], [79, 50], ""),
        ] {
            let text = || write("Hgx-", at, &[]);
            let [left, top, right, bottom] = sides.map(f64::from);
            let crop = bounds(left, 100.0 - bottom, right - left, bottom - top);
            for (records, visible) in [
                (vec![text()], crop),
                (vec![clip(sides), text()], square()),
                (vec![write_in(sides, "Hgx-", at)], square()),
            ] {
                let records = [font(NOTO), records].concat();
                let (lines, notes, report) = with_noto(&records, visible);
                assert_eq!((notes, report), (vec![], vec![]), "{sides:?} {at:?}");
                assert_eq!(
                    letters(lines.expect("a drawing")),
                    shown,
                    "{sides:?} {at:?}"
                );
            }
        }
        // The upper left half of the picture: an H whose place is across the edge and whose ink is
        // in it, across it, and past it.
        let half = |at| {
            let clip = clip_to_triangle([[0, 0], [100, 0], [0, 100]]);
            let (lines, notes, _) = with_noto(
                &[font(NOTO), clip, vec![write("H", at, &[])]].concat(),
                square(),
            );
            (lines.map(letters), notes.len())
        };
        assert_eq!(half([40, 46]), (Some("H".to_owned()), 0));
        for at in [[40, 48], [60, 52]] {
            assert_eq!(half(at), (None, 1), "{at:?}");
        }
        assert_eq!(half([60, 53]), (Some(String::new()), 0));
    }

    #[test]
    fn the_report_names_no_character_that_is_hidden() {
        // Both characters are in the second font alone.
        let other = remapped(with_ideograph(minimal()), 2, 0xB4, 0x391);
        let book = book(vec![minimal(), renamed(other, "Officewright Twin")]);
        let set = [on_the_baseline(), font(PLAIN)].concat();
        let text = write("\u{391}\u{4E2D}", [10, 50], &[20, 20]);
        let all = [0, 0, 100, 100];
        // The first is from 12 to 15, the other from 30 on: by a clip, and by a crop.
        for (sides, named, hidden) in [
            (all, Some("U+0391"), "U+4E2D"),
            ([28, 0, 100, 100], Some("U+4E2D"), "U+0391"),
            ([0, 0, 28, 100], Some("U+0391"), "U+4E2D"),
            ([60, 0, 100, 100], None, "U+"),
        ] {
            let [left, top, right, bottom] = sides.map(f64::from);
            let crop = bounds(left, 100.0 - bottom, right - left, bottom - top);
            for (clips, visible) in [(vec![clip(sides)], square()), (vec![], crop)] {
                let records = [set.clone(), clips, vec![text.clone()]].concat();
                let (lines, notes, report) =
                    picture(Fonts::new(&book), &records, square(), visible);
                assert_eq!((lines.is_some(), notes), (true, vec![]), "{sides:?}");
                let report = report.concat();
                assert!(!report.contains(hidden), "{sides:?}: {report}");
                let there = named.is_none_or(|named| report.contains(named));
                assert!(there, "{sides:?}: {report}");
            }
        }
    }

    #[test]
    fn a_clip_along_a_row_in_a_font_without_the_ink_of_its_letters_makes_a_grey_box() {
        let one = |sides| with_unknown_ink(&[write_in(sides, "AA", [10, 50])]);
        // The line is 18 pt high above its baseline and 5 pt below: a box that holds all of it,
        // one that cuts its foot, and one above it.
        let (lines, notes, _) = one([0, 20, 90, 70]);
        assert_eq!(
            (letters(lines.expect("a drawing")), notes),
            ("AA".to_owned(), vec![])
        );
        let (lines, notes, _) = one([0, 20, 90, 51]);
        assert_eq!(lines, None);
        let why = "the edge of what shows runs along a line of it whose font does not say";
        assert!(notes.concat().contains(why), "{notes:?}");
        let (lines, notes, _) = one([0, 0, 90, 20]);
        assert_eq!((lines, notes), (Some(vec![]), vec![]));
    }

    #[test]
    fn a_background_is_cut_to_what_shows() {
        let set = [vec![align(24)], font(PLAIN)].concat();
        let text = [write("AA", [-10, 5], &[30_000_000, 30_000_000])];
        let lines = drawn(&[&set, &text]);
        // From the picture's left edge to its right, and at its upper edge.
        assert_eq!(lines[0], "fill Nonzero 0 90 100 10 re");
        assert_eq!(lines[1], "text \"A\" 20 at -10 95 [0.0]");
    }

    #[test]
    fn the_bars_of_a_turned_text_end_at_the_edges_of_what_shows() {
        let asked = Asked {
            turned: 450,
            flags: [0, 1, 1, 0],
            ..PLAIN
        };
        let set = [vec![align(24)], font(asked)].concat();
        // From the middle to past the upper right corner, and from past the lower left one.
        for (at, bars) in [([50, 50], 3), ([-20, 120], 3), ([150, 150], 0)] {
            let lines = drawn(&[&set, &[write("AAAAAAAAAA", at, &[])]]);
            let fills: Vec<&String> = lines
                .iter()
                .filter(|line| line.starts_with("fill"))
                .collect();
            assert_eq!(fills.len(), bars, "{lines:?}");
            for fill in fills {
                let numbers = fill.split(' ').filter_map(|word| word.parse::<f64>().ok());
                let numbers: Vec<f64> = numbers.collect();
                assert!(numbers.len() >= 8, "{fill}");
                assert!(
                    numbers.iter().all(|at| (0.0..=100.0).contains(at)),
                    "{fill}"
                );
                assert!(
                    numbers.iter().any(|at| *at == 0.0 || *at == 100.0),
                    "{fill}"
                );
            }
        }
    }

    #[test]
    fn a_text_that_cannot_be_drawn_makes_the_picture_a_grey_box_and_leaves_nothing_of_it() {
        // Before it a text in a font that is not there, which the report would name.
        let first = Asked {
            family: "Not There",
            ..PLAIN
        };
        let before = [
            on_the_baseline(),
            font(first),
            vec![write("A", [5, 50], &[])],
        ]
        .concat();
        let one = |asked, text: &str| {
            let second = [font(asked), vec![write(text, [50, 50], &[])]].concat();
            let fonts = vec![minimal(), renamed(minimal(), "Officewright Twin")];
            refused(fonts, &[&before, &second])
        };
        for (text, why) in [
            (
                "AB",
                "no font has some of its characters of the Latin script",
            ),
            ("A\u{5D0}", "right-to-left"),
            ("A\u{627}", "right-to-left"),
            ("A\u{915}", "the letters of the Devanagari script join"),
            (
                "A\u{E000}",
                "the symbols of \"Officewright Test\" are in no other font",
            ),
        ] {
            let said = one(PLAIN, text);
            assert!(said.contains(why), "{said}");
        }
        let vertical = Asked {
            family: "@Officewright Test",
            ..PLAIN
        };
        assert!(one(vertical, "A").contains("vertical writing"));
        for (height, why) in [(-40_000, "larger than"), (40_000_000, "larger than")] {
            let said = one(Asked { height, ..PLAIN }, "A");
            assert!(said.contains(why), "{said}");
        }
        // One that the picture says is read from the right.
        let mut text = write("A", [50, 50], &[]);
        text.1[11] = 0x80;
        let said = refused(vec![minimal()], &[&before, &font(PLAIN), &[text]]);
        assert!(said.contains("right-to-left"), "{said}");
        // No font at all, and one whose license forbids to embed it.
        assert!(refused(Vec::new(), &[&before]).contains("no font has some of its"));
        let restricted = patched(minimal(), b"OS/2", 8, &2_u16.to_be_bytes());
        let said = refused(vec![restricted], &[&before]);
        assert!(
            said.contains("the text in Officewright Test is not drawn: "),
            "{said}"
        );
        // One too small for a PDF.
        let book = book(vec![minimal()]);
        let tiny = bounds(0.0, 0.0, 0.04, 0.04);
        let (lines, notes, _) = picture(Fonts::new(&book), &before, tiny, tiny);
        assert_eq!(lines, None);
        assert!(notes.concat().contains("smaller than"), "{notes:?}");
    }

    #[test]
    fn a_text_after_one_whose_length_is_not_known_cannot_be_drawn() {
        // The first text is beside the picture and has a letter no font has; the second goes on
        // from its end.
        let start = |mode| {
            let set = vec![(18, vec![1]), align(24 | mode), (27, vec![-200, 50])];
            [set, font(PLAIN)].concat()
        };
        let texts = [write("AB", [-200, 50], &[]), write("A", [50, 50], &[])];
        assert_eq!(drawn(&[&start(0), &texts]).len(), 1);
        let said = refused(vec![minimal()], &[&start(1), &texts]);
        assert!(said.contains("no font has"), "{said}");
        // A blank one takes nothing away, and one after it is at no known place either.
        let blank = [write("AB", [-200, 50], &[]), write(" ", [50, 50], &[])];
        assert_eq!(drawn(&[&start(1), &blank]), [""; 0]);
        let said = refused(vec![minimal()], &[&start(1), &blank, &texts[1..]]);
        assert!(said.contains("no font has"), "{said}");
    }

    #[test]
    fn the_fonts_of_a_picture_are_those_of_the_document_and_in_the_report() {
        let serif = with_family(minimal(), "Times New Roman");
        let sans = with_family(minimal(), "Arial");
        let mono = with_family(minimal(), "Courier New");
        let book = book(vec![minimal(), serif, sans, mono]);
        let write_in = |fonts: Fonts<'_>, family, design| {
            let asked = Asked {
                family,
                design,
                ..PLAIN
            };
            let set = [on_the_baseline(), font(asked)].concat();
            let records = [set, vec![write("AA", [10, 50], &[])]].concat();
            let (lines, notes, report) = picture(fonts, &records, square(), square());
            assert_eq!(lines.map(|lines| lines.len()), Some(1));
            assert_eq!(notes, [""; 0]);
            report.concat()
        };
        // What the picture says of the design of a font that is not there: its family (serif,
        // sans serif) or its pitch; Arial without that.
        for (design, taken) in [
            (0x10, "Times New Roman"),
            (0x20, "Arial"),
            (0x31, "Courier New"),
            (0, "Arial"),
        ] {
            let report = write_in(Fonts::new(&book), "Not There", design);
            assert!(
                report.starts_with(&format!("\"Not There\" → \"{taken}\"")),
                "{report}"
            );
            // A font without a name is the common one, and no substitute.
            assert_eq!(write_in(Fonts::new(&book), "", design), "");
        }
        // The document's font table wins, and what a picture says of a font does not count for
        // the document's own text in it.
        let mut document = Document::default();
        document.add_font(FontDescription::new("Not There").with_design(FontDesign::Monospace));
        let listed = Fonts::for_document(&book, &document);
        let report = write_in(listed, "Not There", 0x10);
        assert!(
            report.starts_with("\"Not There\" → \"Courier New\""),
            "{report}"
        );
        let mut fonts = Fonts::new(&book);
        let picture = fonts.for_picture("Not There", false, false, FontDesign::SansSerif);
        let own = fonts.choose("Not There", false, false);
        assert_ne!(picture.choice.face, own.face);
    }

    #[test]
    fn the_report_names_no_font_of_a_text_that_is_not_drawn() {
        let missing = Asked {
            family: "Not There",
            ..PLAIN
        };
        let text = [
            on_the_baseline(),
            font(missing),
            vec![write("A", [10, 50], &[])],
        ]
        .concat();
        let book = book(vec![minimal()]);
        let report = |records: &[Record], most| {
            let records: Vec<(u32, &[i32])> = records
                .iter()
                .map(|(kind, data)| (*kind, &data[..]))
                .collect();
            let [id] = ids();
            let mut metafiles = Metafiles::allowing(most);
            let file = emf(100, 100, &records);
            let within = (square(), bounds(0.0, 0.0, 100.0, 80.0));
            let (lines, _, report) =
                drawn_with(Fonts::new(&book), &mut metafiles, id, &file, within);
            (lines.is_some(), !report.is_empty())
        };
        assert_eq!(report(&text, MAX_COST), (true, true));
        // In a clip beside what shows.
        let clip = vec![(30, vec![200, 200, 300, 300])];
        assert_eq!(
            report(&[clip, text.clone()].concat(), MAX_COST),
            (true, false)
        );
        // In a picture with a curve for whose cutting there is no room.
        let curve = vec![(85, vec![0, 0, 99, 99, 4, 0, 50, 50 << 16, 50 << 16 | 50])];
        let records = [text, curve].concat();
        assert_eq!(report(&records, MAX_COST), (true, true));
        let own = 2 * PATH_COST + CHARACTER_COST + 1 + 3;
        assert_eq!(report(&records, own), (false, false));
    }

    #[test]
    fn a_character_the_font_lacks_is_drawn_in_another_that_has_it() {
        let han = renamed(with_ideograph(minimal()), "Officewright Twin");
        let book = book(vec![minimal(), han]);
        let set = [on_the_baseline(), font(PLAIN)].concat();
        let records = [set, vec![write("A\u{4E2D}A", [10, 50], &[])]].concat();
        let (lines, notes, report) = picture(Fonts::new(&book), &records, square(), square());
        assert_eq!(
            lines.expect("a drawing"),
            [
                "text \"A\" 20 at 10 50 [0.0]",
                "text \"\u{4E2D}\" 20 at 22 50 [0.0]",
                "text \"A\" 20 at 34 50 [0.0]",
            ]
        );
        assert_eq!((notes.len(), report.len()), (0, 1), "{report:?}");
        assert!(report[0].contains("U+4E2D"), "{report:?}");
    }

    #[test]
    fn a_style_the_font_lacks_is_made_of_the_plain_one() {
        // FW_SEMIBOLD is bold, and less is not.
        for (weight, italic, look, style) in [
            (500, 0, "", ""),
            (600, 0, " bolder 0.667", "synthetic bold"),
            (400, 1, " leaning 0.333", "synthetic italic"),
        ] {
            let asked = Asked {
                weight,
                flags: [italic, 0, 0, 0],
                ..PLAIN
            };
            let text = vec![write("A", [10, 50], &[])];
            let records = [on_the_baseline(), font(asked), text].concat();
            let book = book(vec![minimal()]);
            let (lines, _, report) = picture(Fonts::new(&book), &records, square(), square());
            let line = format!("text \"A\" 20 at 10 50 [0.0]{look}");
            assert_eq!(lines, Some(vec![line]));
            assert!(report.concat().ends_with(style), "{report:?}");
            assert_eq!(report.len(), usize::from(!style.is_empty()));
        }
    }

    #[test]
    fn a_text_whose_font_has_no_fallback_is_drawn_in_any_that_has_it() {
        // The book has none of the fonts that stand in for one that is not there.
        let asked = Asked {
            family: "Not There",
            ..PLAIN
        };
        let text = vec![write("A", [10, 50], &[])];
        let records = [on_the_baseline(), font(asked), text].concat();
        let book = book(vec![minimal()]);
        let (lines, _, report) = picture(Fonts::new(&book), &records, square(), square());
        assert_eq!(
            lines.expect("a drawing").concat(),
            "text \"A\" 20 at 10 50 [0.0]"
        );
        assert!(report.concat().contains("Not There"), "{report:?}");
    }

    #[test]
    fn symbols_are_those_of_their_font_or_the_characters_they_stand_for() {
        let one = |fonts, family, text| {
            let asked = Asked {
                family,
                // The character set of symbols.
                flags: [0, 0, 0, 2],
                ..PLAIN
            };
            let set = [on_the_baseline(), font(asked)].concat();
            let records = [set, vec![write(text, [10, 50], &[])]].concat();
            let book = book(fonts);
            picture(Fonts::new(&book), &records, square(), square())
        };
        let drawn = |text: &str| Some(vec![format!("text {text:?} 20 at 10 50 [0.0]")]);
        // A symbol font that is there has the code itself.
        let symbols = || renamed(with_symbol_cmap(minimal()), "Officewright Twin");
        for text in ["A", "\u{F041}"] {
            let said = one(vec![minimal(), symbols()], "Officewright Twin", text);
            assert_eq!(said, (drawn("\u{F041}"), Vec::new(), Vec::new()));
        }
        // Another font has the character of its low byte.
        let said = one(vec![minimal()], TEST, "A");
        assert_eq!(said, (drawn("A"), Vec::new(), Vec::new()));
        // Symbol is not there, but its alpha has a character of its own.
        let alpha = remapped(minimal(), 3, 0xC1, 0x391);
        let (lines, notes, report) = one(vec![alpha], "Symbol", "A");
        assert_eq!((lines, notes), (drawn("\u{391}"), Vec::new()));
        let named = "\"Symbol\" is not installed: its symbols are drawn as";
        assert!(
            report.iter().any(|said| said.starts_with(named)),
            "{report:?}"
        );
        // A code it lacks is no letter of another font.
        let (lines, notes, _) = one(vec![minimal(), symbols()], "Officewright Twin", "A\u{F042}");
        assert_eq!(lines, None);
        let why = "the symbols of \"Officewright Twin\" are in no other font";
        assert!(notes.concat().contains(why), "{notes:?}");
        // The space of a symbol font is one in every font, here underlined, to be seen.
        let asked = Asked {
            family: "Webdings",
            flags: [0, 1, 0, 2],
            ..PLAIN
        };
        let set = [on_the_baseline(), font(asked)].concat();
        let records = [set, vec![write("\u{F020}", [10, 50], &[9])]].concat();
        let book = book(vec![minimal()]);
        let (lines, notes, _) = picture(Fonts::new(&book), &records, square(), square());
        assert!(lines.is_some_and(|lines| !lines.is_empty()) && notes.is_empty());
        // Another font of symbols that is not there: no letter in their place, nor what a third
        // has for the code.
        for fonts in [vec![minimal()], vec![minimal(), symbols()]] {
            let (lines, notes, report) = one(fonts, "Webdings", "A");
            assert_eq!((lines, report), (None, Vec::new()));
            assert!(
                notes.concat().contains("the symbols of \"Webdings\""),
                "{notes:?}"
            );
        }
    }

    #[test]
    fn characters_that_show_nothing_take_no_font() {
        let set = [on_the_baseline(), font(PLAIN)].concat();
        // A mark of direction, a tab, and a space of its own that the font has not.
        let text = [write("A\u{200E}\tA\u{A0}A", [10, 50], &[])];
        assert_eq!(
            drawn(&[&set, &text]),
            ["text \"AAA\" 20 at 10 50 [0.0, 12.0, 29.0]"].map(|line| line
                .replace("AAA", "AA A")
                .replace("12.0, 29", "12.0, 24.0, 29"))
        );
    }

    #[test]
    fn whatever_numbers_a_text_has_the_pdf_takes_it() {
        // Each picture goes into a PDF, which refuses what is past its limits.
        let far = i32::MAX;
        for turned in [0, 1, 450, 900, 1799, far] {
            for (height, width) in [(-20, 0), (-20, 1), (-20, far), (-30_000, 0), (far, 1)] {
                for advances in [[far, -far, far], [-40_000, 80_000, 0], [0, 0, 0]] {
                    let asked = Asked {
                        height,
                        width,
                        turned,
                        flags: [1, 1, 1, 0],
                        weight: 700,
                        ..PLAIN
                    };
                    for at in [[50, 50], [-32_000, 50], [far, -far]] {
                        let text = vec![write("AAA", at, &advances)];
                        let records = [font(asked), text].concat();
                        for whole in [square(), bounds(0.0, 0.0, 1e300, 1e-3)] {
                            let book = book(vec![minimal()]);
                            picture(Fonts::new(&book), &records, whole, square());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_text_costs_its_characters_and_its_lines() {
        let cost = |mode, flags, text| {
            let set = [vec![(18, vec![mode])], font(Asked { flags, ..PLAIN })].concat();
            let records = [set, vec![write(text, [10, 50], &[])]].concat();
            let records: Vec<(u32, &[i32])> = records
                .iter()
                .map(|(kind, data)| (*kind, &data[..]))
                .collect();
            let [id] = ids();
            let mut metafiles = Metafiles::default();
            let book = book(vec![minimal()]);
            let file = emf(100, 100, &records);
            drawn_with(
                Fonts::new(&book),
                &mut metafiles,
                id,
                &file,
                (square(), square()),
            );
            MAX_COST - metafiles.left
        };
        let (text, character, line) = (
            super::super::PATH_COST,
            super::super::CHARACTER_COST,
            super::super::PATH_COST + 4,
        );
        assert_eq!(cost(1, [0; 4], "A"), text + character);
        assert_eq!(cost(1, [0; 4], "AAA A"), text + 5 * character);
        // The background and the lines under and through it are paths.
        assert_eq!(cost(2, [0, 1, 1, 0], "A"), text + character + 3 * line);
        // So does one that cannot be drawn, and one that shows nothing.
        assert_eq!(cost(1, [0; 4], "B"), text + character);
        assert_eq!(cost(1, [0; 4], "   "), text + 3 * character);
    }
}
