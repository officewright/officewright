//! Rendering into PDF: a document of the layout IR laid out on pages, and every page
//! painted with `officewright-pdf`.

use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use officewright_core::{Color, PageSize, Pt};
use officewright_font::{FaceId, FontBook, FontOrigin, GlyphId};
use officewright_pdf as pdf;

use self::images::Images;
use self::turn::Turn;
use crate::display::{
    DisplayItem, DrawnGlyph, GlyphItem, ImageItem, LineItem, LineStyle, Point, UnderlineDashes,
    drawn_upright,
};
use crate::error::{Error, Result};
use crate::fonts::Fonts;
use crate::ir::{Crop, Document, ImageFormat, ImageId, LinkTarget};
use crate::pages::{self, Page, PageSink};
use crate::report::{LayoutReport, Location, ReportKind};
use crate::shape::Shaper;

mod images;
mod metafiles;
mod turn;

/// The most pages a document is laid out on unless [`RenderOptions`] say otherwise.
pub const DEFAULT_MAX_PAGES: usize = 100_000;

/// The width of the stroke that draws synthetic bold, as a share of the size. Hypothesis
/// until Word's PDF of a font with no bold face (a rule document still to come, #186).
const SYNTHETIC_BOLD_STROKE: f64 = 1.0 / 30.0;

/// The slant of synthetic italic, as a tangent. Hypothesis until the rasters of Word's
/// render of `E-italic-missing.docx` are measured.
const SYNTHETIC_ITALIC_SKEW: f64 = 1.0 / 3.0;

/// The most half-waves a wavy line is drawn with: a longer one is drawn straight, so that
/// no line makes a path without bound.
const MAX_HALF_WAVES: f64 = 4096.0;

/// The period of the wave of a wavy underline, in points whatever the size, as Word's
/// references of `E-underline.docx` (11 pt) and `E-underline-24.docx` (24 pt) show it
/// (#309).
const WAVE_PERIOD: f64 = 2.4;

/// The grey of the box drawn for a picture whose format cannot be drawn.
const PLACEHOLDER: Color = Color::rgb(0xC0, 0xC0, 0xC0);

/// The farthest a position may be from a page's corner, and the largest a picture or a
/// length of a dash may be, in a PDF: 32767 pt, the largest real number a PDF 1.4 reader
/// must read (PDF Reference 1.4, Appendix C), which `officewright-pdf` checks. The
/// painter keeps within it.
const PDF_LIMIT: f64 = 32767.0;

/// The thickest line drawn: the longest dash of a pattern, a shape's long dash, is eight
/// times the width, and a line is cut to a margin of four widths around the page, so that
/// every dash and the margin stay within [`PDF_LIMIT`]. Only a font with broken metrics
/// asks for more, and that is reported.
const MAX_LINE_WIDTH: f64 = PDF_LIMIT / 8.0;

/// The smallest side of a page a PDF holds (PDF Reference 1.4, Appendix C), which
/// `officewright-pdf` checks; a smaller page is made this large, and that is reported.
const MIN_PAGE_SIDE: f64 = 3.0;

/// The smallest width or height of a picture that `officewright-pdf` draws; a smaller
/// picture shows nothing, and is not drawn.
const MIN_PICTURE: f64 = 0.01;

/// How a document is rendered into PDF: the most pages it may take, the fonts besides
/// those of the document that the book of [`font_book`](Self::font_book) holds, and how
/// the PDF's streams are compressed.
///
/// ```
/// use officewright_layout::RenderOptions;
///
/// let options = RenderOptions::new()
///     .with_max_pages(500)
///     .with_system_fonts(false)
///     .with_font_dir("fonts");
/// assert_eq!(options.max_pages(), 500);
/// assert!(!options.system_fonts());
/// ```
#[derive(Clone)]
pub struct RenderOptions {
    max_pages: usize,
    system_fonts: bool,
    font_dirs: Vec<PathBuf>,
    fonts: Vec<Arc<[u8]>>,
    compression: pdf::Compression,
}

impl fmt::Debug for RenderOptions {
    /// The options, with the length of each font in memory rather than its bytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lengths: Vec<usize> = self.fonts.iter().map(|data| data.len()).collect();
        f.debug_struct("RenderOptions")
            .field("max_pages", &self.max_pages)
            .field("system_fonts", &self.system_fonts)
            .field("font_dirs", &self.font_dirs)
            .field("font_data_lengths", &lengths)
            .field("compression", &self.compression)
            .finish()
    }
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderOptions {
    /// At most [`DEFAULT_MAX_PAGES`] pages, with the system's fonts, compressed with Flate.
    pub fn new() -> Self {
        Self {
            max_pages: DEFAULT_MAX_PAGES,
            system_fonts: true,
            font_dirs: Vec::new(),
            fonts: Vec::new(),
            compression: pdf::Compression::Flate,
        }
    }

    /// The most pages the document may take; past it, rendering fails with
    /// [`Error::TooManyPages`].
    pub fn with_max_pages(mut self, max_pages: usize) -> Self {
        self.max_pages = max_pages;
        self
    }

    /// Whether the fonts installed on the system are used, after those given here.
    pub fn with_system_fonts(mut self, system_fonts: bool) -> Self {
        self.system_fonts = system_fonts;
        self
    }

    /// Adds the fonts of a directory, searched before the system's.
    pub fn with_font_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.font_dirs.push(dir.into());
        self
    }

    /// Adds a font file held in memory (TrueType, OpenType or a collection), searched
    /// before the system's.
    pub fn with_font_data(mut self, data: impl Into<Arc<[u8]>>) -> Self {
        self.fonts.push(data.into());
        self
    }

    /// How the PDF's streams are compressed.
    pub fn with_compression(mut self, compression: pdf::Compression) -> Self {
        self.compression = compression;
        self
    }

    /// The most pages the document may take.
    pub fn max_pages(&self) -> usize {
        self.max_pages
    }

    /// Whether the system's fonts are used.
    pub fn system_fonts(&self) -> bool {
        self.system_fonts
    }

    /// How the PDF's streams are compressed.
    pub fn compression(&self) -> pdf::Compression {
        self.compression
    }

    /// A book of the fonts these options give: those in memory, then those of the
    /// directories in order, then the system's if they are used. A producer adds the
    /// document's own fonts to it before rendering.
    ///
    /// # Errors
    ///
    /// When a font in memory cannot be read, or a directory cannot be listed. Fonts in a
    /// directory that cannot be read are skipped, and listed by
    /// [`FontBook::skipped`].
    pub fn font_book(&self) -> officewright_font::Result<FontBook> {
        let mut book = FontBook::new();
        for data in &self.fonts {
            book.add_bytes(data.clone(), FontOrigin::User)?;
        }
        for dir in &self.font_dirs {
            book.add_dir(dir)?;
        }
        if self.system_fonts {
            book.add_system_fonts();
        }
        Ok(book)
    }
}

/// A document rendered into PDF, and the report of what the layout did differently
/// from Word.
#[derive(Debug)]
pub struct Rendered {
    pdf: pdf::Document,
    report: LayoutReport,
}

impl Rendered {
    /// The PDF, to save or write.
    pub fn pdf(&self) -> &pdf::Document {
        &self.pdf
    }

    /// What the layout did differently from Word: substitutions, omissions, clamps. What only
    /// shows once the PDF is written is added by [`write_to`](Self::write_to),
    /// [`save`](Self::save) and [`into_bytes`](Self::into_bytes).
    pub fn report(&self) -> &LayoutReport {
        &self.report
    }

    /// Writes the PDF to `out` and returns the whole report. The parts that crops leave of the
    /// pictures are cut out of their files now; the report names those that cannot be, and are
    /// grey boxes in the PDF.
    ///
    /// # Errors
    ///
    /// Those of [`write_to`](pdf::Document::write_to) of the PDF.
    ///
    /// ```
    /// use officewright_core::PageSize;
    /// use officewright_font::FontBook;
    /// use officewright_layout::ir::{Document, PageSetup, Section};
    /// use officewright_layout::{RenderOptions, render_pdf};
    ///
    /// let mut document = Document::default();
    /// document.add_section(Section::new(PageSetup::new(PageSize::A4)));
    /// let render = || render_pdf(&document, &FontBook::new(), &RenderOptions::new());
    /// let mut written = Vec::new();
    /// let report = render()?.write_to(&mut written)?;
    /// assert_eq!(render()?.into_bytes()?, (written, report));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn write_to(self, out: impl Write) -> pdf::Result<LayoutReport> {
        let uncut = self.pdf.write_naming_uncut(out)?;
        Ok(with_uncut(self.report, &uncut))
    }

    /// Writes the PDF to the file at `path`, as [`write_to`](Self::write_to) does, and returns
    /// the whole report.
    ///
    /// # Errors
    ///
    /// Those of [`save`](pdf::Document::save) of the PDF.
    pub fn save(self, path: impl AsRef<Path>) -> pdf::Result<LayoutReport> {
        let uncut = self.pdf.save_naming_uncut(path)?;
        Ok(with_uncut(self.report, &uncut))
    }

    /// The PDF in memory, as [`write_to`](Self::write_to) writes it, and the whole report.
    ///
    /// # Errors
    ///
    /// Those of [`write_to`](pdf::Document::write_to) of the PDF.
    pub fn into_bytes(self) -> pdf::Result<(Vec<u8>, LayoutReport)> {
        let (bytes, uncut) = self.pdf.into_bytes_naming_uncut()?;
        Ok((bytes, with_uncut(self.report, &uncut)))
    }

    /// The PDF and the report.
    pub fn into_parts(self) -> (pdf::Document, LayoutReport) {
        (self.pdf, self.report)
    }
}

/// `report` with an entry for each reason why parts of pictures are not cut.
fn with_uncut(mut report: LayoutReport, parts: &[pdf::UncutPart]) -> LayoutReport {
    let mut messages: Vec<&str> = Vec::new();
    for part in parts {
        let message = uncut(part.why);
        if !messages.contains(&message) {
            messages.push(message);
            let kind = ReportKind::FeatureUnsupported;
            report.push(kind, Location::default(), message.to_owned());
        }
    }
    report
}

/// Renders `document` into PDF with the fonts of `fonts`: checks it
/// ([`Document::validate`]), brings its values within Word's limits
/// ([`Document::clamp`]), lays it out on pages and paints every page. The text is laid
/// out in the fonts of `fonts` alone: the font settings of `options` make such a book
/// with [`RenderOptions::font_book`], to which a producer adds the document's own fonts.
///
/// # Errors
///
/// [`Error::InvalidDocument`] or [`Error::NestingTooDeep`] for a document its producer
/// built wrongly, [`Error::TooManyPages`] past the options' limit, and [`Error::Pdf`]
/// when the PDF cannot be made.
///
/// ```
/// use officewright_core::PageSize;
/// use officewright_font::FontBook;
/// use officewright_layout::ir::{Document, PageSetup, Paragraph, RunStyle, Section};
/// use officewright_layout::{RenderOptions, render_pdf};
///
/// let mut document = Document::default();
/// let style = document.add_run_style(RunStyle::default());
/// document.add_section(
///     Section::new(PageSetup::new(PageSize::A4)).with_blocks([Paragraph::new(style).into()]),
/// );
/// let rendered = render_pdf(&document, &FontBook::new(), &RenderOptions::new())?;
/// assert_eq!(rendered.pdf().page_count(), 1);
/// # Ok::<(), officewright_layout::Error>(())
/// ```
pub fn render_pdf(
    document: &Document,
    fonts: &FontBook,
    options: &RenderOptions,
) -> Result<Rendered> {
    render(document, fonts, options).map(|(rendered, _)| rendered)
}

/// [`render_pdf`], with the most pages that were laid out and not yet painted at once.
fn render(
    document: &Document,
    fonts: &FontBook,
    options: &RenderOptions,
) -> Result<(Rendered, usize)> {
    document.validate()?;
    let mut document = document.clone();
    let mut report = document.clamp();
    let mut layout_fonts = Fonts::for_document(fonts, &document);
    let mut shaper = Shaper::new();
    let images = RefCell::new(Images::default());
    // Each page is painted as soon as it is laid out, and dropped (#332).
    let mut painted = pages::paginate_into(
        &document,
        &mut layout_fonts,
        &mut shaper,
        options.max_pages,
        || PdfPages::new(&document, &images, options.compression),
    )?;
    painted.add_links();
    // Only the last pass's painting is reported, after what the layout reported, as when
    // the pages were painted once they were all laid out.
    for (kind, location, message) in painted.notes.entries {
        layout_fonts.report_once(kind, &location, message);
    }
    report.extend(layout_fonts.into_report());
    let waiting = painted.most_waiting;
    Ok((
        Rendered {
            pdf: painted.pdf,
            report,
        },
        waiting,
    ))
}

/// A PDF that pages are painted into as they are laid out: what a [`Painter`] keeps from
/// page to page.
struct PdfPages<'a> {
    document: &'a Document,
    pdf_fonts: PdfFonts,
    images: &'a RefCell<Images>,
    pdf: pdf::Document,
    /// What painting reported, for the report of the layout pass whose PDF this is.
    notes: Notes,
    links: Links,
    /// The pages painted, and the most pages laid out and not yet painted at once.
    painted: usize,
    most_waiting: usize,
}

/// The bookmarks painted so far, and the links, which wait for the last page: a page may
/// link to a bookmark that a later page shows, or that no page shows, as it is in content
/// that is left out or cut off.
#[derive(Default)]
struct Links {
    /// The names of the bookmarks given a destination: the first of each name.
    bookmarks: HashSet<Arc<str>>,
    /// The names of the bookmarks left out, as a PDF cannot hold them.
    refused: HashSet<Arc<str>>,
    /// Each link: its page's index, its box and where it goes, in the order the pages
    /// paint them.
    waiting: Vec<(usize, Bounds, Arc<LinkTarget>)>,
}

#[cfg(test)]
thread_local! {
    /// How many link targets [`Links::add_to`] has made and checked for the PDF on this
    /// thread, for the tests that bound that work.
    static TARGETS_CHECKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The most characters of a name that a message of the report quotes.
const QUOTED_NAME: usize = 64;

impl Links {
    /// Adds the links to the pages of `pdf`, once every page is painted, each page's in the
    /// order it paints them, which viewers move through them in: those to a URI, and
    /// those to a bookmark that a page shows, to the first destination of its name. The
    /// others are left out, and noted in `notes`.
    fn add_to(&mut self, pdf: &mut pdf::Document, notes: &mut Notes) {
        // Each target is made for the PDF and checked once, and every box of every link to
        // it takes it as it is: a target many links go to costs its length once (#581,
        // #621). The map holds each target's `Arc`, so that no other comes to have its
        // address while the map is kept.
        let mut made: HashMap<
            *const LinkTarget,
            (Arc<LinkTarget>, Option<pdf::CheckedLinkTarget>),
        > = HashMap::new();
        for (page, (x, y, width, height), target) in std::mem::take(&mut self.waiting) {
            let checked = match made.entry(Arc::as_ptr(&target)) {
                Entry::Occupied(entry) => entry.get().1.clone(),
                Entry::Vacant(entry) => {
                    let checked = self.check(&target, notes);
                    entry.insert((target, checked.clone()));
                    checked
                }
            };
            let Some(checked) = checked else {
                continue;
            };
            if let Some(Err(error)) = pdf
                .page_mut(page)
                .map(|pdf_page| pdf_page.add_checked_link(x, y, width, height, &checked))
            {
                notes.link_left_out(&error);
            }
        }
    }

    /// `target` made and checked for the PDF's links: a URI, or the first destination of a
    /// bookmark's name that a page shows; `None`, noted in `notes`, where a PDF cannot hold
    /// it or the bookmark is on no page.
    fn check(&self, target: &LinkTarget, notes: &mut Notes) -> Option<pdf::CheckedLinkTarget> {
        #[cfg(test)]
        TARGETS_CHECKED.with(|checked| checked.set(checked.get() + 1));
        let made = match target {
            LinkTarget::Uri(uri) => pdf::LinkTarget::Uri(uri.clone()),
            LinkTarget::Bookmark(name) if self.bookmarks.contains(name.as_str()) => {
                pdf::LinkTarget::Destination(name.clone())
            }
            LinkTarget::Bookmark(name) => {
                let (kind, why) = if self.refused.contains(name.as_str()) {
                    (ReportKind::ValueClamped, "which a PDF cannot hold")
                } else {
                    (ReportKind::FeatureUnsupported, "which no page shows")
                };
                let mut quoted: String = name.chars().take(QUOTED_NAME).collect();
                if quoted.len() < name.len() {
                    quoted.push('…');
                }
                notes.add(
                    kind,
                    &Location::default(),
                    format!("a link to the bookmark {quoted:?}, {why}, is left out"),
                );
                return None;
            }
        };
        made.check()
            .map_err(|error| notes.link_left_out(&error))
            .ok()
    }
}

/// An entry of the report: its kind, where, and what.
type Note = (ReportKind, Location, String);

/// What painting reported, each message once (as the report takes it), in the order it
/// came: a note can come once for every item drawn, such as every line too thick.
#[derive(Default)]
struct Notes {
    entries: Vec<Note>,
    messages: HashSet<String>,
}

impl<'a> PdfPages<'a> {
    /// The PDF of a layout pass that starts now.
    fn new(
        document: &'a Document,
        images: &'a RefCell<Images>,
        compression: pdf::Compression,
    ) -> Self {
        images.borrow_mut().metafiles.start_pass();
        let mut pdf = pdf::Document::new();
        pdf.set_compression(compression);
        Self {
            document,
            pdf_fonts: HashMap::new(),
            images,
            pdf,
            notes: Notes::default(),
            links: Links::default(),
            painted: 0,
            most_waiting: 0,
        }
    }

    /// Adds the links, once every page is painted ([`Links::add_to`]).
    fn add_links(&mut self) {
        self.links.add_to(&mut self.pdf, &mut self.notes);
    }
}

impl PageSink for PdfPages<'_> {
    fn take(&mut self, page: Page, made: usize, fonts: &mut Fonts<'_>) -> Result<()> {
        self.most_waiting = self.most_waiting.max(made.saturating_sub(self.painted));
        self.painted += 1;
        let mut painter = Painter {
            document: self.document,
            fonts,
            pdf_fonts: std::mem::take(&mut self.pdf_fonts),
            images: self.images.take(),
            pdf: std::mem::take(&mut self.pdf),
            notes: std::mem::take(&mut self.notes),
            links: std::mem::take(&mut self.links),
        };
        let painted = painter.page(&page);
        self.pdf_fonts = painter.pdf_fonts;
        self.images.replace(painter.images);
        self.pdf = painter.pdf;
        self.notes = painter.notes;
        self.links = painter.links;
        painted
    }
}

/// The PDF font of every face drawn so far, apart for a face drawn as itself and as the
/// substitute of a font Word writes with its typographic ascent (`true`); for one that cannot
/// be embedded what the report says of it.
type PdfFonts = HashMap<(FaceId, bool), std::result::Result<pdf::Font, String>>;

/// Paints pages of display items into a PDF.
struct Painter<'a, 'f, 'b> {
    document: &'a Document,
    fonts: &'f mut Fonts<'b>,
    pdf_fonts: PdfFonts,
    /// The PDF images of the pictures drawn so far.
    images: Images,
    pdf: pdf::Document,
    /// What painting reported.
    notes: Notes,
    links: Links,
}

impl Notes {
    /// Notes `message` for the report, kept with the PDF of its layout pass, so that a
    /// pass whose PDF is dropped leaves nothing in the report.
    fn add(&mut self, kind: ReportKind, location: &Location, message: String) {
        if self.messages.insert(message.clone()) {
            self.entries.push((kind, location.clone(), message));
        }
    }

    /// Notes a link that the PDF does not take, such as one to a URI longer than a PDF
    /// holds, or past the most links a page holds.
    fn link_left_out(&mut self, error: &pdf::Error) {
        self.add(
            ReportKind::ValueClamped,
            &Location::default(),
            format!("a link is left out, as a PDF cannot hold it: {error}"),
        );
    }
}

impl Painter<'_, '_, '_> {
    /// Notes `message` for the report, as [`Notes::add`] does.
    fn note(&mut self, kind: ReportKind, location: &Location, message: String) {
        self.notes.add(kind, location, message);
    }

    /// Adds a page of the size of `page`, at least [`MIN_PAGE_SIDE`] each way, and paints
    /// what it draws.
    fn page(&mut self, page: &Page) -> Result<()> {
        let width = Pt(page.width.0.max(MIN_PAGE_SIDE));
        let height = Pt(page.height.0.max(MIN_PAGE_SIDE));
        let clamped = (width, height) != (page.width, page.height);
        // Word's pages are whole dots of its printer: A4 is 595.32 by 841.92 pt (#500).
        // What is drawn keeps its distance from the page's top.
        let (width, height) = (
            crate::device::on_dots(width),
            crate::device::on_dots(height),
        );
        if clamped {
            self.note(
                ReportKind::ValueClamped,
                &Location::default(),
                format!(
                    "pages narrower or shorter than {MIN_PAGE_SIDE} pt, the least a PDF \
                     holds, are made that large"
                ),
            );
        }
        self.paint(width, height, &page.items)
    }

    /// Adds a page `width` by `height` and paints `items` on it. Its links are added once
    /// every page is painted ([`Links::add_to`]); a bookmark's destination is added where
    /// the first bookmark of its name is.
    fn paint(&mut self, width: Pt, height: Pt, items: &[DisplayItem]) -> Result<()> {
        let items = self.drawn(width, height, items);
        let index = self.pdf.page_count();
        let pdf_page = self.pdf.add_page(PageSize::new(width, height))?;
        let (notes, links) = (&mut self.notes, &mut self.links);
        for item in items {
            match item {
                Drawn::Link(bounds, target) => links.waiting.push((index, bounds, target)),
                Drawn::Destination(x, y, name) => {
                    if links.bookmarks.contains(&name) {
                        continue;
                    }
                    match pdf_page.add_destination(&name, x, y) {
                        Ok(()) => {
                            links.bookmarks.insert(name);
                        }
                        Err(error) => {
                            notes.add(
                                ReportKind::ValueClamped,
                                &Location::default(),
                                format!("a bookmark is left out, as a PDF cannot hold it: {error}"),
                            );
                            links.refused.insert(name);
                        }
                    }
                }
                Drawn::Glyphs(run) => pdf_page.draw_glyphs(&run)?,
                Drawn::Fill(path, color) => pdf_page.fill_path(&path, color)?,
                Drawn::Stroke(path, stroke) => pdf_page.stroke_path(&path, &stroke)?,
                Drawn::Image(image, at) => {
                    pdf_page.draw_image(&image, at.0, at.1, at.2, at.3)?;
                }
                Drawn::Turned(image, matrix) => pdf_page.draw_image_placed(&image, matrix)?,
                Drawn::PushClip(path) => pdf_page.push_clip(&path)?,
                Drawn::PopClip => pdf_page.pop_clip()?,
            }
        }
        Ok(())
    }

    /// What `items` draw on a page `width` by `height`, in the PDF's space, and within
    /// what a PDF holds: what lies wholly off the page is left out, since none of it
    /// would show; rectangles and grey boxes are cut to the page, and lines and runs of
    /// glyphs to the page and a margin around it. Clips nest as deep as the display list
    /// nests them: the PDF sets one at a time, the part of the page they all leave, and
    /// what is drawn where they leave none of it is left out.
    fn drawn(&mut self, width: Pt, height: Pt, items: &[DisplayItem]) -> Vec<Drawn> {
        let page = Area {
            width: width.0,
            height: height.0,
        };
        // The display list's places are from the page's top left corner, y down; the
        // PDF's from its bottom left corner, y up.
        let flip = move |y: Pt| Pt(height.0 - y.0);
        let mut drawn = Vec::new();
        // The clips in effect, the innermost last: each the part of the page that it and
        // the clips around it leave, `None` where they leave none.
        let mut clips: Vec<Option<Bounds>> = Vec::new();
        for item in items {
            let shown = clips.last().is_none_or(Option::is_some);
            match item {
                DisplayItem::PushClip { at, width, height } => {
                    let bottom = flip(Pt(at.y.0 + height.0));
                    let mut clip = page.clip(at.x.0, bottom.0, width.0, height.0);
                    if let Some(outer) = clips.last() {
                        clip = clip
                            .zip(*outer)
                            .and_then(|(clip, outer)| overlap(clip, outer));
                    }
                    if clips.last().is_some_and(Option::is_some) {
                        drawn.push(Drawn::PopClip);
                    }
                    if let Some((x, y, w, h)) = clip {
                        drawn.push(Drawn::PushClip(pdf::GraphicsPath::rect(x, y, w, h)));
                    }
                    clips.push(clip);
                }
                DisplayItem::PopClip => {
                    if let Some(clip) = clips.pop() {
                        if clip.is_some() {
                            drawn.push(Drawn::PopClip);
                        }
                        if let Some(Some((x, y, w, h))) = clips.last().copied() {
                            drawn.push(Drawn::PushClip(pdf::GraphicsPath::rect(x, y, w, h)));
                        }
                    }
                }
                _ if !shown => {}
                DisplayItem::Glyphs(run) => {
                    drawn.extend(self.glyphs(run, flip, page).into_iter().map(Drawn::Glyphs));
                }
                DisplayItem::Leader(leader) => {
                    for run in leader.runs() {
                        drawn.extend(self.glyphs(&run, flip, page).into_iter().map(Drawn::Glyphs));
                    }
                }
                DisplayItem::Rect {
                    at,
                    width,
                    height,
                    color,
                } => {
                    let bottom = flip(Pt(at.y.0 + height.0));
                    if let Some((x, y, w, h)) = page.clip(at.x.0, bottom.0, width.0, height.0) {
                        drawn.push(Drawn::Fill(pdf::GraphicsPath::rect(x, y, w, h), *color));
                    }
                }
                DisplayItem::Line(line) => {
                    let line = self.thin_enough(line);
                    if let Some((line, cut)) = on_page(&line, page) {
                        let (path, stroke) = line_path(&line, cut, flip);
                        drawn.push(Drawn::Stroke(path, stroke));
                    }
                }
                DisplayItem::Image(image) => drawn.extend(self.image(image, flip, page)),
                DisplayItem::Link {
                    at,
                    width,
                    height,
                    target,
                } => {
                    let bottom = flip(Pt(at.y.0 + height.0));
                    let mut area = page.clip(at.x.0, bottom.0, width.0, height.0);
                    if let Some(Some(clip)) = clips.last() {
                        area = area.and_then(|area| overlap(area, *clip));
                    }
                    // A box smaller than a PDF's link would be too small to click.
                    if let Some(area) =
                        area.filter(|area| area.2.0.min(area.3.0) >= crate::links::MIN_LINK)
                    {
                        drawn.push(Drawn::Link(area, target.clone()));
                    }
                }
                DisplayItem::Destination { at, name } => {
                    let (x, y) = (at.x.0, flip(at.y).0);
                    let inside = |(left, bottom, w, h): Bounds| {
                        (left.0..=left.0 + w.0).contains(&x)
                            && (bottom.0..=bottom.0 + h.0).contains(&y)
                    };
                    let whole = (Pt(0.0), Pt(0.0), Pt(page.width), Pt(page.height));
                    if inside(whole) && clips.last().is_none_or(|clip| clip.is_some_and(inside)) {
                        drawn.push(Drawn::Destination(Pt(x), Pt(y), name.clone()));
                    }
                }
            }
        }
        drawn
    }

    /// `line`, at most [`MAX_LINE_WIDTH`] thick; a thicker one is reported.
    fn thin_enough(&mut self, line: &LineItem) -> LineItem {
        if line.width.0 <= MAX_LINE_WIDTH {
            return *line;
        }
        self.note(ReportKind::ValueClamped, &Location::default(), too_thick());
        LineItem {
            width: Pt(MAX_LINE_WIDTH),
            ..*line
        }
    }

    /// The PDF glyph runs of `run`, with the glyphs of it that reach the page and a margin
    /// around it, each cluster with its text, but a cluster cut down to one of its several
    /// glyphs with none; none when no glyph reaches the page, or when its face cannot be
    /// embedded, which is reported. A run starts again wherever a glyph would be farther
    /// from the start of the one before than a PDF holds.
    fn glyphs(
        &mut self,
        run: &GlyphItem,
        flip: impl Fn(Pt) -> Pt,
        page: Area,
    ) -> Vec<pdf::GlyphRun> {
        // No glyph is drawn farther than four times its size from its place, nor, scaled
        // wider (`w:w`), farther across than that times its scale; but a glyph kept is
        // never placed farther from the page's corner than a PDF holds.
        let reach = 4.0 * run.size.0;
        let across = (reach * run.h_scale.max(1.0)).min((PDF_LIMIT - page.width).max(0.0));
        let (x, y) = (run.origin.x.0, flip(run.origin.y).0);
        let skew = if run.synthetic_italic {
            SYNTHETIC_ITALIC_SKEW
        } else {
            0.0
        };
        // Where a glyph is drawn: synthetic italic slants it about the run's baseline.
        let place = |glyph: &DrawnGlyph| (x + glyph.x.0 + skew * glyph.y.0, y + glyph.y.0);
        let on_page = |glyph: &&DrawnGlyph| {
            let at = place(glyph);
            page.reaches_by(at, at, across, reach)
        };
        let mut runs = Vec::new();
        let mut font = None;
        let mut current: Option<OpenRun> = None;
        let face = self.fonts.face(run.face);
        // Glyph by glyph: a cluster may be many, such as a base and its marks, of which
        // only some are on the page. A glyph the face cannot embed, which shaping chose
        // past the character map the itemizer checked (a ligature, a composed letter) or
        // which no other font has, is drawn as the face's missing-glyph shape, or left out
        // when the face cannot embed that either; the face is reported, and the rest of
        // the document still makes a PDF (#217).
        for cluster in &run.clusters {
            let on: Vec<&DrawnGlyph> = cluster.glyphs.iter().filter(on_page).collect();
            if on.is_empty() {
                continue;
            }
            // A face that cannot be embedded at all is reported as such, once.
            if font.is_none() {
                match self.font(run.face, run.typographic_ascent) {
                    Some(made) => font = Some(made),
                    None => return Vec::new(),
                }
            }
            let mut kept: Vec<DrawnGlyph> = Vec::with_capacity(on.len());
            for glyph in on {
                let Some(face) = &face else {
                    continue;
                };
                if self.fonts.embeddable(run.face, face, glyph.glyph) {
                    kept.push(*glyph);
                } else if self.fonts.embeddable(run.face, face, GlyphId::NOTDEF) {
                    kept.push(DrawnGlyph {
                        glyph: GlyphId::NOTDEF,
                        ..*glyph
                    });
                }
            }
            let on: Vec<&DrawnGlyph> = kept.iter().collect();
            let Some(&lead) = on.first() else {
                continue;
            };
            // The run made so far takes the cluster when it holds every glyph of it that
            // reaches the page; else a run starts at the cluster's first.
            let held = current.as_ref().is_some_and(|open| {
                on.iter()
                    .all(|glyph| holds(open.start, offset(glyph, open.first)))
            });
            if !held {
                let start = place(lead);
                if !holds(start, (0.0, 0.0)) {
                    continue;
                }
                // Made above, for the cluster's first glyph on the page.
                let Some(font) = &font else {
                    return Vec::new();
                };
                // Word writes each size on whole dots of its printer (11 pt as 11.04; #500);
                // the glyphs stay where the layout put them at the run's own size.
                let size = crate::device::on_dots(run.size);
                let mut glyphs = pdf::GlyphRun::new(font, size, Pt(start.0), Pt(start.1))
                    .with_color(run.color)
                    .with_horizontal_scale(run.h_scale);
                if run.synthetic_bold {
                    glyphs = glyphs.with_stroke(Pt(run.size.0 * SYNTHETIC_BOLD_STROKE));
                }
                if run.synthetic_italic {
                    glyphs = glyphs.with_skew(SYNTHETIC_ITALIC_SKEW);
                }
                runs.extend(current.take().map(|open| open.glyphs));
                current = Some(OpenRun {
                    glyphs,
                    first: (lead.x.0, lead.y.0),
                    start,
                });
            }
            let Some(open) = current.as_mut() else {
                continue;
            };
            let kept: Vec<&DrawnGlyph> = on
                .into_iter()
                .filter(|glyph| holds(open.start, offset(glyph, open.first)))
                .collect();
            // One glyph left of several would stand for all the cluster's text, which the
            // PDF would then give it wherever else it is drawn: it stands for none, since
            // the rest of the cluster is off the page.
            let text = if kept.len() == 1 && cluster.glyphs.len() > 1 {
                ""
            } else {
                cluster.text.as_str()
            };
            let first = open.first;
            let placed = kept.into_iter().map(|glyph| {
                let (dx, dy) = offset(glyph, first);
                pdf::PlacedGlyph::new(glyph.glyph, Pt(dx), Pt(dy))
            });
            open.glyphs.push_cluster(text, placed);
        }
        runs.extend(current.map(|open| open.glyphs));
        runs
    }

    /// The PDF font of face `id`, made once, with what its license or format restricts
    /// reported; `None`, reported, when it cannot be embedded. Where the face stands
    /// in for a font whose PDF Word writes with its typographic ascent (`typographic`,
    /// Carlito for Calibri), a PDF font of its own gives the face's typographic ascent, so
    /// that the face's text as itself keeps the font Word writes for it.
    fn font(&mut self, id: FaceId, typographic: bool) -> Option<pdf::Font> {
        let made = match self.pdf_fonts.get(&(id, typographic)) {
            Some(made) => made.clone(),
            None => {
                let made = self.embed(id, typographic);
                self.pdf_fonts.insert((id, typographic), made.clone());
                made
            }
        };
        // At every use, since what is noted for a picture goes with it when it is not drawn.
        let kind = ReportKind::FontEmbedding;
        match made {
            Ok(font) => {
                let notes = font.embedding_notes();
                if let Some(face) = self.fonts.face(id).filter(|_| !notes.is_empty()) {
                    let name = face.face().names().family().unwrap_or("a font");
                    for note in notes {
                        self.note(kind, &Location::default(), format!("{name}: {note}"));
                    }
                }
                Some(font)
            }
            Err(message) => {
                self.note(kind, &Location::default(), message);
                None
            }
        }
    }

    /// The PDF font of face `id`, or what the report says when it cannot be embedded.
    fn embed(&mut self, id: FaceId, typographic: bool) -> std::result::Result<pdf::Font, String> {
        let Some(face) = self.fonts.face(id) else {
            return Err("the text in a font that cannot be read is not drawn".to_owned());
        };
        let face = face.face();
        let font = if typographic {
            pdf::Font::from_face_with_typographic_ascent(face.clone())
        } else {
            pdf::Font::from_face(face.clone())
        };
        font.map_err(|err| {
            // With the causes, which say why the font cannot be used.
            let mut why = err.to_string();
            let mut cause = std::error::Error::source(&err);
            while let Some(inner) = cause {
                why = format!("{why}: {inner}");
                cause = inner.source();
            }
            let name = face.names().family().unwrap_or("a font");
            format!("the text in {name} is not drawn: {why}")
        })
    }

    /// What picture `item` draws: the part of its image that its crop leaves, stretched over
    /// the frame, with empty strips where the crop adds room, as Word draws it
    /// (`word-rules/E-vml-crop-rotate.docx`, cases 02 to 07); a grey box of the part of its
    /// frame on the page when its format cannot be drawn, or when the frame or the image is
    /// larger than a PDF holds, which is reported; nothing when it has no width or height or
    /// is wholly off the page. All of it is turned and mirrored about the frame's centre
    /// ([`Turn`]). The part a crop leaves is cut out of its file as the PDF is written, and a
    /// grey box if it cannot be ([`Rendered::write_to`]). A crop that leaves nothing of an image
    /// gives a grey box as well, and is not followed for an EMF or WMF picture; both are
    /// reported.
    fn image(&mut self, item: &ImageItem, flip: impl Fn(Pt) -> Pt, page: Area) -> Vec<Drawn> {
        let (left, width, height) = (item.at.x.0, item.width.0, item.height.0);
        let bottom = flip(Pt(item.at.y.0 + height)).0;
        let corner = (left + width, bottom + height);
        if width < MIN_PICTURE || height < MIN_PICTURE {
            return Vec::new();
        }
        let frame = (Pt(left), Pt(bottom), Pt(width), Pt(height));
        let metafile = self
            .document
            .image(item.image)
            .filter(|data| matches!(data.format(), ImageFormat::Emf | ImageFormat::Wmf));
        let asked = Turn::of(item, frame);
        let turn = asked.filter(|_| !drawn_upright(self.document, item.image));
        // The part of the upright frame on the page, and that of the frame as it is drawn:
        // `None` also for one that only touches the page.
        let visible = page.clip(left, bottom, width, height);
        let shown = match turn {
            Some(turn) => turn.on_page(frame, page.width, page.height),
            None => visible.map(rectangle),
        };
        let reaches = match turn {
            Some(_) => shown.is_some(),
            None => page.reaches((left, bottom), corner, 0.0),
        };
        if !reaches {
            return Vec::new();
        }
        if asked.is_some() && turn.is_none() {
            self.unsupported(
                "turned or mirrored EMF and WMF pictures are drawn upright and not mirrored",
            );
        }
        let holds = |at: Bounds| turn.map_or_else(|| pdf_holds(at), |turn| turn.pdf_holds(at));
        // The box of the whole image: `None` when the crop leaves nothing of it.
        let whole = item.crop.map_or(Some(frame), |crop| uncropped(frame, crop));
        if let Some(data) = metafile {
            let Some(visible) = visible else {
                return Vec::new();
            };
            let at = whole.unwrap_or(frame);
            if overlap(at, frame).is_none() {
                self.unsupported(BESIDE);
                return Vec::new();
            }
            // The room a crop adds stays empty, whatever the picture draws past its own box: a
            // hypothesis until a Word render.
            let Some(inside) = overlap(at, visible) else {
                return Vec::new();
            };
            // Apart from the painter, who draws their text.
            let mut metafiles = std::mem::take(&mut self.images.metafiles);
            let drawn = metafiles.draw(item.image, data.bytes(), at, inside, self);
            self.images.metafiles = metafiles;
            if drawn.is_some() && whole.is_none() {
                self.unsupported("pictures cropped to nothing are drawn whole");
            }
            return drawn.unwrap_or_else(|| grey_box(Some(rectangle(visible))));
        }
        let document = self.document;
        let load = || image_data(document, item.image);
        let (image, at) = match (item.crop, whole) {
            (Some(crop), Some(whole)) => match self.images.cropped(item.image, crop, load) {
                Ok(Some((image, pixels))) => (Ok(image), pixels.within(whole)),
                Ok(None) => {
                    self.unsupported(BESIDE);
                    return Vec::new();
                }
                Err(why) => (Err(why), frame),
            },
            // The image would hold what the crop hides. One that cannot be drawn at all is
            // named as such.
            (Some(_), None) => (load().and(Err(NOTHING_LEFT.to_owned())), frame),
            (None, _) => (self.images.whole(item.image, load), frame),
        };
        let image = image.map_err(|why| self.unsupported(why)).ok();
        let Some(image) = image.filter(|_| holds(frame) && holds(at)) else {
            if !holds(frame) {
                self.unsupported(format!(
                    "pictures larger than {PDF_LIMIT} pt or reaching farther from the page's \
                     corner, more than a PDF holds, are drawn as grey boxes"
                ));
            } else if !holds(at) {
                self.unsupported(ENLARGED);
            }
            return grey_box(shown);
        };
        if at.2.0 < MIN_PICTURE || at.3.0 < MIN_PICTURE || turn.is_some() && Turn::too_small(at) {
            return Vec::new();
        }
        let picture = match turn {
            Some(turn) => Drawn::Turned(image, turn.matrix(at)),
            None => Drawn::Image(image, at),
        };
        if !reaches_past(at, frame) {
            return vec![picture];
        }
        shown.map_or_else(Vec::new, |path| {
            vec![Drawn::PushClip(path), picture, Drawn::PopClip]
        })
    }

    /// Notes that something of the document is not drawn as Word draws it, wherever it is.
    fn unsupported(&mut self, message: impl Into<String>) {
        self.note(
            ReportKind::FeatureUnsupported,
            &Location::default(),
            message.into(),
        );
    }
}

#[cfg(test)]
thread_local! {
    /// How many files of images [`image_data`] has given on this thread, for the tests that bound that.
    static IMAGES_READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The file of image `id` of `document`, or how a picture of it is drawn when the document has
/// no such image or its format cannot be drawn, for the report.
fn image_data(document: &Document, id: ImageId) -> std::result::Result<Arc<[u8]>, String> {
    #[cfg(test)]
    IMAGES_READ.with(|read| read.set(read.get() + 1));
    let data = document
        .image(id)
        .ok_or("a picture the document does not have is drawn as a grey box")?;
    match data.format() {
        ImageFormat::Png | ImageFormat::Jpeg => Ok(data.bytes().clone()),
        ImageFormat::Other(name) => {
            Err(format!("pictures in {name} format are drawn as grey boxes"))
        }
        // Drawn as vector graphics (`Metafiles`).
        ImageFormat::Emf | ImageFormat::Wmf => {
            Err("EMF and WMF pictures are drawn as grey boxes".to_owned())
        }
    }
}

/// The message for a picture whose crop leaves none of its image, only room beside it.
const BESIDE: &str = "pictures whose crop lies beside their image are left out";

/// The message for a PNG or JPEG picture whose crop leaves nothing at all.
const NOTHING_LEFT: &str = "pictures cropped to nothing are drawn as grey boxes";

/// The message for a picture whose crop makes the whole of it too large.
const ENLARGED: &str =
    "pictures enlarged by their crop past what a PDF holds are drawn as grey boxes";

/// The message for a cropped picture whose part is not cut out of its image, and `why`: the
/// image does not go into the PDF, since it would hold what the crop hides.
fn uncut(why: pdf::Uncut) -> &'static str {
    match why {
        pdf::Uncut::Png => "cropped PNG pictures that are damaged are drawn as grey boxes",
        pdf::Uncut::Jpeg => {
            "cropped JPEG pictures that are damaged or of a rare kind are drawn as grey boxes"
        }
        _ => {
            "cropped pictures that would take too much time or memory to cut are drawn as grey \
             boxes"
        }
    }
}

/// The message for a line thicker than [`MAX_LINE_WIDTH`].
fn too_thick() -> String {
    format!(
        "lines thicker than {MAX_LINE_WIDTH} pt are drawn that thick, which keeps their dashes \
         and the margin they are cut to within what a PDF holds"
    )
}

/// The path around a box.
fn rectangle((left, bottom, width, height): Bounds) -> pdf::GraphicsPath {
    pdf::GraphicsPath::rect(left, bottom, width, height)
}

/// The grey box of the part of a picture's frame that is on the page, `shown`.
fn grey_box(shown: Option<pdf::GraphicsPath>) -> Vec<Drawn> {
    shown
        .map(|path| Drawn::Fill(path, PLACEHOLDER))
        .into_iter()
        .collect()
}

/// What the painter draws on a page, made before the page is borrowed.
enum Drawn {
    Glyphs(pdf::GlyphRun),
    Fill(pdf::GraphicsPath, Color),
    Stroke(pdf::GraphicsPath, pdf::Stroke),
    /// An image, with its box: left, bottom, width and height.
    Image(pdf::Image, (Pt, Pt, Pt, Pt)),
    /// An image turned or mirrored, with the matrix that takes the unit square to where it
    /// goes.
    Turned(pdf::Image, [f64; 6]),
    /// Keeps what follows, up to the next `PopClip`, to a path.
    PushClip(pdf::GraphicsPath),
    PopClip,
    /// A link, with its box: left, bottom, width and height.
    Link(Bounds, Arc<LinkTarget>),
    /// A bookmark's destination: its point and name.
    Destination(Pt, Pt, Arc<str>),
}

/// A box on the page: left, bottom, width and height.
type Bounds = (Pt, Pt, Pt, Pt);

/// Whether a PDF holds an image drawn in `bounds`: its sides and corners.
fn pdf_holds((left, bottom, width, height): Bounds) -> bool {
    width.0 <= PDF_LIMIT
        && height.0 <= PDF_LIMIT
        && [left.0, bottom.0, left.0 + width.0, bottom.0 + height.0]
            .iter()
            .all(|value| value.abs() <= PDF_LIMIT)
}

/// Whether a box reaches past `frame` by more than rounding does.
fn reaches_past(at: Bounds, frame: Bounds) -> bool {
    const ROUNDING: f64 = 1e-6;
    at.0.0 < frame.0.0 - ROUNDING
        || at.1.0 < frame.1.0 - ROUNDING
        || at.0.0 + at.2.0 > frame.0.0 + frame.2.0 + ROUNDING
        || at.1.0 + at.3.0 > frame.1.0 + frame.3.0 + ROUNDING
}

/// The least share of an image that a crop leaves: less is what rounding leaves of nothing,
/// since Word writes crops in hundred thousandths of the image, or, in VML, in parts of 1/65536.
const LEAST_LEFT: f64 = 1e-6;

/// The box of a whole image of which `crop` leaves the part that fills `frame`; `None` when
/// it leaves nothing.
fn uncropped((left, bottom, width, height): Bounds, crop: Crop) -> Option<Bounds> {
    let across = 1.0 - crop.left() - crop.right();
    let up = 1.0 - crop.top() - crop.bottom();
    (across > LEAST_LEFT && up > LEAST_LEFT).then(|| {
        let (width, height) = (width.0 / across, height.0 / up);
        (
            Pt(left.0 - crop.left() * width),
            Pt(bottom.0 - crop.bottom() * height),
            Pt(width),
            Pt(height),
        )
    })
}

/// The part of box `a` inside box `b`; `None` when none of it is.
fn overlap(a: Bounds, b: Bounds) -> Option<Bounds> {
    let (x0, y0) = (a.0.0.max(b.0.0), a.1.0.max(b.1.0));
    let (x1, y1) = (
        (a.0.0 + a.2.0).min(b.0.0 + b.2.0),
        (a.1.0 + a.3.0).min(b.1.0 + b.3.0),
    );
    (x1 > x0 && y1 > y0).then_some((Pt(x0), Pt(y0), Pt(x1 - x0), Pt(y1 - y0)))
}

/// A page, `width` by `height` points: what is drawn on it is kept to it, since nothing
/// past it shows. Its box is the same in the display list's space and the PDF's.
#[derive(Clone, Copy)]
struct Area {
    width: f64,
    height: f64,
}

impl Area {
    /// Whether the box with corners `a` and `b` reaches the page widened by `margin` on
    /// each side.
    fn reaches(self, a: (f64, f64), b: (f64, f64), margin: f64) -> bool {
        self.reaches_by(a, b, margin, margin)
    }

    /// Whether the box with corners `a` and `b` reaches the page widened by `across` on
    /// its left and right and by `up` above and below it.
    fn reaches_by(self, a: (f64, f64), b: (f64, f64), across: f64, up: f64) -> bool {
        a.0.max(b.0) >= -across
            && a.0.min(b.0) <= self.width + across
            && a.1.max(b.1) >= -up
            && a.1.min(b.1) <= self.height + up
    }

    /// The part on the page of the box `width` by `height` from `left`, `bottom`, as the
    /// same four; `None` when none of it is.
    fn clip(self, left: f64, bottom: f64, width: f64, height: f64) -> Option<(Pt, Pt, Pt, Pt)> {
        let (x0, y0) = (left.max(0.0), bottom.max(0.0));
        let (x1, y1) = (
            (left + width).min(self.width),
            (bottom + height).min(self.height),
        );
        (x1 > x0 && y1 > y0).then_some((Pt(x0), Pt(y0), Pt(x1 - x0), Pt(y1 - y0)))
    }
}

/// The part of `line` on the page and a margin around it, as wide as a wave reaches,
/// so that every point of its path is within what a PDF holds, and how long the part cut
/// off its start is; `None` when no part of it is there. A wave of half-waves
/// ([`LineStyle::Wave`]) cut at the page's edge may start its curves elsewhere along it.
fn on_page(line: &LineItem, page: Area) -> Option<(LineItem, f64)> {
    let swing = match line.style {
        LineStyle::Wavy(swing) => swing.0.max(0.0),
        _ => 0.0,
    };
    let margin = 4.0 * line.width.0.max(0.0) + 1.0 + swing;
    let (x0, y0) = (line.from.x.0, line.from.y.0);
    let (dx, dy) = (line.to.x.0 - x0, line.to.y.0 - y0);
    // Liang and Barsky's clipping: the stretch of the segment, from 0 to 1, inside each
    // edge of the box.
    let (mut start, mut end) = (0.0_f64, 1.0_f64);
    let edges = [
        (-dx, x0 + margin),
        (dx, page.width + margin - x0),
        (-dy, y0 + margin),
        (dy, page.height + margin - y0),
    ];
    for (towards, room) in edges {
        if towards == 0.0 {
            if room < 0.0 {
                return None;
            }
            continue;
        }
        let at = room / towards;
        if towards < 0.0 {
            start = start.max(at);
        } else {
            end = end.min(at);
        }
    }
    if start > end {
        return None;
    }
    let point = |t: f64| Point {
        x: Pt(x0 + t * dx),
        y: Pt(y0 + t * dy),
    };
    let cut = LineItem {
        from: point(start),
        to: point(end),
        ..*line
    };
    Some((cut, start * dx.hypot(dy)))
}

/// A PDF glyph run being made. It starts where its first glyph is drawn, so that every
/// position of it is near the page. Synthetic italic slants about the run's start, so
/// the offsets are taken from that glyph's place before the slant: every glyph is drawn
/// where it would be from the baseline.
struct OpenRun {
    glyphs: pdf::GlyphRun,
    /// The place of its first glyph, before the slant.
    first: (f64, f64),
    /// Where it starts.
    start: (f64, f64),
}

/// The offset of `glyph` from the place `first`, before the slant: where a PDF glyph run
/// that starts at the glyph at `first` places it.
fn offset(glyph: &DrawnGlyph, first: (f64, f64)) -> (f64, f64) {
    (glyph.x.0 - first.0, glyph.y.0 - first.1)
}

/// Whether a PDF glyph run that starts at `start` holds a glyph at `offset` from it: the
/// offset and the place it makes, before the slant, within what a PDF holds, as
/// officewright-pdf checks them.
fn holds(start: (f64, f64), offset: (f64, f64)) -> bool {
    let within = |value: f64| value.abs() <= PDF_LIMIT;
    within(offset.0) && within(offset.1) && within(start.0 + offset.0) && within(start.1 + offset.1)
}

/// The path and stroke of `line`, of which the first `cut` points were cut off: dashes
/// as a pattern of the stroke, a wave as one path of curves, so that a dotted or wavy
/// line is one stroke whatever its length. The dashes of an underline
/// ([`LineStyle::Dashes`]) are as long as Word draws them ([`dash_lengths`]) and start
/// at the line's start, as Word starts them at each run's left edge, and its wave
/// ([`LineStyle::Wavy`]) is [`underline_wave`]. A shape's line has its preset's dashes
/// in widths of the line ([`LineStyle::Shape`]). Those of other lines, dashes in
/// proportion to the line's width and a wave of half-waves twice its width long that
/// swing as far as it is wide, are hypotheses until a Word render.
fn line_path(
    line: &LineItem,
    cut: f64,
    flip: impl Fn(Pt) -> Pt,
) -> (pdf::GraphicsPath, pdf::Stroke) {
    let width = line.width.0.max(0.0);
    let (x0, y0) = (line.from.x.0, flip(line.from.y).0);
    let (x1, y1) = (line.to.x.0, flip(line.to.y).0);
    let stroke = pdf::Stroke::new(line.width, line.color);
    let shares: &[f64] = match line.style {
        LineStyle::Dotted => &[1.0, 1.0],
        LineStyle::Dashed => &[4.0, 2.0],
        LineStyle::DotDash => &[4.0, 2.0, 1.0, 2.0],
        LineStyle::DotDotDash => &[4.0, 2.0, 1.0, 2.0, 1.0, 2.0],
        LineStyle::Shape(dash) => dash.pattern(),
        LineStyle::Solid | LineStyle::Wave | LineStyle::Dashes(_) | LineStyle::Wavy(_) => &[],
    };
    let stroke = if let LineStyle::Dashes(pattern) = line.style {
        // The pattern goes on where the cut left it, a few points at most into it.
        let lengths = dash_lengths(pattern);
        let period: f64 = lengths.iter().sum();
        let phase = if cut > 0.0 { cut % period } else { 0.0 };
        let lengths: Vec<Pt> = lengths.iter().copied().map(Pt).collect();
        stroke.with_dash(&lengths, Pt(phase))
    } else if shares.is_empty() || width <= 0.0 {
        stroke
    } else {
        let lengths: Vec<Pt> = shares.iter().map(|share| Pt(share * width)).collect();
        stroke.with_dash(&lengths, Pt(0.0))
    };
    let length = x1 - x0;
    let level = (y0 - y1).abs() < 1e-9;
    if let LineStyle::Wavy(swing) = line.style {
        let halves = length / (WAVE_PERIOD / 2.0);
        if level && halves > 0.0 && halves <= MAX_HALF_WAVES {
            return (underline_wave((x0, x1), y0, swing.0), stroke);
        }
    }
    let mut path = pdf::GraphicsPath::new(Pt(x0), Pt(y0));
    let half = (2.0 * width).max(0.5);
    let halves = (length.abs() / half).floor();
    if line.style == LineStyle::Wave && level && (1.0..=MAX_HALF_WAVES).contains(&halves) {
        let step = length / halves;
        let mut x = x0;
        for index in 0..halves as usize {
            let up = if index % 2 == 0 { width } else { -width };
            path.curve_to(
                Pt(x + step / 3.0),
                Pt(y0 + up),
                Pt(x + 2.0 * step / 3.0),
                Pt(y0 + up),
                Pt(x + step),
                Pt(y0),
            );
            x += step;
        }
    } else {
        path.line_to(Pt(x1), Pt(y1));
    }
    (path, stroke)
}

/// The lengths of the dashes and gaps of an underline of `pattern`, in turn from a dash,
/// in points: the same at every size and for the heavy kinds, as Word's references of
/// `E-underline.docx` (11 pt) and `E-underline-24.docx` (24 pt) show them (#309).
fn dash_lengths(pattern: UnderlineDashes) -> &'static [f64] {
    match pattern {
        UnderlineDashes::Dotted => &[1.44, 1.44],
        UnderlineDashes::Dash => &[3.96, 1.92],
        UnderlineDashes::DashLong => &[7.92, 3.96],
        UnderlineDashes::DotDash => &[3.0, 0.96, 0.96, 0.96],
        UnderlineDashes::DotDotDash => &[2.16, 0.72, 0.72, 0.72, 0.72, 0.72],
    }
}

/// The wave of a wavy underline from `start` to `end` along `y` (up the page), swinging
/// `swing` above and below it: a sine of period [`WAVE_PERIOD`] in step with the page's
/// left edge, so that it does not start again at each run, as Word's references of
/// `E-underline.docx` and `E-underline-24.docx` show it (#309). Each quarter of a period
/// is a curve that meets the sine and its slope at both ends, and a quarter cut by an end
/// of the line is that part of its curve. At the page's left edge the wave is at its
/// crest, as Word's rasters of `E-underline` and `E-underline-24` (cases 15 and 16) show
/// it to within a few hundredths of a period (review of #769). How far it swings, which
/// the caller gives, is a hypothesis: those rasters suggest about 0.85 of it.
fn underline_wave((start, end): (f64, f64), y: f64, swing: f64) -> pdf::GraphicsPath {
    use std::f64::consts::FRAC_PI_6;

    // The heights of the control points of each quarter's curve, in swings: the slope of
    // the sine at a quarter's ends, a third of a quarter into it.
    const QUARTERS: [[f64; 4]; 4] = [
        [0.0, FRAC_PI_6, 1.0, 1.0],
        [1.0, 1.0, FRAC_PI_6, 0.0],
        [0.0, -FRAC_PI_6, -1.0, -1.0],
        [-1.0, -1.0, -FRAC_PI_6, 0.0],
    ];
    let quarter = WAVE_PERIOD / 4.0;
    let mut path: Option<pdf::GraphicsPath> = None;
    let mut index = (start / quarter).floor();
    let mut x = start;
    // One curve a quarter: the caller keeps the line within MAX_HALF_WAVES half-waves.
    let quarters = ((end - start) / quarter).ceil().max(0.0) as usize + 1;
    for _ in 0..=quarters {
        if x >= end {
            break;
        }
        let from = index * quarter;
        let next = (from + quarter).min(end);
        // A quarter later than the sine's: the page's left edge on a crest.
        let shape = QUARTERS
            .get((index + 1.0).rem_euclid(4.0) as usize)
            .copied()
            .unwrap_or_default();
        index += 1.0;
        if next <= x {
            continue;
        }
        let [first, second, third, last] =
            part(shape, (x - from) / quarter, (next - from) / quarter).map(|h| y + h * swing);
        let step = (next - x) / 3.0;
        path.get_or_insert_with(|| pdf::GraphicsPath::new(Pt(x), Pt(first)))
            .curve_to(
                Pt(x + step),
                Pt(second),
                Pt(next - step),
                Pt(third),
                Pt(next),
                Pt(last),
            );
        x = next;
    }
    path.unwrap_or_else(|| pdf::GraphicsPath::new(Pt(start), Pt(y)))
}

/// The control values of the part from `t0` to `t1` of the cubic Bézier curve of control
/// values `curve`: its blossom at (t0, t0, t0), (t0, t0, t1), (t0, t1, t1) and
/// (t1, t1, t1).
fn part(curve: [f64; 4], t0: f64, t1: f64) -> [f64; 4] {
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    // De Casteljau's steps, each at a parameter of its own.
    let blossom = |u: f64, v: f64, w: f64| {
        let [a, b, c, d] = curve;
        let (ab, bc, cd) = (lerp(a, b, u), lerp(b, c, u), lerp(c, d, u));
        lerp(lerp(ab, bc, v), lerp(bc, cd, v), w)
    };
    [
        blossom(t0, t0, t0),
        blossom(t0, t0, t1),
        blossom(t0, t1, t1),
        blossom(t1, t1, t1),
    ]
}

impl From<pdf::Error> for Error {
    fn from(source: pdf::Error) -> Self {
        Error::Pdf { source }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::Cluster;
    use crate::ir::LineDash;

    #[test]
    fn a_layout_pass_that_numpages_makes_necessary_paints_a_pdf_of_its_own() {
        use crate::ir::{
            Block, Field, FieldKind, Inline, PageSetup, Paragraph, ParagraphProps, RunFonts,
            RunStyle, Section,
        };

        // Issue #332: pages are painted as they are laid out, so the PDF of a pass whose
        // page counts change is dropped. A `NUMPAGES` field on the first of three pages
        // lays them out twice (the first time for one page), and the PDF has three.
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let page = |break_before: bool, inline: Inline| -> Block {
            Paragraph::new(style)
                .with_props(ParagraphProps::default().with_page_break_before(break_before))
                .with_inlines([inline])
                .into()
        };
        document.add_section(Section::new(PageSetup::new(PageSize::A4)).with_blocks([
            page(false, Inline::Field(Field::new(FieldKind::NumPages, style))),
            page(true, Inline::text("A", style)),
            page(true, Inline::text("A", style)),
        ]));
        let rendered = render_pdf(&document, &book, &RenderOptions::new()).expect("a PDF");
        assert_eq!(rendered.pdf().page_count(), 3);
    }

    /// The report and the uncompressed PDF of a document of the test font with one
    /// paragraph on each page: the indent and the inlines `make` gives for each, for the
    /// paragraphs' style.
    fn paged(
        make: impl Fn(crate::ir::RunStyleId) -> Vec<(f64, Vec<crate::ir::Inline>)>,
    ) -> (LayoutReport, String) {
        use crate::ir::{
            Indent, PageSetup, Paragraph, ParagraphProps, RunFonts, RunStyle, Section,
        };

        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let blocks: Vec<crate::ir::Block> = make(style)
            .into_iter()
            .enumerate()
            .map(|(index, (indent, inlines))| {
                let props = ParagraphProps::default()
                    .with_page_break_before(index > 0)
                    .with_indent(Indent::default().with_start(Pt(indent)));
                Paragraph::new(style)
                    .with_props(props)
                    .with_inlines(inlines)
                    .into()
            })
            .collect();
        document.add_section(Section::new(PageSetup::new(PageSize::A4)).with_blocks(blocks));
        let options = RenderOptions::new().with_compression(pdf::Compression::None);
        let (pdf, report) = render_pdf(&document, &book, &options)
            .expect("a PDF")
            .into_parts();
        let text = String::from_utf8_lossy(&pdf.to_bytes().expect("the bytes")).into_owned();
        (report, text)
    }

    #[test]
    fn each_target_is_checked_once_however_many_links_and_boxes_go_there() {
        use crate::ir::{Inline, LinkTarget};

        // Links that take turns among three targets, each given one `Arc`: a URI longer
        // than a PDF may hold and two it holds. Each is made and checked once, the long
        // one's links are left out with one note, and the others each get their box.
        let long = Arc::new(LinkTarget::Uri("a".repeat(40_000)));
        let first = Arc::new(LinkTarget::Uri("https://example.com/a".into()));
        let second = Arc::new(LinkTarget::Uri("https://example.com/b".into()));
        let checked = TARGETS_CHECKED.with(std::cell::Cell::get);
        let (report, text) = paged(|style| {
            let link = |target: &Arc<LinkTarget>| {
                [
                    Inline::link_start(Arc::clone(target)),
                    Inline::text("A", style),
                    Inline::link_end(),
                ]
            };
            let inlines = (0..50)
                .flat_map(|_| [link(&long), link(&first), link(&second)].concat())
                .collect();
            vec![(0.0, inlines)]
        });
        assert_eq!(TARGETS_CHECKED.with(std::cell::Cell::get) - checked, 3);
        assert_eq!(text.matches("/Subtype /Link").count(), 100, "{text}");
        assert_eq!(text.matches("/S /URI").count(), 2);
        let left_out = report
            .entries()
            .iter()
            .filter(|entry| entry.message().starts_with("a link is left out"))
            .count();
        assert_eq!(left_out, 1, "{report:?}");
    }

    #[test]
    fn links_go_to_uris_and_to_the_first_bookmark_of_a_name_that_a_page_shows() {
        use crate::ir::{Inline, LinkTarget};

        // The bookmark comes after the link to it, and twice: the first, at the margin of
        // page 2, is where the link goes, not the second, 30 pt further in on page 3.
        let (report, text) = paged(|style| {
            let link = |target: LinkTarget| {
                [
                    Inline::link_start(target),
                    Inline::text("A", style),
                    Inline::link_end(),
                ]
            };
            let first: Vec<Inline> = [
                link(LinkTarget::Uri("https://example.com/a b".into())),
                link(LinkTarget::Bookmark("Later".into())),
                link(LinkTarget::Bookmark("Missing".into())),
            ]
            .concat();
            let marked = |name: &str| vec![Inline::bookmark(name), Inline::text("A", style)];
            // Page 3 links back to the bookmark of page 2 too.
            let mut last = marked("Later");
            last.extend(link(LinkTarget::Bookmark("Later".into())));
            vec![(0.0, first), (0.0, marked("Later")), (30.0, last)]
        });
        assert_eq!(text.matches("/Subtype /Link").count(), 3, "{text}");
        // The two links to "Later" share their action, which the file writes once.
        assert_eq!(
            text.matches("<< /S /URI /URI (https://example.com/a%20b) >>")
                .count(),
            1
        );
        assert_eq!(text.matches("<< /S /GoTo /D (Later) >>").count(), 1);
        // Each link is on its page and goes where it goes: the URI and "Later" on the
        // first, none on the second, "Later" on the third.
        let object = |number: &str| {
            let start = format!("\n{number} 0 obj\n");
            let object = text.split(start.as_str()).nth(1).expect("the object");
            object.split("endobj").next().unwrap_or("").to_owned()
        };
        let reference = |dictionary: &str, key: &str| -> Vec<String> {
            dictionary
                .split(key)
                .nth(1)
                .and_then(|rest| rest.split(']').next())
                .unwrap_or("")
                .split(" 0 R")
                .map(|number| number.trim().to_owned())
                .filter(|number| !number.is_empty())
                .collect()
        };
        let links: Vec<Vec<String>> = text
            .split("<< /Type /Page ")
            .skip(1)
            .map(|page| {
                let dictionary = page.split(">>\n").next().unwrap_or("");
                reference(dictionary, "/Annots [")
                    .iter()
                    .map(|annotation| {
                        let link = object(annotation);
                        let action = link
                            .split("/A ")
                            .nth(1)
                            .and_then(|rest| rest.split(" 0 R").next())
                            .expect("the action");
                        object(action).trim().to_owned()
                    })
                    .collect()
            })
            .collect();
        let uri = "<< /S /URI /URI (https://example.com/a%20b) >>".to_owned();
        let later = "<< /S /GoTo /D (Later) >>".to_owned();
        assert_eq!(links, [vec![uri, later.clone()], vec![], vec![later]]);
        assert!(!text.contains("Missing"));
        let names = text.split("/Names [").nth(1).expect("the name tree");
        assert!(
            names.starts_with("\n(Later) [") && names.contains("/XYZ 72 "),
            "{names}"
        );
        assert_eq!(names.matches("(Later)").count(), 1);
        let messages: Vec<&str> = report
            .entries()
            .iter()
            .map(|entry| entry.message())
            .collect();
        assert!(
            messages
                .contains(&"a link to the bookmark \"Missing\", which no page shows, is left out"),
            "{messages:?}"
        );
    }

    #[test]
    fn bookmarks_a_pdf_cannot_hold_are_left_out_and_so_are_the_links_to_them() {
        use crate::ir::{Inline, LinkTarget};

        // An empty name, and one of 40,000 bytes, more than a PDF string holds: the
        // bookmarks are left out, and the links to them; the report says why, quoting at
        // most 64 characters of a name.
        let long = "x".repeat(40_000);
        let (report, text) = paged(|style| {
            let link = |name: &str| {
                [
                    Inline::link_start(LinkTarget::Bookmark(name.to_owned())),
                    Inline::text("A", style),
                    Inline::link_end(),
                ]
            };
            let mut first: Vec<Inline> = [link(""), link(&long)].concat();
            first.extend([
                Inline::bookmark(""),
                Inline::bookmark(long.as_str()),
                Inline::text("A", style),
            ]);
            vec![(0.0, first)]
        });
        assert!(!text.contains("/Subtype /Link"), "{text}");
        assert!(!text.contains("/Names"));
        let messages: Vec<&str> = report
            .entries()
            .iter()
            .map(|entry| entry.message())
            .collect();
        let refused = messages
            .iter()
            .filter(|m| m.starts_with("a bookmark is left out, as a PDF cannot hold it: "))
            .count();
        assert_eq!(refused, 2, "{messages:?}");
        assert!(
            messages.contains(&"a link to the bookmark \"\", which a PDF cannot hold, is left out")
        );
        let quoted = format!(
            "a link to the bookmark \"{}…\", which a PDF cannot hold, is left out",
            "x".repeat(64)
        );
        assert!(messages.contains(&quoted.as_str()), "{messages:?}");
        // As values beyond what a PDF holds.
        assert!(report.entries().iter().all(|entry| {
            !entry.message().starts_with("a link to the bookmark")
                || entry.kind() == ReportKind::ValueClamped
        }));
    }

    #[test]
    fn a_page_s_links_are_in_the_order_it_paints_them() {
        use crate::ir::{Inline, LinkTarget};

        // A link to a bookmark of the next page, then one to a URI: the page lists them in
        // that order, which viewers move through them in.
        let (_, text) = paged(|style| {
            let link = |target: LinkTarget| {
                [
                    Inline::link_start(target),
                    Inline::text("A", style),
                    Inline::link_end(),
                ]
            };
            let first = [
                link(LinkTarget::Bookmark("Next".into())),
                link(LinkTarget::Uri("https://example.com/".into())),
            ]
            .concat();
            vec![
                (0.0, first),
                (
                    0.0,
                    vec![Inline::bookmark("Next"), Inline::text("A", style)],
                ),
            ]
        });
        let page = text.split("<< /Type /Page ").nth(1).expect("a page");
        let annotations = page
            .split("/Annots [")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .expect("the page's links");
        let objects: Vec<&str> = annotations
            .split(" 0 R")
            .map(str::trim)
            .filter(|number| !number.is_empty())
            .collect();
        let kinds: Vec<&str> = objects
            .iter()
            .map(|number| {
                let object = |number: &str| {
                    let start = format!("\n{number} 0 obj\n");
                    let object = text.split(start.as_str()).nth(1).expect("the object");
                    object.split("endobj").next().unwrap_or("").to_owned()
                };
                let link = object(number);
                assert!(link.starts_with("<< /Type /Annot /Subtype /Link"), "{link}");
                let action = link
                    .split("/A ")
                    .nth(1)
                    .and_then(|rest| rest.split(" 0 R").next())
                    .expect("the action");
                if object(action).contains("/S /GoTo /D (Next)") {
                    "bookmark"
                } else {
                    "uri"
                }
            })
            .collect();
        assert_eq!(kinds, ["bookmark", "uri"]);
    }

    #[test]
    fn links_to_bookmarks_wait_for_the_pass_whose_pdf_is_kept() {
        use crate::ir::{Field, FieldKind, Inline, LinkTarget};

        // A NUMPAGES field lays the pages out twice (#332): the links of the first pass,
        // whose PDF is dropped, are not added to the second's.
        let (report, text) = paged(|style| {
            let first = vec![
                Inline::Field(Field::new(FieldKind::NumPages, style)),
                Inline::link_start(LinkTarget::Bookmark("End".into())),
                Inline::text("A", style),
            ];
            vec![
                (0.0, first),
                (0.0, vec![Inline::text("A", style)]),
                (0.0, vec![Inline::bookmark("End"), Inline::text("A", style)]),
            ]
        });
        assert_eq!(text.matches("/Subtype /Link").count(), 1, "{text}");
        assert_eq!(text.matches("<< /S /GoTo /D (End) >>").count(), 1);
        assert!(
            report
                .entries()
                .iter()
                .all(|entry| !entry.message().contains("bookmark")),
            "{report:?}"
        );
    }

    #[test]
    fn links_given_one_target_reach_the_pdf_s_links_as_that_very_target() {
        use crate::ir::{Inline, PageSetup, Paragraph, RunFonts, RunStyle, Section};

        // Two links to one URI, the second over lines and pages, given one `Arc`:
        // rendering clones the document, itemizes and paints it, and every box it keeps
        // for the PDF's links holds that `Arc`, so the URI is not copied per link or per
        // box (#612).
        let target = Arc::new(LinkTarget::Uri("https://example.com/".into()));
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let words = "AAAA ".repeat(3_000);
        let paragraph = Paragraph::new(style).with_inlines([
            Inline::link_start(Arc::clone(&target)),
            Inline::text("A", style),
            Inline::link_end(),
            Inline::text(" ", style),
            Inline::link_start(Arc::clone(&target)),
            Inline::text(words, style),
            Inline::link_end(),
        ]);
        document.add_section(
            Section::new(PageSetup::new(PageSize::A4)).with_blocks([paragraph.into()]),
        );
        let copy = document.clone();
        let images = RefCell::default();
        let mut fonts = Fonts::new(&book);
        let painted = pages::paginate_into(
            &copy,
            &mut fonts,
            &mut Shaper::new(),
            DEFAULT_MAX_PAGES,
            || PdfPages::new(&copy, &images, pdf::Compression::None),
        )
        .expect("the pages");
        let pages: HashSet<usize> = painted
            .links
            .waiting
            .iter()
            .map(|(page, ..)| *page)
            .collect();
        assert!(pages.len() > 1, "{pages:?}");
        assert!(
            painted
                .links
                .waiting
                .iter()
                .all(|(_, _, kept)| Arc::ptr_eq(kept, &target))
        );
    }

    #[test]
    fn links_and_bookmarks_are_kept_to_the_page_and_the_clips_they_are_in() {
        let target = Arc::new(LinkTarget::Uri("u".into()));
        let link = |x: f64, y: f64, width: f64, height: f64| DisplayItem::Link {
            at: Point { x: Pt(x), y: Pt(y) },
            width: Pt(width),
            height: Pt(height),
            target: target.clone(),
        };
        let mark = |x: f64, y: f64, name: &str| DisplayItem::Destination {
            at: Point { x: Pt(x), y: Pt(y) },
            name: Arc::from(name),
        };
        let items = [
            DisplayItem::PushClip {
                at: Point {
                    x: Pt(0.0),
                    y: Pt(0.0),
                },
                width: Pt(100.0),
                height: Pt(50.0),
            },
            // 40 to 60 pt down: cut at the clip's bottom, 50 pt down (150 pt up).
            link(10.0, 40.0, 20.0, 20.0),
            // Below the clip.
            link(10.0, 60.0, 20.0, 20.0),
            mark(10.0, 40.0, "inside"),
            mark(10.0, 60.0, "below"),
            DisplayItem::PopClip,
            mark(10.0, 60.0, "unclipped"),
            // Cut at the page's right edge; past it; too narrow to click once cut.
            link(90.0, 100.0, 20.0, 10.0),
            link(150.0, 100.0, 20.0, 10.0),
            link(99.995, 100.0, 20.0, 10.0),
            mark(150.0, 100.0, "off the page"),
        ];
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut fonts = Fonts::new(&book);
        let document = Document::default();
        let mut painter = Painter {
            document: &document,
            fonts: &mut fonts,
            pdf_fonts: HashMap::new(),
            images: Images::default(),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        let drawn: Vec<String> = painter
            .drawn(Pt(100.0), Pt(200.0), &items)
            .iter()
            .filter_map(|drawn| match drawn {
                Drawn::Link((x, y, w, h), _) => {
                    Some(format!("link {} {} {} {}", x.0, y.0, w.0, h.0))
                }
                Drawn::Destination(x, y, name) => Some(format!("{name} {} {}", x.0, y.0)),
                _ => None,
            })
            .collect();
        assert_eq!(
            drawn,
            [
                "link 10 150 20 10",
                "inside 10 160",
                "unclipped 10 140",
                "link 90 90 10 10",
            ]
        );
    }

    #[test]
    fn links_past_the_most_a_page_holds_are_left_out_and_reported() {
        let link = DisplayItem::Link {
            at: Point {
                x: Pt(10.0),
                y: Pt(10.0),
            },
            width: Pt(5.0),
            height: Pt(5.0),
            target: Arc::new(LinkTarget::Uri("u".into())),
        };
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut fonts = Fonts::new(&book);
        let document = Document::default();
        let mut painter = Painter {
            document: &document,
            fonts: &mut fonts,
            pdf_fonts: HashMap::new(),
            images: Images::default(),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        painter
            .paint(Pt(100.0), Pt(200.0), &vec![link; 8193])
            .expect("a page");
        painter.links.add_to(&mut painter.pdf, &mut painter.notes);
        painter.pdf.set_compression(pdf::Compression::None);
        let text = String::from_utf8_lossy(&painter.pdf.to_bytes().expect("a PDF")).into_owned();
        assert_eq!(text.matches("/Subtype /Link").count(), 8191);
        let messages: Vec<&str> = painter
            .notes
            .entries
            .iter()
            .map(|(_, _, message)| message.as_str())
            .collect();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].starts_with("a link is left out, as a PDF cannot hold it: "));
    }

    #[test]
    fn the_painter_notes_each_message_once() {
        // A note can come once for every item drawn: 2,000 lines too thick are noted once,
        // as the report lists them, not kept 2,000 times until the layout pass ends.
        let thick = LineItem {
            width: Pt(10_000.0),
            ..line(LineStyle::Solid, (0.0, 50.0), (100.0, 50.0))
        };
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut fonts = Fonts::new(&book);
        let document = Document::default();
        let mut painter = Painter {
            document: &document,
            fonts: &mut fonts,
            pdf_fonts: HashMap::new(),
            images: Images::default(),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        let items = vec![DisplayItem::Line(thick); 2_000];
        let drawn = painter.drawn(Pt(100.0), Pt(200.0), &items);
        assert_eq!(drawn.len(), 2_000);
        let messages: Vec<&str> = painter
            .notes
            .entries
            .iter()
            .map(|(_, _, message)| message.as_str())
            .collect();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            messages
                .iter()
                .all(|message| message.starts_with("lines thicker than"))
        );
    }

    #[test]
    fn pages_are_painted_as_they_are_laid_out() {
        use crate::ir::{
            Inline, PageSetup, Paragraph, ParagraphProps, RunFonts, RunStyle, Section,
        };

        // Issue #332: render_pdf paints each page as soon as it is laid out. 50 paragraphs,
        // each on a page of its own, never wait more than two at a time: the page handed on
        // and the one just made.
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        document.add_section(
            Section::new(PageSetup::new(PageSize::A4)).with_blocks((0..50).map(|n| {
                Paragraph::new(style)
                    .with_props(ParagraphProps::default().with_page_break_before(n > 0))
                    .with_inlines([Inline::text("A", style)])
                    .into()
            })),
        );
        let (rendered, waiting) = render(&document, &book, &RenderOptions::new()).expect("a PDF");
        assert_eq!(rendered.pdf().page_count(), 50);
        assert_eq!(waiting, 2);
    }

    #[test]
    fn a_missing_font_is_drawn_in_what_the_document_says_of_it() {
        use crate::ir::{
            FontDescription, FontDesign, Inline, PageSetup, Paragraph, RunFonts, RunStyle, Section,
        };

        let fonts = ["Liberation Sans", "Liberation Serif", "Liberation Mono"];
        let font = |name: &&str| crate::testing::with_family(crate::testing::minimal(), name);
        let book = crate::testing::book(fonts.iter().map(font).collect());
        for (design, expected) in [
            (FontDesign::Unknown, "Liberation Serif"),
            (FontDesign::SansSerif, "Liberation Sans"),
            (FontDesign::Monospace, "Liberation Mono"),
        ] {
            let mut document = Document::default();
            document.add_font(FontDescription::new("Nowhere").with_design(design));
            let style =
                document.add_run_style(RunStyle::default().with_fonts(RunFonts::new("Nowhere")));
            document.add_section(
                Section::new(PageSetup::new(PageSize::A4)).with_blocks([Paragraph::new(style)
                    .with_inlines([Inline::text("A", style)])
                    .into()]),
            );
            let rendered = render_pdf(&document, &book, &RenderOptions::new()).expect("a PDF");
            assert_eq!(
                messages(rendered.report()),
                [format!(
                    "\"Nowhere\" → \"{expected}\" (fallback; not installed)"
                )]
            );
        }
    }

    #[test]
    fn what_painting_reports_comes_after_what_the_layout_reports() {
        use crate::ir::{
            Block, Border, ImageData, ImageFormat, Inline, InlineObject, ObjectContent, PageSetup,
            Paragraph, ParagraphBorders, ParagraphProps, Picture, RunFonts, RunStyle, Section,
            Size,
        };

        // Issue #332: pages are painted as they are laid out, but what painting reports is
        // kept with the PDF of its layout pass and added once the last pass is done, after
        // what the layout reports, as when every page was painted at the end. A picture
        // that cannot be decoded on page 1 is painted (and reported) while page 2 is laid
        // out, and the layout reports the borders of page 2's paragraph after that.
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let image = document.add_image(ImageData::new(ImageFormat::Png, &b"\x89PNG"[..]));
        let picture = Inline::Object(InlineObject::new(
            ObjectContent::Picture(Picture::new(image)),
            Size::new(Pt(10.0), Pt(10.0)),
        ));
        let bordered = ParagraphProps::default()
            .with_page_break_before(true)
            .with_borders(ParagraphBorders::default().with_bar(Some(Border::default())));
        document.add_section(
            Section::new(PageSetup::new(PageSize::A4)).with_blocks([
                Block::from(Paragraph::new(style).with_inlines([picture])),
                Paragraph::new(style)
                    .with_props(bordered)
                    .with_inlines([Inline::text("A", style)])
                    .into(),
            ]),
        );
        let rendered = render_pdf(&document, &book, &RenderOptions::new()).expect("a PDF");
        let messages: Vec<&str> = rendered
            .report()
            .entries()
            .iter()
            .map(|entry| entry.message())
            .collect();
        let at = |what: &str| {
            messages
                .iter()
                .position(|message| message.starts_with(what))
        };
        let (Some(borders), Some(picture)) = (
            at("paragraph borders are not drawn yet"),
            at("a picture is drawn as a grey box"),
        ) else {
            panic!("{messages:?}");
        };
        assert!(borders < picture, "{messages:?}");
    }

    fn line(style: LineStyle, from: (f64, f64), to: (f64, f64)) -> LineItem {
        LineItem {
            from: Point {
                x: Pt(from.0),
                y: Pt(from.1),
            },
            to: Point {
                x: Pt(to.0),
                y: Pt(to.1),
            },
            width: Pt(0.5),
            style,
            color: Color::BLACK,
            of_text: false,
        }
    }

    /// The flip of a page 100 pt high.
    fn flip(y: Pt) -> Pt {
        Pt(100.0 - y.0)
    }

    /// What `items` of `document` draw on a page 100 pt wide and 200 pt high, with the
    /// test font `font`, and what the painter reported.
    fn painted(
        document: &Document,
        font: Vec<u8>,
        items: &[DisplayItem],
    ) -> (Vec<Drawn>, LayoutReport) {
        let book = crate::testing::book(vec![font]);
        let mut fonts = Fonts::new(&book);
        let mut painter = Painter {
            document,
            fonts: &mut fonts,
            pdf_fonts: HashMap::new(),
            images: Images::default(),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        let drawn = painter.drawn(Pt(100.0), Pt(200.0), items);
        // What the painter notes goes into the report, as render_pdf puts it.
        for (kind, location, message) in painter.notes.entries {
            fonts.report_once(kind, &location, message);
        }
        (drawn, fonts.into_report())
    }

    /// The face of the test font in a book of it alone.
    fn face() -> FaceId {
        crate::testing::book(vec![crate::testing::minimal()])
            .faces()
            .next()
            .map(|(id, _)| id)
            .expect("the test font")
    }

    /// A run of the test font at 10 pt from (`x`, `y`), of clusters of glyph 1 at the
    /// given offsets, each standing for "A".
    fn run(x: f64, y: f64, offsets: &[(f64, f64)]) -> GlyphItem {
        GlyphItem {
            face: face(),
            size: Pt(10.0),
            color: Color::BLACK,
            h_scale: 1.0,
            synthetic_bold: false,
            synthetic_italic: false,
            typographic_ascent: false,
            origin: Point { x: Pt(x), y: Pt(y) },
            clusters: offsets
                .iter()
                .map(|&(x, y)| Cluster {
                    text: "A".to_owned(),
                    glyphs: vec![DrawnGlyph {
                        glyph: officewright_font::GlyphId::new(1),
                        x: Pt(x),
                        y: Pt(y),
                    }],
                })
                .collect(),
        }
    }

    /// A picture of `image` at (`x`, `y`) of `width` by `height`.
    fn picture(image: ImageId, x: f64, y: f64, width: f64, height: f64) -> ImageItem {
        ImageItem {
            image,
            at: Point { x: Pt(x), y: Pt(y) },
            width: Pt(width),
            height: Pt(height),
            crop: None,
            rotation: 0.0,
            flip_horizontal: false,
            flip_vertical: false,
        }
    }

    /// The paths of `drawn` that fill, with their colours.
    fn fills(drawn: &[Drawn]) -> Vec<(pdf::GraphicsPath, Color)> {
        drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Fill(path, color) => Some((path.clone(), *color)),
                _ => None,
            })
            .collect()
    }

    /// A PNG of one green pixel.
    const PIXEL: [u8; 69] = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0,
        3, 1, 1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    /// The boxes of the images of `drawn`: left, bottom, width and height.
    fn image_boxes(drawn: &[Drawn]) -> Vec<(Pt, Pt, Pt, Pt)> {
        drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Image(_, at) => Some(*at),
                _ => None,
            })
            .collect()
    }

    /// The messages of `report`.
    fn messages(report: &LayoutReport) -> Vec<String> {
        report
            .entries()
            .iter()
            .map(|entry| entry.message().to_owned())
            .collect()
    }

    #[test]
    fn clips_nest_and_the_pdf_sets_the_part_of_the_page_they_all_leave() {
        let fill = || DisplayItem::Rect {
            at: Point {
                x: Pt(0.0),
                y: Pt(0.0),
            },
            width: Pt(100.0),
            height: Pt(200.0),
            color: Color::rgb(1, 2, 3),
        };
        let clip = |x: f64, y: f64, width: f64, height: f64| DisplayItem::PushClip {
            at: Point { x: Pt(x), y: Pt(y) },
            width: Pt(width),
            height: Pt(height),
        };
        let items = [
            // 20 pt down to 120 pt down: 80 to 180 pt up.
            clip(10.0, 20.0, 50.0, 100.0),
            fill(),
            // Inside it, and past the page: what both leave of the page.
            clip(30.0, 50.0, 100.0, 20.0),
            fill(),
            DisplayItem::PopClip,
            // Wholly off the page: what it holds is left out.
            clip(500.0, 500.0, 10.0, 10.0),
            fill(),
            DisplayItem::PopClip,
            // On the page, but outside the clip around it: left out too.
            clip(70.0, 20.0, 20.0, 20.0),
            fill(),
            DisplayItem::PopClip,
            DisplayItem::PopClip,
            // The end of no clip changes nothing.
            DisplayItem::PopClip,
            fill(),
        ];
        let (drawn, _) = painted(&Document::default(), crate::testing::minimal(), &items);
        let rect = |x: f64, y: f64, width: f64, height: f64| {
            Some(pdf::GraphicsPath::rect(Pt(x), Pt(y), Pt(width), Pt(height)))
        };
        let steps: Vec<(&str, Option<pdf::GraphicsPath>)> = drawn
            .iter()
            .map(|item| match item {
                Drawn::PushClip(path) => ("clip", Some(path.clone())),
                Drawn::PopClip => ("end", None),
                Drawn::Fill(path, _) => ("fill", Some(path.clone())),
                _ => ("other", None),
            })
            .collect();
        let (outer, page) = (rect(10.0, 80.0, 50.0, 100.0), rect(0.0, 0.0, 100.0, 200.0));
        assert_eq!(
            steps,
            [
                ("clip", outer.clone()),
                ("fill", page.clone()),
                ("end", None),
                ("clip", rect(30.0, 130.0, 30.0, 20.0)),
                ("fill", page.clone()),
                ("end", None),
                ("clip", outer.clone()),
                ("end", None),
                ("clip", outer.clone()),
                ("end", None),
                ("clip", outer),
                ("end", None),
                ("fill", page),
            ]
        );
        // The PDF sets one clip at a time, each in a graphics state of its own.
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut fonts = Fonts::new(&book);
        let document = Document::default();
        let mut painter = Painter {
            document: &document,
            fonts: &mut fonts,
            pdf_fonts: HashMap::new(),
            images: Images::default(),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        painter.paint(Pt(100.0), Pt(200.0), &items).expect("a page");
        painter.pdf.set_compression(pdf::Compression::None);
        let text = String::from_utf8_lossy(&painter.pdf.to_bytes().expect("a PDF")).into_owned();
        let operators: Vec<&str> = text
            .lines()
            .filter_map(|line| match line {
                "q" | "Q" | "f" => Some(line),
                "W n" => Some("W"),
                _ => None,
            })
            .collect();
        assert_eq!(
            operators.join(" "),
            "q W q f Q Q q W q f Q Q q W Q q W Q q W Q q f Q"
        );
    }

    #[test]
    fn rectangles_are_flipped_and_cut_to_the_page() {
        let rect = |x: f64, y: f64, width: f64, height: f64| DisplayItem::Rect {
            at: Point { x: Pt(x), y: Pt(y) },
            width: Pt(width),
            height: Pt(height),
            color: Color::rgb(1, 2, 3),
        };
        let items = [
            // 20 pt down to 60 pt down: 140 to 180 pt up.
            rect(10.0, 20.0, 30.0, 40.0),
            // Past the left and top edges: the part on the page.
            rect(-50.0, -10.0, 100.0, 30.0),
            // Wholly off the page: nothing.
            rect(500.0, 500.0, 10.0, 10.0),
        ];
        let (drawn, _) = painted(&Document::default(), crate::testing::minimal(), &items);
        let color = Color::rgb(1, 2, 3);
        assert_eq!(
            fills(&drawn),
            [
                (
                    pdf::GraphicsPath::rect(Pt(10.0), Pt(140.0), Pt(30.0), Pt(40.0)),
                    color
                ),
                (
                    pdf::GraphicsPath::rect(Pt(0.0), Pt(180.0), Pt(50.0), Pt(20.0)),
                    color
                ),
            ]
        );
    }

    #[test]
    fn pictures_are_flipped_and_kept_to_what_a_pdf_holds() {
        let mut document = Document::default();
        let gif = document.add_image(crate::ir::ImageData::new(
            ImageFormat::Other("gif".into()),
            vec![1, 2],
        ));
        let cropped = ImageItem {
            crop: Some(Crop::default().with_left(0.1)),
            ..picture(gif, 60.0, 20.0, 10.0, 10.0)
        };
        let items = [
            // A grey box of the picture's size, 140 to 180 pt up.
            DisplayItem::Image(picture(gif, 10.0, 20.0, 30.0, 40.0)),
            // No width or no height, or wholly off the page: nothing.
            DisplayItem::Image(picture(gif, 10.0, 20.0, 0.0, 0.0)),
            DisplayItem::Image(picture(gif, 10.0, 20.0, 0.0, 20.0)),
            DisplayItem::Image(picture(gif, 500.0, 500.0, 10.0, 10.0)),
            // Larger than a PDF holds: the part on the page.
            DisplayItem::Image(picture(gif, 10.0, 20.0, 40_000.0, 40_000.0)),
            // Its crop takes nothing off the box that stands for it.
            DisplayItem::Image(cropped),
        ];
        let (drawn, report) = painted(&document, crate::testing::minimal(), &items);
        let boxes: Vec<pdf::GraphicsPath> = fills(&drawn)
            .into_iter()
            .map(|(path, color)| {
                assert_eq!(color, PLACEHOLDER);
                path
            })
            .collect();
        assert_eq!(
            boxes,
            [
                pdf::GraphicsPath::rect(Pt(10.0), Pt(140.0), Pt(30.0), Pt(40.0)),
                pdf::GraphicsPath::rect(Pt(10.0), Pt(0.0), Pt(90.0), Pt(180.0)),
                pdf::GraphicsPath::rect(Pt(60.0), Pt(170.0), Pt(10.0), Pt(10.0)),
            ]
        );
        let all = messages(&report);
        assert!(all.iter().any(|m| m.contains("gif")), "{all:?}");
        assert!(!all.iter().any(|m| m.contains("cropped")), "{all:?}");
    }

    /// Boxes as text, to a hundredth of a point.
    fn rounded(boxes: &[Bounds]) -> Vec<String> {
        boxes
            .iter()
            .map(|(x, y, w, h)| format!("{:.2} {:.2} {:.2} {:.2}", x.0, y.0, w.0, h.0))
            .collect()
    }

    /// The clips and images of `drawn` in their order, clips by their paths.
    fn clipped(drawn: &[Drawn]) -> Vec<String> {
        drawn
            .iter()
            .map(|item| match item {
                Drawn::PushClip(path) => format!("clip {path:?}"),
                Drawn::PopClip => "end".to_owned(),
                Drawn::Image(_, at) => format!("image {}", rounded(&[*at]).concat()),
                Drawn::Turned(_, matrix) => {
                    // Without the sign of a zero.
                    let matrix = matrix.map(|value| format!("{:.2}", value + 0.0));
                    format!("turned {}", matrix.join(" "))
                }
                _ => "other".to_owned(),
            })
            .collect()
    }

    /// A clip to the box from (`x`, `y`), `w` by `h`, as `clipped` writes it.
    fn clip(x: f64, y: f64, w: f64, h: f64) -> String {
        format!(
            "clip {:?}",
            pdf::GraphicsPath::rect(Pt(x), Pt(y), Pt(w), Pt(h))
        )
    }

    #[test]
    fn cropped_images_fill_their_frame_with_the_part_left_as_word_draws_them() {
        let mut document = Document::default();
        let png = document.add_image(crate::ir::ImageData::new(ImageFormat::Png, PIXEL.to_vec()));
        // A frame of 72 by 36 pt, 144 to 180 pt up, half that of E-vml-crop-rotate.
        let draw = |crop: Crop| {
            let item = ImageItem {
                crop: Some(crop),
                ..picture(png, 10.0, 20.0, 72.0, 36.0)
            };
            let (drawn, report) = painted(
                &document,
                crate::testing::minimal(),
                &[DisplayItem::Image(item)],
            );
            assert_eq!(messages(&report), [""; 0]);
            clipped(&drawn)
        };
        let frame = || clip(10.0, 144.0, 72.0, 36.0);
        let none = Crop::default();
        // Cases 02 to 06: a tenth off one side leaves nine tenths, which fill the frame.
        let cases = [
            (none.with_left(0.1), "image 2.00 144.00 80.00 36.00"),
            (none.with_right(0.1), "image 10.00 144.00 80.00 36.00"),
            (none.with_top(0.1), "image 10.00 144.00 72.00 40.00"),
            (none.with_bottom(0.1), "image 10.00 140.00 72.00 40.00"),
            // Both sides and both ends at once.
            (
                none.with_left(0.25)
                    .with_right(0.15)
                    .with_top(0.3)
                    .with_bottom(0.2),
                "image -20.00 129.60 120.00 72.00",
            ),
            // More off the left than the right adds: an empty strip at the right.
            (
                none.with_left(0.1).with_right(-0.3),
                "image 4.00 144.00 60.00 36.00",
            ),
        ];
        for (crop, image) in cases {
            assert_eq!(
                draw(crop),
                [frame(), image.to_owned(), "end".to_owned()],
                "{crop:?}"
            );
        }
        // Case 07: Word draws the image 130.91 pt wide, 13.09 pt into its frame of 144 pt.
        assert_eq!(
            draw(none.with_left(-0.1)),
            ["image 16.55 144.00 65.45 36.00"]
        );
        assert_eq!(draw(none), ["image 10.00 144.00 72.00 36.00"]);
        // So much room around it that none of it would show.
        assert_eq!(draw(none.with_top(-1e6)), [""; 0]);
    }

    #[test]
    fn a_cropped_image_is_kept_to_the_page_and_to_the_clip_around_it() {
        let mut document = Document::default();
        let png = document.add_image(crate::ir::ImageData::new(ImageFormat::Png, PIXEL.to_vec()));
        let half = |x: f64| {
            DisplayItem::Image(ImageItem {
                crop: Some(Crop::default().with_left(0.5)),
                ..picture(png, x, 20.0, 40.0, 40.0)
            })
        };
        let at = |x: f64, y: f64| Point { x: Pt(x), y: Pt(y) };
        let items = [
            half(80.0),
            DisplayItem::PushClip {
                at: at(0.0, 30.0),
                width: Pt(50.0),
                height: Pt(10.0),
            },
            half(10.0),
            DisplayItem::PopClip,
        ];
        let (drawn, _) = painted(&document, crate::testing::minimal(), &items);
        assert_eq!(
            clipped(&drawn),
            [
                clip(80.0, 140.0, 20.0, 40.0),
                "image 40.00 140.00 80.00 40.00".to_owned(),
                "end".to_owned(),
                clip(0.0, 160.0, 50.0, 10.0),
                clip(10.0, 140.0, 40.0, 40.0),
                "image -30.00 140.00 80.00 40.00".to_owned(),
                "end".to_owned(),
                "end".to_owned(),
            ]
        );
    }

    #[test]
    fn a_crop_that_leaves_nothing_draws_a_grey_box_and_is_reported() {
        let mut document = Document::default();
        let mut add = |format, data| document.add_image(crate::ir::ImageData::new(format, data));
        let png = add(ImageFormat::Png, PIXEL.to_vec());
        let jpeg = add(ImageFormat::Jpeg, images::tests::jpeg());
        let gif = add(ImageFormat::Other("GIF".into()), b"GIF89a".to_vec());
        let none = Crop::default();
        let crops = [
            none.with_left(0.5).with_right(0.5),
            none.with_top(0.8).with_bottom(0.7),
            none.with_left(f64::NAN),
            // A little more than nothing in binary: 1 - 0.7 - 0.3 is 5.6e-17.
            none.with_left(0.7).with_right(0.3),
            none.with_top(0.7).with_bottom(0.3),
        ];
        let nothing = "pictures cropped to nothing are drawn as grey boxes";
        let format = "pictures in GIF format are drawn as grey boxes";
        for (image, said) in [(png, nothing), (jpeg, nothing), (gif, format)] {
            for crop in crops {
                let (drawn, all) = cropped(&document, image, crop);
                assert_eq!(clipped(&drawn), ["other"], "{crop:?}");
                let frame = pdf::GraphicsPath::rect(Pt(10.0), Pt(140.0), Pt(40.0), Pt(40.0));
                assert_eq!(fills(&drawn), [(frame, PLACEHOLDER)], "{crop:?}");
                assert_eq!(all, [said], "{crop:?}");
            }
        }
    }

    #[test]
    fn the_smallest_part_that_word_writes_is_more_than_nothing() {
        let frame = (Pt(10.0), Pt(140.0), Pt(40.0), Pt(40.0));
        let none = Crop::default();
        // `r="99999"` of DrawingML and `cropright="65535f"` of VML.
        for units in [100_000.0, 65_536.0] {
            let cut = 1.0 - 1.0 / units;
            let (_, _, width, height) = uncropped(frame, none.with_right(cut)).unwrap();
            assert!((width.0 / 40.0 / units - 1.0).abs() < 1e-6, "{width:?}");
            assert_eq!(height, Pt(40.0));
            let (_, _, width, height) = uncropped(frame, none.with_top(cut)).unwrap();
            assert_eq!(width, Pt(40.0));
            assert!((height.0 / 40.0 / units - 1.0).abs() < 1e-6, "{height:?}");
        }
    }

    /// What picture `image` draws in the frame from 10 pt on and 140 to 180 pt up, cropped,
    /// and the messages of the report.
    fn cropped(document: &Document, image: ImageId, crop: Crop) -> (Vec<Drawn>, Vec<String>) {
        let item = ImageItem {
            crop: Some(crop),
            ..picture(image, 10.0, 20.0, 40.0, 40.0)
        };
        let (drawn, report) = painted(
            document,
            crate::testing::minimal(),
            &[DisplayItem::Image(item)],
        );
        let all = messages(&report).iter().map(ToString::to_string).collect();
        (drawn, all)
    }

    #[test]
    fn a_crop_that_enlarges_past_what_a_pdf_holds_shows_a_grey_box_and_nothing_cut_off() {
        // A hundred thousandth of an image: its last pixel is 4,000,000 pt wide in a PNG file of
        // one, and 250,000 pt in a JPEG file of sixteen.
        for (format, data) in [
            (ImageFormat::Png, PIXEL.to_vec()),
            (ImageFormat::Jpeg, images::tests::jpeg()),
        ] {
            let mut document = Document::default();
            let image = document.add_image(crate::ir::ImageData::new(format, data));
            let (drawn, all) = cropped(&document, image, Crop::default().with_left(0.99999));
            assert_eq!(clipped(&drawn), ["other"]);
            assert_eq!(
                fills(&drawn),
                [(
                    pdf::GraphicsPath::rect(Pt(10.0), Pt(140.0), Pt(40.0), Pt(40.0)),
                    PLACEHOLDER
                )]
            );
            assert_eq!(
                all,
                ["pictures enlarged by their crop past what a PDF holds are drawn as grey boxes"]
            );
        }
    }

    #[test]
    fn a_metafile_shows_the_part_its_crop_leaves_on_the_page_as_paths() {
        // A black box over the left half of the picture, without an outline.
        let black: &[(u32, &[i32])] = &[
            (37, &[i32::MIN | 4]),
            (37, &[i32::MIN | 8]),
            (43, &[0, 0, 50, 100]),
        ];
        let mut document = Document::default();
        let mut add = |format, data| document.add_image(crate::ir::ImageData::new(format, data));
        let picture_of_box = add(ImageFormat::Emf, crate::testing::emf(100, 100, black));
        // The format is only a name: the reader tells which of the two it is.
        let named_wmf = add(ImageFormat::Wmf, crate::testing::emf(100, 100, black));
        let damaged = add(ImageFormat::Wmf, b"no picture".to_vec());
        // The box from 10 to 30 pt, from its first corner on.
        let black_box = |corners: [(f64, f64); 4]| {
            let [first, rest @ ..] = corners.map(|(x, y)| (Pt(x), Pt(y)));
            let mut path = pdf::GraphicsPath::new(first.0, first.1);
            for (x, y) in rest {
                path.line_to(x, y);
            }
            path.close();
            [(path.with_fill_rule(pdf::FillRule::EvenOdd), Color::BLACK)]
        };
        let corners = [(10.0, 180.0), (30.0, 180.0), (30.0, 140.0), (10.0, 140.0)];
        let from_edge = [(30.0, 180.0), (30.0, 140.0), (10.0, 140.0), (10.0, 180.0)];
        let inside = [clip(10.0, 140.0, 40.0, 40.0), "other".into(), "end".into()];
        // Without a quarter of the picture on each side: the box takes half of the frame, and
        // its left half is cut off.
        let quarter = Crop::default().with_left(0.25).with_right(0.25);
        let nothing = Crop::default().with_left(0.5).with_right(0.5);
        let whole = "pictures cropped to nothing are drawn whole";
        for image in [picture_of_box, named_wmf] {
            for (crop, corners, said) in [
                (Crop::default(), corners, None),
                (quarter, from_edge, None),
                (nothing, corners, Some(whole)),
            ] {
                let (drawn, all) = cropped(&document, image, crop);
                assert_eq!(clipped(&drawn), inside, "{crop:?}");
                assert_eq!(fills(&drawn), black_box(corners), "{crop:?}");
                assert_eq!(all, Vec::from_iter(said), "{crop:?}");
            }
        }
        // Only room beside the picture is left: nothing of it shows, which is reported.
        let beside = Crop::default().with_left(1.5).with_right(-1.0);
        let (drawn, all) = cropped(&document, picture_of_box, beside);
        assert_eq!((drawn.len(), all), (0, vec![BESIDE.to_owned()]));
        // One that cannot be read: a grey box, named once and as nothing else.
        let (drawn, all) = cropped(&document, damaged, nothing);
        assert_eq!(clipped(&drawn), ["other"]);
        assert_eq!(fills(&drawn)[0].1, PLACEHOLDER);
        assert_eq!(all.len(), 1, "{all:?}");
        assert!(all[0].starts_with("EMF and WMF pictures that cannot be read"));

        // Only what is on the page, 100 pt wide, and nothing of a picture past it.
        for (x, shown) in [(80.0, vec![clip(80.0, 140.0, 20.0, 40.0)]), (120.0, vec![])] {
            let item = DisplayItem::Image(picture(picture_of_box, x, 20.0, 40.0, 40.0));
            let (drawn, _) = painted(&document, crate::testing::minimal(), &[item]);
            assert_eq!(clipped(&drawn).first(), shown.first());
        }
    }

    #[test]
    fn a_metafile_leaves_the_room_a_crop_adds_empty() {
        // A white box far past the picture on all sides.
        let past: &[(u32, &[i32])] = &[(37, &[i32::MIN | 8]), (43, &[-100, -100, 200, 200])];
        let mut document = Document::default();
        let mut add = |data| document.add_image(crate::ir::ImageData::new(ImageFormat::Emf, data));
        let picture_of_box = add(crate::testing::emf(100, 100, past));
        let damaged = add(b"no picture".to_vec());
        let none = Crop::default();
        for (crop, room) in [
            (
                none.with_left(-0.5).with_right(-0.5),
                clip(20.0, 140.0, 20.0, 40.0),
            ),
            (none.with_top(-1.0), clip(10.0, 140.0, 40.0, 20.0)),
        ] {
            let (drawn, all) = cropped(&document, picture_of_box, crop);
            assert_eq!(clipped(&drawn), [room, "other".into(), "end".into()]);
            assert_eq!(all, [""; 0]);
            // A grey box takes the frame, as that of another picture does.
            let (drawn, _) = cropped(&document, damaged, crop);
            let frame = pdf::GraphicsPath::rect(Pt(10.0), Pt(140.0), Pt(40.0), Pt(40.0));
            assert_eq!(fills(&drawn), [(frame, PLACEHOLDER)]);
        }
        // Of the frame only room is on the page, 100 pt wide.
        let item = ImageItem {
            crop: Some(none.with_left(-3.0)),
            ..picture(picture_of_box, 80.0, 20.0, 40.0, 40.0)
        };
        let item = DisplayItem::Image(item);
        let (drawn, report) = painted(&document, crate::testing::minimal(), &[item]);
        assert_eq!((drawn.len(), messages(&report)), (0, Vec::new()));
    }

    /// Three pages, the first with the EMF pictures `files`, laid out once; twice with
    /// `field`, which shows the number of pages.
    fn metafiles_on_three_pages(files: &[Vec<u8>], field: bool) -> Document {
        use crate::ir::{
            Field, FieldKind, ImageData, Inline, InlineObject, ObjectContent, PageSetup, Paragraph,
            ParagraphProps, Picture, RunFonts, RunStyle, Section, Size,
        };

        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let number = field.then(|| Inline::Field(Field::new(FieldKind::NumPages, style)));
        let mut first: Vec<Inline> = Vec::from_iter(number);
        for file in files {
            let image = document.add_image(ImageData::new(ImageFormat::Emf, file.clone()));
            let picture = ObjectContent::Picture(Picture::new(image));
            let size = Size::new(Pt(10.0), Pt(10.0));
            first.push(Inline::Object(InlineObject::new(picture, size)));
        }
        let next = ParagraphProps::default().with_page_break_before(true);
        let empty = Paragraph::new(style).with_props(next);
        document.add_section(Section::new(PageSetup::new(PageSize::A4)).with_blocks([
            Paragraph::new(style).with_inlines(first).into(),
            empty.clone().into(),
            empty.into(),
        ]));
        document
    }

    #[test]
    fn what_metafiles_leave_out_is_reported_however_often_the_document_is_laid_out() {
        // A picture with a gradient and a box, one of a gradient alone, one with a box and a
        // letter the font lacks, and one that cannot be read.
        let gradient: (u32, &[i32]) = (118, &[]);
        let square: (u32, &[i32]) = (43, &[0, 0, 50, 50]);
        let text = [0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 76, 0, 0, 0, 0, 0, 0, 66];
        let text: (u32, &[i32]) = (84, &text);
        let files = [
            crate::testing::emf(100, 100, &[gradient, square]),
            crate::testing::emf(100, 100, &[gradient]),
            crate::testing::emf(100, 100, &[text, square]),
            b"no picture".to_vec(),
        ];
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        for (number, starts) in [
            (0, &["colour gradients in EMF and WMF pictures"][..]),
            (
                1,
                &[
                    "colour gradients in EMF and WMF pictures",
                    "EMF and WMF pictures that hold only what is not drawn",
                ],
            ),
            (2, &["EMF and WMF pictures whose text cannot all be drawn"]),
            (3, &["EMF and WMF pictures that cannot be read"]),
        ] {
            for field in [false, true] {
                let document = metafiles_on_three_pages(&files[number..=number], field);
                let rendered = render_pdf(&document, &book, &RenderOptions::new());
                let mut notes = messages(rendered.expect("a PDF").report());
                notes.retain(|note| note.contains("EMF and WMF pictures"));
                assert_eq!(notes.len(), starts.len(), "{notes:?}");
                for (note, start) in notes.iter().zip(starts) {
                    assert!(note.starts_with(start), "{notes:?}");
                }
            }
        }
    }

    #[test]
    fn the_fonts_of_metafiles_are_reported_however_often_the_document_is_laid_out() {
        // A letter in GDI's own font, which a picture has before it asks for one and which is
        // not there; the font that is may be embedded for viewing and printing alone.
        let text = [0, 0, 0, 0, 1, 0, 0, 0, 50, 1, 76, 0, 0, 0, 0, 0, 0, 65];
        let picture = crate::testing::emf(100, 100, &[(84, &text)]);
        let printing =
            crate::testing::patched(crate::testing::minimal(), b"OS/2", 8, &4_u16.to_be_bytes());
        let book = crate::testing::book(vec![printing]);
        let reported = |field| {
            let document = metafiles_on_three_pages(&[picture.clone(), picture.clone()], field);
            let rendered = render_pdf(&document, &book, &RenderOptions::new());
            let mut messages = messages(rendered.expect("a PDF").report());
            // The font has no digits for the number of pages.
            messages.retain(|message| !message.contains("U+0033"));
            messages
        };
        let once = reported(false);
        assert_eq!(reported(true), once);
        for part in [
            "\"System\" bold →",
            "such as U+0041",
            "viewing and printing",
        ] {
            let said = once.iter().filter(|message| message.contains(part));
            assert_eq!(said.count(), 1, "{part}: {once:?}");
        }
        assert_eq!(once.len(), 3, "{once:?}");
    }

    #[test]
    fn metafiles_that_fit_into_one_layout_pass_are_drawn_in_every_one() {
        // Two pictures of a box without an outline, five segments and a path each.
        let picture =
            crate::testing::emf(100, 100, &[(37, &[i32::MIN | 8]), (43, &[0, 0, 50, 50])]);
        let document = metafiles_on_three_pages(&[picture.clone(), picture], true);
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        for (most, drawn) in [(26, 2), (25, 1)] {
            let mut images = Images::default();
            images.metafiles = metafiles::Metafiles::allowing(most);
            let images = RefCell::new(images);
            let mut passes = 0;
            let painted = pages::paginate_into(
                &document,
                &mut Fonts::new(&book),
                &mut Shaper::new(),
                DEFAULT_MAX_PAGES,
                || {
                    passes += 1;
                    PdfPages::new(&document, &images, pdf::Compression::None)
                },
            )
            .expect("the pages");
            assert_eq!((passes, painted.pdf.page_count()), (2, 3));
            assert_eq!(painted.notes.entries.len(), 2 - drawn);
            let bytes = painted.pdf.to_bytes().expect("the bytes");
            // The boxes are filled by the even-odd rule, a grey box is not.
            let text = String::from_utf8_lossy(&bytes);
            assert_eq!(text.matches("\nf*\n").count(), drawn);
        }
    }

    /// The sizes in pixels of the images of `drawn`.
    fn sizes(drawn: &[Drawn]) -> Vec<(u32, u32)> {
        drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Image(image, _) | Drawn::Turned(image, _) => {
                    Some((image.width(), image.height()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_cropped_png_image_keeps_only_the_pixels_its_crop_leaves() {
        let mut document = Document::default();
        let png = document.add_image(crate::ir::ImageData::new(
            ImageFormat::Png,
            images::tests::png(20, 10),
        ));
        let none = Crop::default();
        // Sides on the edges of pixels: the part fills the frame, and needs no clip.
        for (crop, size) in [
            (none.with_left(0.1), (18, 10)),
            (none.with_right(0.1), (18, 10)),
            (none.with_top(0.1), (20, 9)),
            (none.with_bottom(0.3).with_left(0.45), (11, 7)),
        ] {
            let (drawn, all) = cropped(&document, png, crop);
            assert_eq!(sizes(&drawn), [size], "{crop:?}");
            assert_eq!(clipped(&drawn), ["image 10.00 140.00 40.00 40.00"]);
            assert_eq!(all, [""; 0]);
        }
        // Between them: the pixels left in part stay, 14 of the 20, and the frame clips them.
        // The 13.5 left fill its 40 pt, so the part starts half a pixel before it.
        let (drawn, _) = cropped(&document, png, none.with_left(0.125).with_right(0.2));
        assert_eq!(sizes(&drawn), [(14, 10)]);
        assert_eq!(
            clipped(&drawn),
            [
                clip(10.0, 140.0, 40.0, 40.0),
                "image 8.52 140.00 41.48 40.00".to_owned(),
                "end".to_owned()
            ]
        );
        // Room beside what is left: the part keeps its place, and the rest stays empty.
        let (drawn, _) = cropped(&document, png, none.with_top(0.5).with_bottom(-0.5));
        assert_eq!(sizes(&drawn), [(20, 5)]);
        assert_eq!(clipped(&drawn), ["image 10.00 160.00 40.00 20.00"]);
        // Only room is left: nothing of the image shows.
        let (drawn, all) = cropped(&document, png, none.with_left(1.5).with_right(-1.0));
        assert_eq!(drawn.len(), 0);
        assert_eq!(
            all,
            ["pictures whose crop lies beside their image are left out"]
        );
    }

    #[test]
    fn a_cropped_jpeg_image_is_cut_to_the_pixels_left() {
        let mut document = Document::default();
        let data = crate::ir::ImageData::new(ImageFormat::Jpeg, images::tests::jpeg());
        let jpeg = document.add_image(data);
        let (drawn, all) = cropped(&document, jpeg, Crop::default().with_left(0.5));
        assert_eq!(sizes(&drawn), [(8, 8)]);
        assert_eq!(clipped(&drawn), ["image 10.00 140.00 40.00 40.00"]);
        assert_eq!(all.len(), 0);
    }

    /// A paragraph of pictures, each with its crop if it has one, rendered without compression,
    /// whose parts are cut within `allowance`.
    fn rendered_crops(
        images: &[crate::ir::ImageData],
        crops: &[(usize, Option<Crop>)],
        allowance: pdf::ImageAllowance,
    ) -> Rendered {
        use crate::ir::{
            Inline, InlineObject, ObjectContent, PageSetup, Paragraph, Picture, RunFonts, RunStyle,
            Section, Size,
        };

        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let images = images.iter().cloned();
        let ids: Vec<ImageId> = images.map(|image| document.add_image(image)).collect();
        let pictures = crops.iter().map(|&(image, crop)| {
            let picture = Picture::new(ids[image]).with_crop(crop);
            let size = Size::new(Pt(8.0), Pt(5.0));
            Inline::Object(InlineObject::new(ObjectContent::Picture(picture), size))
        });
        let paragraph = Paragraph::new(style).with_inlines(pictures.collect::<Vec<_>>());
        document.add_section(
            Section::new(PageSetup::new(PageSize::A4)).with_blocks([paragraph.into()]),
        );
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let options = RenderOptions::new().with_compression(pdf::Compression::None);
        let mut rendered = render_pdf(&document, &book, &options).expect("a PDF");
        rendered.pdf.set_image_allowance(allowance);
        rendered
    }

    /// The PDF of [`rendered_crops`], and the messages of its report.
    fn pdf_of_crops(
        images: &[crate::ir::ImageData],
        crops: &[(usize, Option<Crop>)],
        allowance: pdf::ImageAllowance,
    ) -> (Vec<u8>, Vec<String>) {
        let rendered = rendered_crops(images, crops, allowance);
        let (pdf, report) = rendered.into_bytes().expect("the bytes");
        let all = messages(&report).iter().map(ToString::to_string).collect();
        (pdf, all)
    }

    /// The width, the height and the data of each image of a PDF.
    fn images_of(pdf: &[u8]) -> Vec<(u32, u32, &[u8])> {
        let find = |from: usize, what: &[u8]| {
            let mut windows = pdf[from..].windows(what.len());
            windows.position(|bytes| bytes == what).map(|at| from + at)
        };
        let number = |at: usize| {
            let digits = pdf[at..].iter().take_while(|byte| byte.is_ascii_digit());
            digits.fold(0, |number, digit| 10 * number + u32::from(digit - b'0'))
        };
        let mut images = Vec::new();
        let mut at = 0;
        while let Some(image) = find(at, b"/Subtype /Image /Width ") {
            let width = image + b"/Subtype /Image /Width ".len();
            let height = find(width, b"/Height ").unwrap() + b"/Height ".len();
            let data = find(height, b"stream\n").unwrap() + b"stream\n".len();
            at = find(data, b"\nendstream").unwrap();
            images.push((number(width), number(height), &pdf[data..at]));
        }
        images
    }

    /// What is shown and what is hidden of the pictures of the tests below.
    const SHOWN: u8 = 0x11;
    const HIDDEN: u8 = 0xEE;

    /// The image in the place of a part that is not cut: a pixel of the placeholder's grey.
    const BOX: (u32, u32, &[u8]) = (1, 1, &[0xC0]);

    #[test]
    fn a_document_of_150_photos_holds_the_shown_part_of_each_and_reports_nothing() {
        use crate::ir::ImageData;

        // Files that all differ: PNG files by their size, JPEG files by a comment.
        let photos: Vec<ImageData> = Vec::from_iter((0..150_u8).map(|n| {
            if n % 2 == 0 {
                let (width, height) = (20 + 2 * u32::from(n / 2 % 10), 10 + u32::from(n / 20));
                let file = images::tests::png_of_halves(width, height, HIDDEN, SHOWN);
                ImageData::new(ImageFormat::Png, file)
            } else {
                let mut file = images::tests::jpeg();
                file.splice(2..2, [0xFF, 0xFE, 0, 3, n]);
                ImageData::new(ImageFormat::Jpeg, file)
            }
        }));
        let half = Crop::default().with_left(0.5);
        let crops: Vec<(usize, Option<Crop>)> = (0..150).map(|n| (n, Some(half))).collect();
        let (pdf, notes) = pdf_of_crops(&photos, &crops, pdf::ImageAllowance::default());
        assert_eq!(notes, [""; 0]);
        let drawn = images_of(&pdf);
        let jpegs = drawn
            .iter()
            .filter(|(.., data)| data.starts_with(b"\xFF\xD8"));
        assert_eq!((drawn.len(), jpegs.count()), (150, 75));
        for (width, height, data) in drawn {
            if data.starts_with(b"\xFF\xD8") {
                assert_eq!((width, height), (8, 8));
            } else {
                assert_eq!(data, vec![SHOWN; (width * height) as usize]);
                assert!((10..20).contains(&width), "{width}");
            }
        }
    }

    /// What `item` of `document` draws, as `clipped` writes it, and the messages of the report.
    fn turned(document: &Document, item: ImageItem) -> (Vec<String>, Vec<String>) {
        let items = [DisplayItem::Image(item)];
        let (drawn, report) = painted(document, crate::testing::minimal(), &items);
        let all = messages(&report).iter().map(ToString::to_string).collect();
        (clipped(&drawn), all)
    }

    /// The path through `points`, closed, as `clipped` writes a clip to it.
    fn clip_through(points: &[(f64, f64)]) -> String {
        let mut points = points.iter();
        let (x, y) = points.next().expect("a point");
        let mut path = pdf::GraphicsPath::new(Pt(*x), Pt(*y));
        for (x, y) in points {
            path.line_to(Pt(*x), Pt(*y));
        }
        path.close();
        format!("clip {path:?}")
    }

    #[test]
    fn a_thousand_crops_of_one_picture_are_grey_boxes_past_the_allowance_and_hide_nothing() {
        use crate::ir::ImageData;

        // A hundred times ten different parts of the right half.
        let crops: Vec<(usize, Option<Crop>)> = (0..1000)
            .map(|n| {
                let (left, top) = (f64::from(n % 100) / 200.0, f64::from(n / 100) / 10.0);
                (0, Some(Crop::default().with_left(0.5 + left).with_top(top)))
            })
            .collect();
        let png = ImageData::new(
            ImageFormat::Png,
            images::tests::png_of_halves(200, 10, HIDDEN, SHOWN),
        );
        // Each part takes 400,000 for the compressor alone.
        let allowance = pdf::ImageAllowance::default().with_cutting(100_000_000, 1 << 20);
        let (pdf, notes) = pdf_of_crops(&[png], &crops, allowance);
        assert_eq!(
            notes,
            [
                "cropped pictures that would take too much time or memory to cut are drawn as grey \
                 boxes"
            ]
        );
        // The others are a grey pixel in their place each.
        let drawn = images_of(&pdf);
        assert_eq!(drawn.len(), 1000);
        let (boxes, cut): (Vec<_>, Vec<_>) = drawn.into_iter().partition(|image| *image == BOX);
        assert!((100..250).contains(&cut.len()), "{} cut", cut.len());
        assert_eq!(boxes.len() + cut.len(), 1000);
        for (width, height, data) in cut {
            assert_eq!(data, vec![SHOWN; (width * height) as usize]);
        }
    }

    #[test]
    fn crops_past_the_allowance_are_drawn_from_the_whole_picture_if_the_document_shows_it() {
        use crate::ir::ImageData;

        let png = ImageData::new(
            ImageFormat::Png,
            images::tests::png_of_halves(200, 10, HIDDEN, SHOWN),
        );
        let crop = Some(Crop::default().with_left(0.5));
        for crops in [[(0, crop), (0, None)], [(0, None), (0, crop)]] {
            let none = pdf::ImageAllowance::default().with_cutting(0, 0);
            let (pdf, notes) = pdf_of_crops(std::slice::from_ref(&png), &crops, none);
            assert_eq!(notes, [] as [&str; 0]);
            // The whole picture, which is transparent nowhere, and no grey box.
            let sizes: Vec<_> = images_of(&pdf)
                .iter()
                .map(|image| (image.0, image.1))
                .collect();
            assert_eq!(sizes, [(200, 10)]);
        }
    }

    #[test]
    fn every_way_of_saving_reports_the_cropped_pictures_that_are_damaged() {
        use crate::ir::ImageData;

        // A JPEG file with a code its table does not have, and a PNG file whose rows end early.
        let mut jpeg = images::tests::jpeg();
        let at = jpeg.len() - 7;
        assert_eq!(jpeg[at], 0x9F);
        jpeg[at] = 0xFE;
        let png = images::tests::png_without_rows(20, 10);
        let images = [
            ImageData::new(ImageFormat::Jpeg, jpeg.clone()),
            ImageData::new(ImageFormat::Png, png),
        ];
        let half = Some(Crop::default().with_left(0.5));
        let allowance = pdf::ImageAllowance::default;
        let said = [
            "cropped JPEG pictures that are damaged or of a rare kind are drawn as grey boxes",
            "cropped PNG pictures that are damaged are drawn as grey boxes",
        ];
        let (bytes, all) = pdf_of_crops(&images, &[(0, half), (1, half)], allowance());
        assert_eq!(all, said);
        assert_eq!(images_of(&bytes), [BOX, BOX]);
        let render = || rendered_crops(&images, &[(0, half), (1, half)], allowance());
        // Nothing is said of them before the PDF is written.
        assert_eq!(messages(render().report()), [""; 0]);
        let mut written = Vec::new();
        let report = render().write_to(&mut written).expect("written");
        assert_eq!(messages(&report), said);
        assert_eq!(written, bytes);
        let path = std::env::temp_dir().join(format!("ow-uncut-{}.pdf", std::process::id()));
        let report = render().save(&path).expect("saved");
        assert_eq!(std::fs::read(&path).expect("the file"), bytes);
        std::fs::remove_file(&path).expect("removed");
        assert_eq!(messages(&report), said);
        // The JPEG file is drawn as it is where nothing is cut off it.
        for crop in [None, Some(Crop::default().with_left(-0.5))] {
            let (bytes, all) = pdf_of_crops(&images, &[(0, crop)], allowance());
            assert_eq!(all, [""; 0]);
            assert_eq!(images_of(&bytes), [(16, 8, &jpeg[..])]);
        }
    }

    #[test]
    fn pictures_are_read_once_and_reported_by_the_last_of_the_passes_that_numpages_makes() {
        use crate::ir::{Field, FieldKind, ImageData, Inline, InlineObject, ObjectContent};

        // Three pages, laid out twice (see above): a cropped picture and one that cannot be
        // drawn, on each.
        let mut document = Document::default();
        let style = document.add_run_style(
            crate::ir::RunStyle::default()
                .with_fonts(crate::ir::RunFonts::new("Officewright Test")),
        );
        let good = document.add_image(ImageData::new(ImageFormat::Png, images::tests::png(20, 10)));
        let bad = document.add_image(ImageData::new(ImageFormat::Png, vec![1]));
        let object = |image| {
            let picture =
                crate::ir::Picture::new(image).with_crop(Some(Crop::default().with_left(0.5)));
            let size = crate::ir::Size::new(Pt(8.0), Pt(5.0));
            Inline::Object(InlineObject::new(ObjectContent::Picture(picture), size))
        };
        let pages: Vec<crate::ir::Block> = (0..3)
            .map(|page| {
                let props = crate::ir::ParagraphProps::default().with_page_break_before(page > 0);
                crate::ir::Paragraph::new(style)
                    .with_props(props)
                    .with_inlines([
                        Inline::Field(Field::new(FieldKind::NumPages, style)),
                        object(good),
                        object(bad),
                    ])
                    .into()
            })
            .collect();
        let setup = crate::ir::PageSetup::new(PageSize::A4);
        document.add_section(crate::ir::Section::new(setup).with_blocks(pages));
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let read = IMAGES_READ.with(std::cell::Cell::get);
        let options = RenderOptions::new().with_compression(pdf::Compression::None);
        let rendered = render_pdf(&document, &book, &options).expect("a PDF");
        assert_eq!(IMAGES_READ.with(std::cell::Cell::get) - read, 2);
        assert_eq!(rendered.pdf().page_count(), 3);
        let bytes = rendered.pdf().to_bytes().expect("the bytes");
        let text = String::from_utf8_lossy(&bytes);
        assert_eq!(
            text.matches("/Subtype /Image /Width 10 /Height 10").count(),
            1
        );
        assert_eq!(text.matches("/Subtype /Image").count(), 1);
        let notes = messages(rendered.report());
        let boxes = notes
            .iter()
            .filter(|note| note.starts_with("a picture is drawn as a grey box: "));
        assert_eq!(boxes.count(), 1, "{notes:?}");
    }

    #[test]
    fn pictures_are_turned_and_mirrored_about_the_centre_of_their_frame() {
        let mut document = Document::default();
        let png = document.add_image(crate::ir::ImageData::new(ImageFormat::Png, PIXEL.to_vec()));
        // 40 by 20 pt around (50, 100).
        let plain = picture(png, 30.0, 90.0, 40.0, 20.0);
        let item = |rotation: f64, flip_horizontal: bool, flip_vertical: bool| ImageItem {
            rotation,
            flip_horizontal,
            flip_vertical,
            ..plain
        };
        let cases = [
            // Word's PDF of E-vml-crop-rotate, cases 08 and 09: a picture turned by 90 degrees
            // is as wide as its frame is high, around the same centre; clockwise, its lower
            // left corner is the upper left one then.
            (
                item(90.0, false, false),
                "0.00 -40.00 20.00 0.00 40.00 120.00",
            ),
            (
                item(-270.0, false, false),
                "0.00 -40.00 20.00 0.00 40.00 120.00",
            ),
            (
                item(450.0, false, false),
                "0.00 -40.00 20.00 0.00 40.00 120.00",
            ),
            (
                item(180.0, false, false),
                "-40.00 0.00 0.00 -20.00 70.00 110.00",
            ),
            (
                item(270.0, false, false),
                "0.00 40.00 -20.00 0.00 60.00 80.00",
            ),
            // Cases 10 to 12: left to right, top to bottom, and both.
            (item(0.0, true, false), "-40.00 0.00 0.00 20.00 70.00 90.00"),
            (
                item(0.0, false, true),
                "40.00 0.00 0.00 -20.00 30.00 110.00",
            ),
            (
                item(0.0, true, true),
                "-40.00 0.00 0.00 -20.00 70.00 110.00",
            ),
            // Mirrored first, then turned.
            (item(90.0, true, false), "0.00 40.00 20.00 0.00 40.00 80.00"),
            (
                item(90.0, false, true),
                "0.00 -40.00 -20.00 0.00 60.00 120.00",
            ),
            // Any angle: 30 degrees clockwise.
            (
                item(30.0, false, false),
                "34.64 -20.00 10.00 17.32 27.68 101.34",
            ),
        ];
        for (item, matrix) in cases {
            let (drawn, all) = turned(&document, item);
            assert_eq!(drawn, [format!("turned {matrix}")]);
            assert!(all.is_empty(), "{all:?}");
        }
        // A whole turn is none.
        for rotation in [0.0, 360.0, -720.0] {
            let (drawn, _) = turned(&document, item(rotation, false, false));
            assert_eq!(drawn, ["image 30.00 90.00 40.00 20.00"]);
        }
    }

    #[test]
    fn a_cropped_picture_is_cut_before_it_is_turned_or_mirrored() {
        let mut document = Document::default();
        let file = images::tests::png(5, 8);
        let png = document.add_image(crate::ir::ImageData::new(ImageFormat::Png, file));
        let half = ImageItem {
            crop: Some(Crop::default().with_left(0.5)),
            ..picture(png, 30.0, 90.0, 40.0, 20.0)
        };
        // Two and a half pixels fill the frame, and three are cut out of the image: 48 pt, from
        // 8 pt left of the frame. Mirrored, those 8 pt are right of the frame.
        let (drawn, all) = turned(
            &document,
            ImageItem {
                flip_horizontal: true,
                ..half
            },
        );
        let frame = [(70.0, 90.0), (30.0, 90.0), (30.0, 110.0), (70.0, 110.0)];
        assert_eq!(
            drawn,
            [
                clip_through(&frame),
                "turned -48.00 0.00 0.00 20.00 78.00 90.00".to_owned(),
                "end".to_owned()
            ]
        );
        assert_eq!(all, [""; 0]);
        // Turned by a quarter, they are above it, and the clip turns with the picture.
        let (drawn, _) = turned(
            &document,
            ImageItem {
                rotation: 90.0,
                ..half
            },
        );
        let frame = [(40.0, 120.0), (40.0, 80.0), (60.0, 80.0), (60.0, 120.0)];
        assert_eq!(
            drawn,
            [
                clip_through(&frame),
                "turned 0.00 -48.00 20.00 0.00 40.00 128.00".to_owned(),
                "end".to_owned()
            ]
        );
    }

    #[test]
    fn the_part_cut_out_of_an_image_is_turned_and_mirrored_too() {
        let mut document = Document::default();
        let mut add = |format, data| document.add_image(crate::ir::ImageData::new(format, data));
        let png = add(ImageFormat::Png, images::tests::png(8, 8));
        let jpeg = add(ImageFormat::Jpeg, images::tests::jpeg());
        for image in [png, jpeg] {
            let half = ImageItem {
                crop: Some(Crop::default().with_left(0.5)),
                ..picture(image, 30.0, 90.0, 40.0, 20.0)
            };
            let quarter = ImageItem {
                rotation: 90.0,
                ..half
            };
            let mirrored = ImageItem {
                flip_horizontal: true,
                ..half
            };
            // The part fills the frame, so that nothing is left to clip or to report.
            for (item, matrix) in [
                (quarter, "0.00 -40.00 20.00 0.00 40.00 120.00"),
                (mirrored, "-40.00 0.00 0.00 20.00 70.00 90.00"),
            ] {
                let expected = (vec![format!("turned {matrix}")], vec![]);
                assert_eq!(turned(&document, item), expected);
            }
        }
    }

    #[test]
    fn a_turned_or_mirrored_metafile_is_drawn_upright_and_reported() {
        let black: &[(u32, &[i32])] = &[(37, &[i32::MIN | 4]), (43, &[0, 0, 50, 100])];
        let mut document = Document::default();
        let data = crate::testing::emf(100, 100, black);
        let emf = document.add_image(crate::ir::ImageData::new(ImageFormat::Emf, data));
        let plain = picture(emf, 10.0, 20.0, 40.0, 20.0);
        let (upright, all) = turned(&document, plain);
        assert_eq!(upright[0], clip(10.0, 160.0, 40.0, 20.0));
        assert!(all.is_empty(), "{all:?}");
        let quarter = ImageItem {
            rotation: 90.0,
            ..plain
        };
        let across = ImageItem {
            flip_horizontal: true,
            ..plain
        };
        let down = ImageItem {
            flip_vertical: true,
            ..plain
        };
        let said = "turned or mirrored EMF and WMF pictures are drawn upright and not mirrored";
        for item in [quarter, across, down] {
            assert_eq!(
                turned(&document, item),
                (upright.clone(), vec![said.into()])
            );
        }
        // Off the page as it is drawn: nothing, and nothing to report.
        let past = ImageItem {
            rotation: 90.0,
            ..picture(emf, -45.0, 90.0, 40.0, 60.0)
        };
        assert_eq!(turned(&document, past), (vec![], vec![]));
        // The grey box of one that cannot be read is upright too.
        let broken = document.add_image(crate::ir::ImageData::new(ImageFormat::Wmf, vec![1, 2, 3]));
        let boxed = |rotation: f64| {
            let item = ImageItem {
                rotation,
                ..picture(broken, 10.0, 20.0, 40.0, 20.0)
            };
            let items = [DisplayItem::Image(item)];
            let (drawn, report) = painted(&document, crate::testing::minimal(), &items);
            let said = messages(&report).iter().any(|it| it == said);
            (format!("{:?}", fills(&drawn)), drawn.len(), said)
        };
        let (upright, count, _) = boxed(0.0);
        assert_eq!(count, 1);
        assert_eq!(boxed(90.0), (upright, 1, true));
    }

    #[test]
    fn a_turned_picture_is_kept_to_the_page_and_to_what_a_pdf_holds() {
        let mut document = Document::default();
        let png = document.add_image(crate::ir::ImageData::new(ImageFormat::Png, PIXEL.to_vec()));
        let gif = document.add_image(crate::ir::ImageData::new(
            ImageFormat::Other("gif".into()),
            vec![1, 2],
        ));
        let quarter = |image, x, y, width, height| ImageItem {
            rotation: 90.0,
            ..picture(image, x, y, width, height)
        };
        let paths = |item: ImageItem| {
            let items = [DisplayItem::Image(item)];
            let (drawn, report) = painted(&document, crate::testing::minimal(), &items);
            let paths: Vec<_> = fills(&drawn).into_iter().map(|(path, _)| path).collect();
            (paths, drawn.len(), messages(&report).len())
        };
        // Its frame is off the page, left of it, but turned it reaches 15 pt into it; and
        // the other way round.
        let (drawn, _) = turned(&document, quarter(png, -15.0, 90.0, 20.0, 60.0));
        assert_eq!(drawn, ["turned 0.00 -20.00 60.00 0.00 -35.00 90.00"]);
        let (drawn, _) = turned(&document, quarter(png, -45.0, 90.0, 60.0, 20.0));
        assert!(drawn.is_empty(), "{drawn:?}");
        // The grey box of a picture no PDF takes is turned and cut to the page.
        let (boxes, count, _) = paths(quarter(gif, -15.0, 90.0, 20.0, 60.0));
        let part = [(0.0, 70.0), (25.0, 70.0), (25.0, 90.0), (0.0, 90.0)];
        assert_eq!((count, boxes.len()), (1, 1));
        assert_eq!(format!("clip {:?}", boxes[0]), clip_through(&part));
        // Larger than a PDF holds: a grey box over the page, and a note.
        let (boxes, count, notes) = paths(ImageItem {
            rotation: 45.0,
            ..picture(png, -20_000.0, -20_000.0, 40_000.0, 40_000.0)
        });
        assert_eq!((boxes.len(), count, notes), (1, 1, 1));
        // Within what a PDF holds upright, but not turned: a corner is 37,627 pt to the right.
        let wide = picture(png, -1_000.0, -15_900.0, 32_000.0, 32_000.0);
        let (drawn, all) = turned(&document, wide);
        assert_eq!(
            drawn,
            ["image -1000.00 -15900.00 32000.00 32000.00"],
            "{all:?}"
        );
        assert!(all.is_empty(), "{all:?}");
        let (boxes, count, notes) = paths(ImageItem {
            rotation: 45.0,
            ..wide
        });
        assert_eq!((boxes.len(), count, notes), (1, 1, 1));
        // The same upwards alone: the highest corner is 37,627 pt up, none is past 22,677 pt
        // to a side.
        let high = picture(png, -15_950.0, -30_800.0, 32_000.0, 32_000.0);
        let (drawn, all) = turned(&document, high);
        assert_eq!(drawn, ["image -15950.00 -1000.00 32000.00 32000.00"]);
        assert!(all.is_empty(), "{all:?}");
        let (boxes, count, notes) = paths(ImageItem {
            rotation: 45.0,
            ..high
        });
        assert_eq!((boxes.len(), count, notes), (1, 1, 1));
        // Too narrow to show anything.
        let (drawn, all) = turned(&document, quarter(png, 10.0, 10.0, 0.01, 10.0));
        assert_eq!((drawn.len(), all.len()), (0, 0));
    }

    /// 32 by 32 pixels, interlaced: every row has the same byte everywhere, and the filter
    /// that makes noise of it.
    const NOISE: &[u8] = b"\
        \x89PNG\x0D\x0A\x1A\x0A\0\0\0\x0DIHDR\0\0\0\x20\0\0\0\x20\x08\x06\0\0\x01\x04\x7DJb\
        \0\0\x004IDATx\xDA\xED\xCE1\x0D\0\0\x08\x03\xC1\x01G\xF8\x17\xC7\x8E\0\xE8p\x1D\x09\
        \xF9\x5C\xF5Z\x85\x1C\x3C\xE4\x3E\x08\x08\x08\x08\x08\x08\x5C\x0E\0\0\0\0\0\0\xE0\
        \x1D0\x5F\xF5\x20\xE2\xD1\xC4\xE4M\0\0\0\0IEND\xAEB\x60\x82";

    /// No pictures yet, and an allowance of `bytes` for them.
    fn allowing(bytes: usize) -> Images {
        let mut images = Images::default();
        images.allowance = pdf::ImageAllowance::new(bytes);
        images
    }

    #[test]
    fn the_decoded_pictures_of_a_document_share_an_allowance() {
        // Three pictures that take about 2,000 bytes more, decoded, than their files let
        // expect, where 3,000 are allowed, and one that takes no more than its file.
        let mut document = Document::default();
        let mut image = |data: &[u8]| {
            document.add_image(crate::ir::ImageData::new(ImageFormat::Png, data.to_vec()))
        };
        let images = [image(NOISE), image(NOISE), image(NOISE), image(&PIXEL)];
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut painter = Painter {
            document: &document,
            fonts: &mut fonts,
            pdf_fonts: HashMap::new(),
            images: allowing(3000),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        let mut left = 10.0;
        let items = images.map(|image| {
            left += 10.0;
            DisplayItem::Image(picture(image, left, 20.0, 10.0, 10.0))
        });
        let drawn = painter.drawn(Pt(100.0), Pt(200.0), &items);
        let at: Vec<f64> = image_boxes(&drawn)
            .iter()
            .map(|(left, ..)| left.0)
            .collect();
        assert_eq!(at, [20.0, 50.0]);
        assert_eq!(fills(&drawn).len(), 2);
        let notes: Vec<&str> = painter.notes.entries.iter().map(|(.., m)| &**m).collect();
        assert_eq!(
            notes,
            [
                "a picture is drawn as a grey box: image data is too large: the document's \
                 images hold far more than the size of their files lets expect"
            ]
        );
    }

    #[test]
    fn the_pictures_of_all_pages_and_layout_passes_are_read_once_and_share_an_allowance() {
        use crate::ir::{
            Block, Field, FieldKind, ImageData, Inline, InlineObject, ObjectContent, PageSetup,
            Paragraph, ParagraphProps, Picture, RunFonts, RunStyle, Section, Size,
        };

        // As above, with each picture on a page of its own, and the number of pages, which
        // takes a second pass.
        let mut document = Document::default();
        let style = document
            .add_run_style(RunStyle::default().with_fonts(RunFonts::new("Officewright Test")));
        let mut blocks: Vec<Block> = Vec::new();
        let ids = [NOISE, NOISE, NOISE, &PIXEL].map(|data| {
            let image = document.add_image(ImageData::new(ImageFormat::Png, data.to_vec()));
            let object = InlineObject::new(
                ObjectContent::Picture(Picture::new(image)),
                Size::new(Pt(10.0), Pt(10.0)),
            );
            let props = ParagraphProps::default().with_page_break_before(!blocks.is_empty());
            let inlines = [
                Inline::Field(Field::new(FieldKind::NumPages, style)),
                Inline::Object(object),
            ];
            let paragraph = Paragraph::new(style)
                .with_props(props)
                .with_inlines(inlines);
            blocks.push(paragraph.into());
            image
        });
        document.add_section(Section::new(PageSetup::new(PageSize::A4)).with_blocks(blocks));
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let images = RefCell::new(allowing(3000));
        let read = IMAGES_READ.with(std::cell::Cell::get);
        let mut passes = 0;
        let painted = pages::paginate_into(
            &document,
            &mut Fonts::new(&book),
            &mut Shaper::new(),
            DEFAULT_MAX_PAGES,
            || {
                passes += 1;
                PdfPages::new(&document, &images, pdf::Compression::None)
            },
        )
        .expect("the pages");
        assert_eq!((passes, painted.pdf.page_count()), (2, 4));
        assert_eq!(IMAGES_READ.with(std::cell::Cell::get) - read, 4);
        // The last pass, whose painting is reported, says what the first found.
        let notes: Vec<&str> = painted.notes.entries.iter().map(|(.., m)| &**m).collect();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("is too large"), "{notes:?}");
        let mut images = images.take();
        let drawn = ids.map(|id| images.whole(id, || panic!("read again")).is_ok());
        assert_eq!(drawn, [true, false, false, true]);
    }

    #[test]
    fn images_are_flipped_and_left_out_off_the_page_or_past_what_a_pdf_holds() {
        let mut document = Document::default();
        let png = document.add_image(crate::ir::ImageData::new(ImageFormat::Png, PIXEL.to_vec()));
        let items = [
            // The image, 140 to 180 pt up.
            DisplayItem::Image(picture(png, 10.0, 20.0, 30.0, 40.0)),
            // Wholly off the page: nothing.
            DisplayItem::Image(picture(png, 500.0, 500.0, 10.0, 10.0)),
            // Larger than a PDF holds: a grey box of its part on the page.
            DisplayItem::Image(picture(png, 10.0, 20.0, 40_000.0, 40_000.0)),
            // Wider than a PDF holds, though its corners are within it.
            DisplayItem::Image(picture(png, -16_500.0, 20.0, 33_000.0, 40.0)),
            // Narrower than the least a PDF draws: nothing.
            DisplayItem::Image(picture(png, 10.0, 20.0, 0.005, 10.0)),
        ];
        let (drawn, report) = painted(&document, crate::testing::minimal(), &items);
        assert_eq!(
            image_boxes(&drawn),
            [(Pt(10.0), Pt(140.0), Pt(30.0), Pt(40.0))]
        );
        assert_eq!(
            fills(&drawn),
            [
                (
                    pdf::GraphicsPath::rect(Pt(10.0), Pt(0.0), Pt(90.0), Pt(180.0)),
                    PLACEHOLDER
                ),
                (
                    pdf::GraphicsPath::rect(Pt(0.0), Pt(140.0), Pt(100.0), Pt(40.0)),
                    PLACEHOLDER
                ),
            ]
        );
        let all = messages(&report);
        assert!(
            all.iter().any(|m| m.contains("more than a PDF holds")),
            "{all:?}"
        );
    }

    #[test]
    fn glyph_runs_keep_their_look_text_and_places() {
        let mut item = run(10.0, 50.0, &[(0.0, 0.0), (5.0, 3.0)]);
        item.color = Color::rgb(200, 0, 0);
        item.h_scale = 0.5;
        item.synthetic_bold = true;
        item.synthetic_italic = true;
        if let Some(mark) = item.clusters.get_mut(1) {
            mark.text = "\u{301}".to_owned();
        }
        let (drawn, _) = painted(
            &Document::default(),
            crate::testing::minimal(),
            &[DisplayItem::Glyphs(item)],
        );
        let [Drawn::Glyphs(glyphs)] = drawn.as_slice() else {
            panic!("one run");
        };
        // 50 pt down is 150 pt up.
        assert_eq!((glyphs.x(), glyphs.y()), (Pt(10.0), Pt(150.0)));
        assert_eq!(glyphs.color(), Color::rgb(200, 0, 0));
        assert_eq!(glyphs.horizontal_scale(), 0.5);
        assert_eq!(glyphs.stroke(), Some(Pt(10.0 * SYNTHETIC_BOLD_STROKE)));
        assert_eq!(glyphs.skew(), SYNTHETIC_ITALIC_SKEW);
        let clusters: Vec<(String, Vec<pdf::PlacedGlyph>)> = glyphs
            .clusters()
            .map(|(text, placed)| (text.to_owned(), placed.to_vec()))
            .collect();
        let glyph = officewright_font::GlyphId::new(1);
        assert_eq!(
            clusters,
            [
                (
                    "A".to_owned(),
                    vec![pdf::PlacedGlyph::new(glyph, Pt(0.0), Pt(0.0))]
                ),
                (
                    "\u{301}".to_owned(),
                    vec![pdf::PlacedGlyph::new(glyph, Pt(5.0), Pt(3.0))]
                ),
            ]
        );
    }

    #[test]
    fn glyphs_off_the_page_are_left_out() {
        // One cluster of dots every 3 pt from 300 pt left of the page to 90 pt into it.
        let mut leader = run(0.0, 70.0, &[]);
        leader.clusters = vec![Cluster {
            text: "\t".to_owned(),
            glyphs: (0..=130)
                .map(|n| DrawnGlyph {
                    glyph: officewright_font::GlyphId::new(1),
                    x: Pt(-300.0 + 3.0 * f64::from(n)),
                    y: Pt(0.0),
                })
                .collect(),
        }];
        let items = [
            // The second cluster is far past the right edge.
            DisplayItem::Glyphs(run(10.0, 50.0, &[(0.0, 0.0), (40_000.0, 0.0)])),
            // The run starts far left, its second cluster on the page: it starts there.
            DisplayItem::Glyphs(run(-40_000.0, 60.0, &[(0.0, 0.0), (40_010.0, 0.0)])),
            // Far below the page: nothing.
            DisplayItem::Glyphs(run(10.0, 1_000.0, &[(0.0, 0.0)])),
            // Just past the right edge, within the reach of four times the size: kept.
            DisplayItem::Glyphs(run(95.0, 80.0, &[(0.0, 0.0), (8.0, 0.0)])),
            // The dots within the reach of the page: from 39 pt left of it.
            DisplayItem::Glyphs(leader),
        ];
        let (drawn, _) = painted(&Document::default(), crate::testing::minimal(), &items);
        let runs: Vec<(Pt, Pt, Vec<Pt>)> = drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Glyphs(run) => Some((
                    run.x(),
                    run.y(),
                    run.glyphs().iter().map(|glyph| glyph.x()).collect(),
                )),
                _ => None,
            })
            .collect();
        let dots: Vec<Pt> = (0..44).map(|n| Pt(3.0 * f64::from(n))).collect();
        assert_eq!(
            runs,
            [
                (Pt(10.0), Pt(150.0), vec![Pt(0.0)]),
                (Pt(10.0), Pt(140.0), vec![Pt(0.0)]),
                (Pt(95.0), Pt(120.0), vec![Pt(0.0), Pt(8.0)]),
                (Pt(-39.0), Pt(130.0), dots),
            ]
        );
    }

    #[test]
    fn a_leader_is_written_with_the_spaces_beside_it() {
        // Dots in cells 8 pt wide from the page's edge, in a tab from 12 to 40: from 16 to
        // 40, a space before them at 12 and none after.
        let leader = DisplayItem::Leader(crate::display::LeaderItem {
            run: run(12.0, 50.0, &[]),
            width: Pt(28.0),
            character: '.',
            glyph: GlyphId::new(2),
            space: Some(GlyphId::new(1)),
            pitch: 8.0,
        });
        let (drawn, _) = painted(&Document::default(), crate::testing::minimal(), &[leader]);
        let starts: Vec<Pt> = drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Glyphs(run) => Some(run.x()),
                _ => None,
            })
            .collect();
        assert_eq!(starts, [Pt(12.0), Pt(16.0)]);
    }

    #[test]
    fn glyphs_scaled_wider_reach_farther_across() {
        // Issue #215: at 600 %, a glyph of 10 pt reaches 240 pt across, not 40 pt, but
        // still 40 pt up and down; at most as far as a PDF holds positions.
        let scaled = |x: f64, y: f64, size: f64| GlyphItem {
            h_scale: 6.0,
            size: Pt(size),
            ..run(x, y, &[(0.0, 0.0)])
        };
        let items = [
            DisplayItem::Glyphs(scaled(-100.0, 50.0, 10.0)),
            DisplayItem::Glyphs(scaled(-239.0, 60.0, 10.0)),
            DisplayItem::Glyphs(scaled(-241.0, 70.0, 10.0)),
            DisplayItem::Glyphs(scaled(10.0, -39.0, 10.0)),
            DisplayItem::Glyphs(scaled(10.0, -41.0, 10.0)),
            // Right of the page the same, 240 pt; below it, 40 pt.
            DisplayItem::Glyphs(scaled(339.0, 110.0, 10.0)),
            DisplayItem::Glyphs(scaled(341.0, 120.0, 10.0)),
            DisplayItem::Glyphs(scaled(10.0, 239.0, 10.0)),
            DisplayItem::Glyphs(scaled(10.0, 241.0, 10.0)),
            // 6 × 4 × 1638 pt across, cut to 32767 pt from the page's corner.
            DisplayItem::Glyphs(scaled(-32_660.0, 80.0, 1638.0)),
            DisplayItem::Glyphs(scaled(-32_680.0, 90.0, 1638.0)),
            // Condensed: as far as at 100 %, not half as far.
            DisplayItem::Glyphs(GlyphItem {
                h_scale: 0.5,
                ..run(-30.0, 100.0, &[(0.0, 0.0)])
            }),
        ];
        let (drawn, _) = painted(&Document::default(), crate::testing::minimal(), &items);
        let starts: Vec<(Pt, Pt)> = drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Glyphs(run) => Some((run.x(), run.y())),
                _ => None,
            })
            .collect();
        assert_eq!(
            starts,
            [
                (Pt(-100.0), Pt(150.0)),
                (Pt(-239.0), Pt(140.0)),
                (Pt(10.0), Pt(239.0)),
                (Pt(339.0), Pt(90.0)),
                (Pt(10.0), Pt(-39.0)),
                (Pt(-32_660.0), Pt(120.0)),
                (Pt(-30.0), Pt(100.0)),
            ]
        );
    }

    /// What `items` draw on a page 100 by 200 pt, and whether officewright-pdf takes it.
    fn painted_into_pdf(items: &[DisplayItem]) -> (Vec<Drawn>, Result<()>) {
        let document = Document::default();
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut fonts = Fonts::new(&book);
        let mut painter = Painter {
            document: &document,
            fonts: &mut fonts,
            pdf_fonts: HashMap::new(),
            images: Images::default(),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        let drawn = painter.drawn(Pt(100.0), Pt(200.0), items);
        (drawn, painter.paint(Pt(100.0), Pt(200.0), items))
    }

    #[test]
    fn a_pdf_takes_every_turned_picture_the_painter_draws() {
        // At and around the limits of what a PDF holds, turned and mirrored, whole and
        // cropped: an error of officewright-pdf would leave the document without its PDF.
        let mut document = Document::default();
        let png = document.add_image(crate::ir::ImageData::new(ImageFormat::Png, PIXEL.to_vec()));
        let file = images::tests::jpeg();
        let jpeg = document.add_image(crate::ir::ImageData::new(ImageFormat::Jpeg, file));
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let sides = [
            0.01,
            0.01 + 1e-9,
            0.02,
            50.0,
            PDF_LIMIT - 1e-9,
            PDF_LIMIT,
            40_000.0,
        ];
        let places = [-PDF_LIMIT, -16_383.5, -0.005, 0.0, 99.99];
        let turns = [
            1e-7,
            30.0,
            32.0,
            45.0,
            90.0,
            180.0,
            270.0,
            359.999_999,
            -1e300,
        ];
        let crops = [
            None,
            Some(Crop::default().with_left(0.5)),
            Some(Crop::default().with_top(0.999_9)),
            Some(Crop::default().with_right(-3.0)),
        ];
        let mut drawn = 0;
        for (image, crop) in [png, jpeg].into_iter().flat_map(|i| crops.map(|c| (i, c))) {
            let mut items = Vec::new();
            for (width, height) in sides.iter().flat_map(|w| sides.map(|h| (*w, h))) {
                for (x, y) in places.iter().flat_map(|x| places.map(|y| (*x, y))) {
                    items.extend(turns.map(|rotation| {
                        DisplayItem::Image(ImageItem {
                            crop,
                            rotation,
                            flip_horizontal: rotation == 30.0,
                            ..picture(image, x, y, width, height)
                        })
                    }));
                }
            }
            let mut fonts = Fonts::new(&book);
            let mut painter = Painter {
                document: &document,
                fonts: &mut fonts,
                pdf_fonts: HashMap::new(),
                images: Images::default(),
                pdf: pdf::Document::new(),
                notes: Notes::default(),
                links: Links::default(),
            };
            let page = painter.drawn(Pt(100.0), Pt(200.0), &items);
            drawn += page
                .iter()
                .filter(|item| matches!(item, Drawn::Turned(..)))
                .count();
            painter
                .paint(Pt(100.0), Pt(200.0), &items)
                .unwrap_or_else(|err| panic!("{crop:?}: {err}"));
        }
        assert!(drawn > 1000, "{drawn} turned pictures");
    }

    /// The start of a glyph run and the offsets of its glyphs.
    type RunPlaces = ((Pt, Pt), Vec<(Pt, Pt)>);

    /// The start and the glyphs' offsets of every glyph run of `drawn`.
    fn runs_of(drawn: &[Drawn]) -> Vec<RunPlaces> {
        drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Glyphs(run) => Some((
                    (run.x(), run.y()),
                    run.glyphs()
                        .iter()
                        .map(|glyph| (glyph.x(), glyph.y()))
                        .collect(),
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_run_wider_than_a_pdf_holds_is_drawn_as_several() {
        // Review of #270: glyphs of 1,638 pt at 600 % reach 32,667 pt across, so the
        // glyphs of one run that reach the page can be farther apart than a PDF holds
        // from a run's start: 20 of them 2,222 pt apart from 1,510 pt left of the page.
        // The 16 that reach the page are drawn, in a second run from the one that would
        // be more than 32,767 pt from the first.
        let offsets: Vec<(f64, f64)> = (0..20).map(|n| (2222.0 * f64::from(n), 0.0)).collect();
        let item = GlyphItem {
            size: Pt(1638.0),
            h_scale: 6.0,
            ..run(-1510.0, 100.0, &offsets)
        };
        let (drawn, painted) = painted_into_pdf(&[DisplayItem::Glyphs(item)]);
        assert!(painted.is_ok(), "{painted:?}");
        let runs = runs_of(&drawn);
        let starts: Vec<(Pt, Pt)> = runs.iter().map(|(start, _)| *start).collect();
        assert_eq!(
            starts,
            [
                (Pt(-1510.0), Pt(100.0)),
                (Pt(-1510.0 + 2222.0 * 15.0), Pt(100.0))
            ]
        );
        let counts: Vec<usize> = runs.iter().map(|(_, glyphs)| glyphs.len()).collect();
        assert_eq!(counts, [15, 1]);
    }

    #[test]
    fn a_slanted_run_starts_again_where_its_offsets_would_leave_a_pdf() {
        // Review of #270: synthetic italic slants about the run's start, so a glyph
        // raised 1,500 pt starts the run 500 pt farther right than the glyph after it
        // would be placed from it; that glyph, 700 pt on, would then be 33,200 pt from the
        // page's corner. It starts a run of its own.
        let item = GlyphItem {
            size: Pt(1638.0),
            h_scale: 6.0,
            synthetic_italic: true,
            ..run(32_000.0, 50.0, &[(0.0, 1500.0), (700.0, 0.0)])
        };
        let (drawn, painted) = painted_into_pdf(&[DisplayItem::Glyphs(item)]);
        assert!(painted.is_ok(), "{painted:?}");
        assert_eq!(
            runs_of(&drawn),
            [
                ((Pt(32_500.0), Pt(1650.0)), vec![(Pt(0.0), Pt(0.0))]),
                ((Pt(32_700.0), Pt(150.0)), vec![(Pt(0.0), Pt(0.0))]),
            ]
        );
        // Every run is slanted, and scaled, as the item is.
        for item in &drawn {
            if let Drawn::Glyphs(run) = item {
                assert_eq!(
                    (run.skew(), run.horizontal_scale()),
                    (SYNTHETIC_ITALIC_SKEW, 6.0)
                );
            }
        }
    }

    /// A glyph of the test font at (`x`, `y`) from its run's origin.
    fn glyph(x: f64, y: f64) -> DrawnGlyph {
        DrawnGlyph {
            glyph: officewright_font::GlyphId::new(1),
            x: Pt(x),
            y: Pt(y),
        }
    }

    #[test]
    fn a_cluster_goes_whole_into_a_run_that_holds_all_of_it() {
        // Review of #270: a cluster whose first glyph the run made so far holds, but not
        // its second, starts a run of its own rather than losing the second and its text.
        let item = GlyphItem {
            size: Pt(1638.0),
            h_scale: 6.0,
            clusters: vec![
                Cluster {
                    text: "A".to_owned(),
                    glyphs: vec![glyph(-32_667.0, 0.0)],
                },
                Cluster {
                    text: "e\u{301}".to_owned(),
                    glyphs: vec![glyph(50.0, 0.0), glyph(150.0, 0.0)],
                },
            ],
            ..run(0.0, 100.0, &[])
        };
        let (drawn, painted) = painted_into_pdf(&[DisplayItem::Glyphs(item)]);
        assert!(painted.is_ok(), "{painted:?}");
        let clusters: Vec<Vec<(String, usize)>> = drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Glyphs(run) => Some(
                    run.clusters()
                        .map(|(text, glyphs)| (text.to_owned(), glyphs.len()))
                        .collect(),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(
            clusters,
            [vec![("A".to_owned(), 1)], vec![("e\u{301}".to_owned(), 2)]]
        );
    }

    #[test]
    fn a_cluster_wider_than_a_pdf_holds_keeps_what_its_run_holds() {
        // One cluster whose two glyphs both reach the page but are 65,300 pt apart: no
        // run holds both, so the first is drawn, without the cluster's text, and the PDF
        // is made.
        let item = GlyphItem {
            size: Pt(1638.0),
            h_scale: 6.0,
            clusters: vec![Cluster {
                text: "AB".to_owned(),
                glyphs: vec![glyph(-32_600.0, 0.0), glyph(32_700.0, 0.0)],
            }],
            ..run(0.0, 100.0, &[])
        };
        let (drawn, painted) = painted_into_pdf(&[DisplayItem::Glyphs(item)]);
        assert!(painted.is_ok(), "{painted:?}");
        assert_eq!(
            runs_of(&drawn),
            [((Pt(-32_600.0), Pt(100.0)), vec![(Pt(0.0), Pt(0.0))])]
        );
        let Some(Drawn::Glyphs(run)) = drawn.first() else {
            panic!("a glyph run");
        };
        let texts: Vec<&str> = run.clusters().map(|(text, _)| text).collect();
        assert_eq!(texts, [""]);
    }

    #[test]
    fn a_glyph_raised_onto_the_page_starts_its_run() {
        // On a line 40,000 pt down, raised 39,850 pt by its offset: 50 pt up the page,
        // where its run starts, with no offset left.
        let (drawn, _) = painted(
            &Document::default(),
            crate::testing::minimal(),
            &[DisplayItem::Glyphs(run(10.0, 40_000.0, &[(0.0, 39_850.0)]))],
        );
        let [Drawn::Glyphs(raised)] = drawn.as_slice() else {
            panic!("one run");
        };
        assert_eq!((raised.x(), raised.y()), (Pt(10.0), Pt(50.0)));
        let offsets: Vec<(Pt, Pt)> = raised
            .glyphs()
            .iter()
            .map(|glyph| (glyph.x(), glyph.y()))
            .collect();
        assert_eq!(offsets, [(Pt(0.0), Pt(0.0))]);
    }

    #[test]
    fn synthetic_italic_slants_about_the_baseline_wherever_the_run_starts() {
        // A glyph raised 6 pt, then one on the baseline 10 pt on: slanted by a third
        // about the baseline, they are drawn from 12 and 20 pt. The run starts where the
        // first is drawn, and the offsets are taken from it before the slant.
        let mut item = run(10.0, 50.0, &[(0.0, 6.0), (10.0, 0.0)]);
        item.synthetic_italic = true;
        let (drawn, _) = painted(
            &Document::default(),
            crate::testing::minimal(),
            &[DisplayItem::Glyphs(item)],
        );
        let [Drawn::Glyphs(slanted)] = drawn.as_slice() else {
            panic!("one run");
        };
        assert_eq!((slanted.x(), slanted.y()), (Pt(12.0), Pt(156.0)));
        let drawn_at: Vec<(f64, f64)> = slanted
            .glyphs()
            .iter()
            .map(|glyph| {
                let (dx, dy) = (glyph.x().0, glyph.y().0);
                (slanted.x().0 + dx + slanted.skew() * dy, slanted.y().0 + dy)
            })
            .collect();
        assert_eq!(drawn_at, [(12.0, 156.0), (20.0, 150.0)]);
        // From a line 300 pt below the page, raised 400 pt: on the page upright, but
        // slanted 133 pt right, past the page's reach of 40 pt, so nothing is drawn.
        let mut far = run(10.0, 500.0, &[(0.0, 400.0)]);
        far.synthetic_italic = true;
        let (drawn, _) = painted(
            &Document::default(),
            crate::testing::minimal(),
            &[DisplayItem::Glyphs(far)],
        );
        assert!(drawn.is_empty());
    }

    #[test]
    fn a_cluster_cut_to_several_glyphs_keeps_its_text() {
        // "EFG" of a glyph left of the page's reach and two on it.
        let mut item = run(10.0, 50.0, &[]);
        let glyph = |x: f64| DrawnGlyph {
            glyph: officewright_font::GlyphId::new(1),
            x: Pt(x),
            y: Pt(0.0),
        };
        item.clusters = vec![Cluster {
            text: "EFG".to_owned(),
            glyphs: vec![glyph(-200.0), glyph(30.0), glyph(40.0)],
        }];
        let (drawn, _) = painted(
            &Document::default(),
            crate::testing::minimal(),
            &[DisplayItem::Glyphs(item)],
        );
        let [Drawn::Glyphs(cut)] = drawn.as_slice() else {
            panic!("one run");
        };
        let texts: Vec<(String, usize)> = cut
            .clusters()
            .map(|(text, glyphs)| (text.to_owned(), glyphs.len()))
            .collect();
        assert_eq!(texts, [("EFG".to_owned(), 2)]);
    }

    #[test]
    fn a_cluster_cut_down_to_one_glyph_stands_for_no_text() {
        // "AB" of a glyph left of the page's reach and one on it; then "CD" whole.
        let mut item = run(10.0, 50.0, &[]);
        let glyph = |x: f64| DrawnGlyph {
            glyph: officewright_font::GlyphId::new(1),
            x: Pt(x),
            y: Pt(0.0),
        };
        item.clusters = vec![
            Cluster {
                text: "AB".to_owned(),
                glyphs: vec![glyph(-200.0), glyph(0.0)],
            },
            Cluster {
                text: "CD".to_owned(),
                glyphs: vec![glyph(10.0), glyph(20.0)],
            },
        ];
        let (drawn, _) = painted(
            &Document::default(),
            crate::testing::minimal(),
            &[DisplayItem::Glyphs(item)],
        );
        let [Drawn::Glyphs(cut)] = drawn.as_slice() else {
            panic!("one run");
        };
        let texts: Vec<(String, usize)> = cut
            .clusters()
            .map(|(text, glyphs)| (text.to_owned(), glyphs.len()))
            .collect();
        assert_eq!(texts, [(String::new(), 1), ("CD".to_owned(), 2)]);
    }

    #[test]
    fn lines_are_cut_to_the_page_and_a_margin() {
        let level = LineItem {
            from: Point {
                x: Pt(-40_000.0),
                y: Pt(50.0),
            },
            to: Point {
                x: Pt(500.0),
                y: Pt(50.0),
            },
            width: Pt(0.5),
            style: LineStyle::Solid,
            color: Color::BLACK,
            of_text: false,
        };
        let off = LineItem {
            from: Point {
                x: Pt(10.0),
                y: Pt(-500.0),
            },
            to: Point {
                x: Pt(20.0),
                y: Pt(-400.0),
            },
            ..level
        };
        // Level, along the page but far above it.
        let above = LineItem {
            from: Point {
                x: Pt(0.0),
                y: Pt(-500.0),
            },
            to: Point {
                x: Pt(50.0),
                y: Pt(-500.0),
            },
            ..level
        };
        // Thicker than any dash pattern of it could be drawn, in the longest pattern of
        // all, a shape's long dash of eight widths: as thick as allowed.
        let thick = LineItem {
            width: Pt(10_000.0),
            style: LineStyle::Shape(crate::ir::LineDash::LongDash),
            ..level
        };
        let (drawn, report) = painted(
            &Document::default(),
            crate::testing::minimal(),
            &[
                DisplayItem::Line(level),
                DisplayItem::Line(off),
                DisplayItem::Line(above),
                DisplayItem::Line(thick),
            ],
        );
        // A margin of four widths and a point: 3 pt either side, at 150 pt up.
        let mut expected = pdf::GraphicsPath::new(Pt(-3.0), Pt(150.0));
        expected.line_to(Pt(103.0), Pt(150.0));
        let strokes: Vec<(&pdf::GraphicsPath, &pdf::Stroke)> = drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Stroke(path, stroke) => Some((path, stroke)),
                _ => None,
            })
            .collect();
        let [(path, _), (thick_path, thick_stroke)] = strokes.as_slice() else {
            panic!("two lines: {}", strokes.len());
        };
        assert_eq!(*path, &expected);
        // Thinned before it is cut: its margin is four of its thinned widths and a point,
        // 16,384.5 pt, which keeps it within what a PDF holds; cut first, it would keep
        // its start 40,000 pt left of the page.
        let thinned = LineItem {
            width: Pt(MAX_LINE_WIDTH),
            ..thick
        };
        let page = Area {
            width: 100.0,
            height: 200.0,
        };
        let (cut, length) = on_page(&thinned, page).expect("on the page");
        assert!((cut.from.x.0 + 16_384.5).abs() < 1e-6, "{:?}", cut.from);
        assert!((length - (40_000.0 - 16_384.5)).abs() < 1e-6, "{length}");
        let (cut_path, _) = line_path(&cut, length, |y| Pt(200.0 - y.0));
        assert_eq!(*thick_path, &cut_path);
        assert_eq!(thick_stroke.width(), Pt(MAX_LINE_WIDTH));
        assert!(
            thick_stroke
                .dash()
                .iter()
                .all(|length| length.0 <= PDF_LIMIT)
        );
        assert!(
            messages(&report).iter().any(|m| m.contains("thicker")),
            "{report:?}"
        );
    }

    #[test]
    fn an_enlarged_page_keeps_its_content_at_its_top_left_corner() {
        // A page 2 pt square, made 3 pt: a rectangle 1 pt square at its top left corner
        // is drawn from 2 pt up, not 1.
        let book = crate::testing::book(vec![crate::testing::minimal()]);
        let mut fonts = Fonts::new(&book);
        let document = Document::default();
        let mut painter = Painter {
            document: &document,
            fonts: &mut fonts,
            pdf_fonts: HashMap::new(),
            images: Images::default(),
            pdf: pdf::Document::new(),
            notes: Notes::default(),
            links: Links::default(),
        };
        painter.pdf.set_compression(pdf::Compression::None);
        let page = Page {
            section: 0,
            width: Pt(2.0),
            height: Pt(2.0),
            number: 1,
            body: pages::Body {
                left: Pt(0.0),
                top: Pt(0.0),
                width: Pt(2.0),
                bottom: Pt(2.0),
            },
            areas: Vec::new(),
            fragments: Vec::new(),
            frame_items: 0,
            floats: Vec::new(),
            exclusions: Vec::new(),
            tables: Vec::new(),
            frame_tables: Vec::new(),
            items: vec![DisplayItem::Rect {
                at: Point {
                    x: Pt(0.0),
                    y: Pt(0.0),
                },
                width: Pt(1.0),
                height: Pt(1.0),
                color: Color::BLACK,
            }],
            blank: false,
            column_broken: false,
            footer_top: Pt(2.0),
            under_separator: None,
            notice_bottom: None,
        };
        painter.page(&page).expect("the page");
        let pdf = String::from_utf8_lossy(&painter.pdf.to_bytes().expect("the PDF")).into_owned();
        assert!(pdf.contains("0 2 1 1 re"), "{pdf}");
    }

    #[test]
    fn what_a_font_s_license_restricts_is_reported() {
        // `fsType` of the `OS/2` table: preview and print, editable, no subsetting, and
        // restricted, which forbids embedding.
        for (bits, expected) in [
            (0x0004_u16, "viewing and printing"),
            (0x0008, "editing"),
            (0x0100, "whole font"),
            (0x0002, "not drawn"),
        ] {
            let font =
                crate::testing::patched(crate::testing::minimal(), b"OS/2", 8, &bits.to_be_bytes());
            let (drawn, report) = painted(
                &Document::default(),
                font,
                &[DisplayItem::Glyphs(run(10.0, 50.0, &[(0.0, 0.0)]))],
            );
            assert!(
                report
                    .entries()
                    .iter()
                    .any(|entry| entry.kind() == ReportKind::FontEmbedding
                        && entry.message().contains(expected)),
                "{bits:#06x}: {report:?}"
            );
            assert_eq!(drawn.len(), usize::from(bits != 0x0002), "{bits:#06x}");
        }
    }

    #[test]
    fn the_report_of_a_font_it_cannot_embed_says_why() {
        // Issue #258: the reason is in the error's causes.
        let font = crate::testing::with_name_copies(crate::testing::minimal(), 32);
        let (drawn, report) = painted(
            &Document::default(),
            font,
            &[DisplayItem::Glyphs(run(10.0, 50.0, &[(0.0, 0.0)]))],
        );
        assert!(drawn.is_empty());
        let messages: Vec<&str> = report
            .entries()
            .iter()
            .filter(|entry| entry.kind() == ReportKind::FontEmbedding)
            .map(|entry| entry.message())
            .collect();
        assert_eq!(
            messages,
            [
                "the text in Test is not drawn: cannot use the font data: font face 0: table \
              'name' is past a limit of the library: the name records to keep point at \
              1048584 bytes of strings, more than the 1048576 read before subsetting"
            ]
        );
    }

    #[test]
    fn a_font_it_cannot_embed_is_not_reported_when_none_of_its_glyphs_reaches_the_page() {
        let font = crate::testing::with_name_copies(crate::testing::minimal(), 32);
        let (drawn, report) = painted(
            &Document::default(),
            font,
            // Far below the page.
            &[DisplayItem::Glyphs(run(10.0, 1_000.0, &[(0.0, 0.0)]))],
        );
        assert!(drawn.is_empty());
        assert!(
            report
                .entries()
                .iter()
                .all(|entry| entry.kind() != ReportKind::FontEmbedding),
            "{:?}",
            report.entries()
        );
    }

    #[test]
    fn options_show_the_lengths_of_fonts_in_memory() {
        let options = RenderOptions::new().with_font_data(vec![7_u8, 8, 9]);
        let shown = format!("{options:?}");
        assert!(shown.contains("font_data_lengths: [3]"), "{shown}");
        assert!(!shown.contains("7, 8, 9"), "{shown}");
    }

    #[test]
    fn a_pdf_error_says_what_failed_through_its_source() {
        let refused = || match pdf::Document::new().add_page(PageSize::new(Pt(1.0), Pt(1.0))) {
            Err(err) => err,
            Ok(_) => panic!("a page of 1 pt is refused"),
        };
        let message = refused().to_string();
        let error = Error::from(refused());
        assert_eq!(error.to_string(), "the PDF could not be made");
        assert_eq!(
            std::error::Error::source(&error).map(ToString::to_string),
            Some(message.clone())
        );
        // As `officewright-pdf`'s own error converts: the same kind and message.
        let converted = officewright_core::Error::from(error);
        let direct = officewright_core::Error::from(refused());
        assert_eq!(
            std::mem::discriminant(&converted),
            std::mem::discriminant(&direct)
        );
        assert_eq!(converted.to_string(), direct.to_string());
    }

    #[test]
    fn dashes_are_patterns_of_the_stroke_and_waves_one_path() {
        let dashes = |style| {
            let (_, stroke) = line_path(&line(style, (10.0, 20.0), (60.0, 20.0)), 0.0, flip);
            stroke
                .dash()
                .iter()
                .map(|length| length.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(dashes(LineStyle::Solid), Vec::<f64>::new());
        assert_eq!(dashes(LineStyle::Dotted), [0.5, 0.5]);
        assert_eq!(dashes(LineStyle::Dashed), [2.0, 1.0]);
        assert_eq!(dashes(LineStyle::DotDash), [2.0, 1.0, 0.5, 1.0]);
        assert_eq!(
            dashes(LineStyle::DotDotDash),
            [2.0, 1.0, 0.5, 1.0, 0.5, 1.0]
        );
        // A shape's line takes the preset's lengths in widths of the line (0.5 pt here).
        assert_eq!(dashes(LineStyle::Shape(LineDash::Dash)), [2.0, 1.5]);
        assert_eq!(
            dashes(LineStyle::Shape(LineDash::SystemDashDot)),
            [1.5, 0.5, 0.5, 0.5]
        );
        assert_eq!(dashes(LineStyle::Shape(LineDash::Solid)), Vec::<f64>::new());
        // A wave of 50 pt in half-waves of 1 pt: one path, no dashes.
        let (wave, stroke) = line_path(
            &line(LineStyle::Wave, (10.0, 20.0), (60.0, 20.0)),
            0.0,
            flip,
        );
        assert!(stroke.dash().is_empty());
        assert_ne!(
            wave,
            line_path(
                &line(LineStyle::Solid, (10.0, 20.0), (60.0, 20.0)),
                0.0,
                flip
            )
            .0
        );
    }

    #[test]
    fn lines_are_flipped_and_waves_past_the_bound_drawn_straight() {
        // From the top 20 pt down to 80 pt up from the bottom of a page 100 pt high.
        let (path, _) = line_path(
            &line(LineStyle::Solid, (10.0, 20.0), (60.0, 30.0)),
            0.0,
            flip,
        );
        let mut expected = pdf::GraphicsPath::new(Pt(10.0), Pt(80.0));
        expected.line_to(Pt(60.0), Pt(70.0));
        assert_eq!(path, expected);
        // A wave of one half-wave past the bound (of 1 pt each, at a width of 0.5 pt): a
        // straight line; at the bound, a wave. An underline's wave has half-waves of
        // 1.2 pt.
        let straight_at = |style: LineStyle, length: f64| {
            let (path, _) = line_path(&line(style, (0.0, 20.0), (length, 20.0)), 0.0, flip);
            let mut straight = pdf::GraphicsPath::new(Pt(0.0), Pt(80.0));
            straight.line_to(Pt(length), Pt(80.0));
            path == straight
        };
        assert!(straight_at(LineStyle::Wave, MAX_HALF_WAVES + 1.0));
        assert!(!straight_at(LineStyle::Wave, MAX_HALF_WAVES));
        let wavy = LineStyle::Wavy(Pt(0.36));
        assert!(straight_at(wavy, (MAX_HALF_WAVES + 1.0) * 1.2));
        assert!(!straight_at(wavy, MAX_HALF_WAVES * 1.2));
    }

    /// The points of `path` in order, the control points of its curves among them, from
    /// its debug form.
    fn points(path: &pdf::GraphicsPath) -> Vec<(f64, f64)> {
        let text = format!("{path:?}");
        let numbers: Vec<f64> = text
            .split("Pt(")
            .skip(1)
            .filter_map(|part| part.split(')').next()?.parse().ok())
            .collect();
        numbers
            .chunks(2)
            .map(|pair| (pair[0], pair.get(1).copied().unwrap_or(f64::NAN)))
            .collect()
    }

    #[test]
    fn an_underline_s_dashes_are_as_long_as_word_s_whatever_its_width() {
        // Issue #309: Word's references of `E-underline.docx` (11 pt) and
        // `E-underline-24.docx` (24 pt) draw each pattern with the same lengths at both
        // sizes and for the heavy kinds, from the run's left edge.
        let cases: [(UnderlineDashes, &[f64]); 5] = [
            (UnderlineDashes::Dotted, &[1.44, 1.44]),
            (UnderlineDashes::Dash, &[3.96, 1.92]),
            (UnderlineDashes::DashLong, &[7.92, 3.96]),
            (UnderlineDashes::DotDash, &[3.0, 0.96, 0.96, 0.96]),
            (
                UnderlineDashes::DotDotDash,
                &[2.16, 0.72, 0.72, 0.72, 0.72, 0.72],
            ),
        ];
        for (pattern, lengths) in cases {
            // 0.72 pt, Calibri's single underline at 11 pt; 1.56 pt at 24 pt; 3 pt heavy.
            for width in [0.72, 1.56, 3.0] {
                let underline = LineItem {
                    width: Pt(width),
                    ..line(LineStyle::Dashes(pattern), (10.0, 20.0), (60.0, 20.0))
                };
                let (path, stroke) = line_path(&underline, 0.0, flip);
                let drawn: Vec<f64> = stroke.dash().iter().map(|length| length.0).collect();
                assert_eq!(drawn, lengths, "{pattern:?} at {width}");
                // From the line's start: no phase, and the path starts there.
                assert_eq!(stroke.dash_phase(), Pt(0.0), "{pattern:?}");
                assert_eq!(points(&path), [(10.0, 80.0), (60.0, 80.0)]);
            }
        }
    }

    #[test]
    fn an_underline_cut_at_the_page_s_edge_keeps_its_dashes_where_they_were() {
        // A dotted underline 0.72 pt thick from 50 pt left of the page: cut to the margin
        // of four widths and a point, 3.88 pt, 46.12 pt of it are gone, sixteen periods of
        // 2.88 pt and 0.04 pt, so the pattern goes on 0.04 pt into a dot.
        let underline = LineItem {
            width: Pt(0.72),
            ..line(
                LineStyle::Dashes(UnderlineDashes::Dotted),
                (-50.0, 50.0),
                (50.0, 50.0),
            )
        };
        let (drawn, _) = painted(
            &Document::default(),
            crate::testing::minimal(),
            &[DisplayItem::Line(underline)],
        );
        let strokes: Vec<(&pdf::GraphicsPath, &pdf::Stroke)> = drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Stroke(path, stroke) => Some((path, stroke)),
                _ => None,
            })
            .collect();
        let [(path, stroke)] = strokes.as_slice() else {
            panic!("one line: {}", strokes.len());
        };
        let start = points(path).first().map_or(f64::NAN, |point| point.0);
        assert!((start + 3.88).abs() < 1e-9, "{start}");
        assert!(
            (stroke.dash_phase().0 - 0.04).abs() < 1e-9,
            "{:?}",
            stroke.dash_phase()
        );
    }

    #[test]
    fn an_underline_s_wave_has_word_s_period_in_step_with_the_page() {
        // Issue #309: Word's wave has a period of 2.4 pt whatever the size, and its phase
        // follows the page's x, not the start of each run, with a crest at the page's
        // left edge (review of #769). Its middle 20 pt down a page 100 pt high, swinging
        // 0.36 pt, from the page's left edge over one period: a crest, then the middle, a
        // trough, the middle and a crest, every quarter of 0.6 pt, the control points a
        // third of a quarter apart.
        let wave = |from: f64, to: f64| {
            let (path, stroke) = line_path(
                &LineItem {
                    width: Pt(0.24),
                    ..line(LineStyle::Wavy(Pt(0.36)), (from, 20.0), (to, 20.0))
                },
                0.0,
                flip,
            );
            assert!(stroke.dash().is_empty());
            assert_eq!(stroke.width(), Pt(0.24));
            points(&path)
        };
        let period = wave(0.0, 2.4);
        assert_eq!(period.len(), 1 + 3 * 4, "{period:?}");
        let ends: Vec<(f64, f64)> = period.iter().step_by(3).copied().collect();
        let expected = [
            (0.0, 80.36),
            (0.6, 80.0),
            (1.2, 79.64),
            (1.8, 80.0),
            (2.4, 80.36),
        ];
        for ((x, y), (ex, ey)) in ends.iter().zip(expected) {
            assert!((x - ex).abs() < 1e-9 && (y - ey).abs() < 1e-9, "{ends:?}");
        }
        for (index, (x, _)) in period.iter().enumerate() {
            assert!((x - index as f64 * 0.2).abs() < 1e-9, "{period:?}");
        }
        // The control points of each quarter, in swings from the middle: level with the
        // crest or trough at that end, and where the sine's slope at the middle puts them,
        // π/6 of the swing from it, at the other.
        let slope = std::f64::consts::FRAC_PI_6;
        let controls: Vec<f64> = period
            .iter()
            .enumerate()
            .filter(|(index, _)| index % 3 != 0)
            .map(|(_, point)| (point.1 - 80.0) / 0.36)
            .collect();
        let expected = [1.0, slope, -slope, -1.0, -1.0, -slope, slope, 1.0];
        assert_eq!(controls.len(), expected.len(), "{controls:?}");
        for (height, expected) in controls.iter().zip(expected) {
            assert!((height - expected).abs() < 1e-9, "{controls:?}");
        }
        // Nowhere past its crest and trough.
        assert!(period.iter().all(|(_, y)| (y - 80.0).abs() <= 0.36 + 1e-9));
        // Two runs, the second from 5.5 pt on: the second goes on where the first ends,
        // and its crest is where the page's period puts it (at 7.2 pt, three periods
        // in), whatever the run's start; a run from 0.7 pt starts on the curve of the
        // second quarter of the period, falling from the middle to the trough.
        let first = wave(0.0, 5.5);
        let second = wave(5.5, 9.0);
        let (end, start) = (first.last().copied(), second.first().copied());
        let (Some(end), Some(start)) = (end, start) else {
            panic!("{first:?} {second:?}");
        };
        assert!((end.0 - start.0).abs() < 1e-9 && (end.1 - start.1).abs() < 1e-9);
        let crests: Vec<f64> = second
            .iter()
            .step_by(3)
            .filter(|(_, y)| (y - 80.36).abs() < 1e-9)
            .map(|(x, _)| *x)
            .collect();
        assert_eq!(crests.len(), 1, "{second:?}");
        assert!((crests[0] - 7.2).abs() < 1e-9, "{crests:?}");
        let late = wave(0.7, 2.4);
        let falling = late.first().map_or(f64::NAN, |point| point.1);
        assert!(falling < 80.0 && falling > 79.64, "{late:?}");
        let late_ends: Vec<(f64, f64)> = late.iter().skip(3).step_by(3).copied().collect();
        assert_eq!(late_ends.len(), 3, "{late:?}");
        for ((x, y), (ex, ey)) in late_ends.iter().zip(&ends[2..]) {
            assert!((x - ex).abs() < 1e-9 && (y - ey).abs() < 1e-9, "{late:?}");
        }
    }
}
