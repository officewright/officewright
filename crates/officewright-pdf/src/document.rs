use std::borrow::Borrow;
use std::cmp::Reverse;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use officewright_core::{PageSize, Pt};
use officewright_font::SubsetBudget;

use officewright_core::Color;

use crate::blocks::{Object, SideBySide};
use crate::embed::{Codes, EXTRA_OBJECTS, Prepared, show};
use crate::font::{SYNTHETIC_BOLD_STROKE, SYNTHETIC_ITALIC_SKEW, Synthetic, check_font_size};
use crate::glyphs::MAX_STRING_BYTES;
use crate::image::draw_operators;
use crate::link::{
    CheckedLinkTarget, Destination, Destinations, Link, LinkTargets, MAX_LINKS, Target,
};
use crate::numbered::Numbered;
use crate::parts::Files;
use crate::path::check_range;
use crate::stream::{StreamObject, stream_object};
use crate::{
    Compression, Error, FillRule, Font, GlyphRun, GraphicsPath, Image, ImageAllowance, LinkTarget,
    Result, Stroke, UncutPart,
};

/// Pages smaller or larger than this are outside ISO 32000-1, Annex C.
const PAGE_SIDE: std::ops::RangeInclusive<f64> = 3.0..=14400.0;

/// Positions stay within this many points of the origin: 32767 is the largest real number
/// every PDF 1.4 reader has to handle (PDF Reference 1.4, Appendix C), far beyond the
/// largest page.
pub(crate) const MAX_POSITION: f64 = 32767.0;

/// The smallest side of an image on a page: smaller ones would round to 0 in the four
/// decimals the file stores, and an image of no size cannot be drawn.
const MIN_IMAGE_SIDE: f64 = 0.01;

/// How many of the parts to cut out of one image file its first reading looks at, and how many
/// a later one does at least ([`Document::write_images`]).
const PARTS_LOOKED_AT: usize = 1024;
const FEWEST_LOOKED_AT: usize = 64;

/// The largest byte offset the 10-digit fields of a cross-reference table can hold.
const MAX_XREF_OFFSET: u64 = 9_999_999_999;

/// What reducing the embedded fonts of a document may read of their CFF charstrings in
/// all, unless set otherwise. Every subset is kept until the file is written, so without a
/// budget for all of them, a document with nine crafted fonts, each within the limit of one
/// subset (2^24 units, `MAX_STEPS` in officewright-font's `cff.rs`), would keep eight
/// subsets of about 82 MB while the subsetter takes about 490 MB for the ninth (#277). The
/// subsetter spends about 30 bytes for each unit while it reduces a font, and a subset
/// keeps about 5 bytes for each; with this budget the subsets of a document take at most
/// about 600 MB while they are made, and the subsetter's copy of the local subroutines of
/// every Font DICT, which the units do not count, up to about 267 MB more in one run
/// (#284). It leaves room for two CJK fonts the size of Noto Sans CJK SC kept whole
/// (16,082,053 units each); larger ones are past the limit of one subset anyway, and a
/// document reduced to the glyphs it uses reads far less.
const SUBSET_BUDGET: u64 = 1 << 25;

/// A PDF document being built.
///
/// A `Document` can be moved between threads; it has no interior mutability.
#[derive(Debug)]
pub struct Document {
    /// Tells this document's pages from those another document encoded.
    id: u64,
    pages: Vec<Page>,
    compression: Compression,
    subset_budget: u64,
    /// What cutting parts out of image files may take each time the document is written.
    image_allowance: ImageAllowance,
    /// The CIDs of the embedded fonts' glyphs that the encoded pages show.
    codes: FontCodes,
    /// The page handed out last, by `add_page` or `page_mut`: the only page whose text
    /// and glyph runs may not be encoded yet.
    open: Option<usize>,
    /// The link targets checked so far, while no page is handed out; the page handed out
    /// keeps them, so that the links of one target share it on every page.
    link_targets: LinkTargets,
}

#[cfg(test)]
thread_local! {
    /// How many link targets the writer has hashed on this thread to find their actions,
    /// for the tests that bound that work.
    static TARGETS_HASHED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };

    /// How many parts of image files the readings of the files looked at on this thread, each
    /// counted for every reading.
    pub(crate) static LOOKED_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The identity of the next document made or cloned.
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

impl Default for Document {
    fn default() -> Self {
        Self {
            id: next_id(),
            pages: Vec::new(),
            compression: Compression::default(),
            subset_budget: SUBSET_BUDGET,
            image_allowance: ImageAllowance::default(),
            codes: FontCodes::default(),
            open: None,
            link_targets: LinkTargets::default(),
        }
    }
}

/// A page of a [`Document`].
///
/// A page belongs to its document. Once the document has handed out another page, the
/// text drawn on this one in an embedded font is encoded with the document's own glyph
/// codes, and a copy of the page put into another document, or the page swapped into one,
/// makes that document's [`write_to`](Document::write_to) fail with
/// [`Error::ForeignPage`]; a copy of the whole document made by
/// [`Document::clone`](Clone::clone) gets pages of its own. A page that has only text in a
/// standard font, paths and images, or whose text is not encoded yet, can go into another
/// document.
#[derive(Clone, Debug)]
pub struct Page {
    size: PageSize,
    /// The fonts the page uses, in the order of first use; the first is the page's font
    /// resource `/F1`.
    fonts: Vec<Font>,
    /// The images the page draws, in the order of first use; the first is the page's
    /// image resource `/Im1`. They are looked up by their hashes only on the page handed out
    /// last.
    images: Numbered<Image>,
    /// The content stream: operators, followed by the text and glyph runs drawn since the
    /// page was last encoded and the operators drawn after them. The document encodes
    /// a page when it hands out another one, so that only the page being drawn keeps text
    /// and runs, which take far more memory than the operators that show them; the
    /// glyphs are then given CIDs in the order they are drawn.
    content: Vec<Content>,
    /// How many clipping paths are in effect: the `q` operators of push_clip that no
    /// pop_clip has closed yet.
    clips: usize,
    /// Whether some text encoded so far needed replacement text.
    actual_text: bool,
    /// The document whose glyph codes the page's encoded text uses, once it has some.
    encoded_by: Option<u64>,
    /// The page's links, each an annotation of the page.
    links: Vec<Link>,
    /// The document's link targets checked so far, while it is the page handed out last.
    link_targets: LinkTargets,
    /// The named destinations on the page.
    destinations: Vec<Destination>,
}

/// A piece of a page's content stream.
#[derive(Clone, Debug)]
enum Content {
    /// Operators, ready to write.
    Operators(Vec<u8>),
    /// Text in an embedded font that has been checked against it, to show with one string
    /// operator.
    Text {
        /// The font's index in the page's fonts.
        font: usize,
        text: String,
        /// The glyph of each character.
        glyphs: Vec<u16>,
    },
    /// A run of glyphs that has been checked.
    Glyphs {
        /// The index of the run's font in the page's fonts.
        font: usize,
        run: GlyphRun,
    },
}

impl Clone for Document {
    /// A copy that goes on by itself: its pages are its own, encoded with its own copy of
    /// the glyph codes.
    fn clone(&self) -> Self {
        let id = next_id();
        let mut pages = self.pages.clone();
        for page in &mut pages {
            if page.encoded_by == Some(self.id) {
                page.encoded_by = Some(id);
            }
        }
        Self {
            id,
            pages,
            compression: self.compression,
            subset_budget: self.subset_budget,
            image_allowance: self.image_allowance.clone(),
            codes: self.codes.clone(),
            open: self.open,
            link_targets: self.link_targets.clone(),
        }
    }
}

impl Document {
    /// Creates a document with no pages.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a page and returns it. The page belongs to the document ([`Page`]).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPageSize`] if a side is not between 3 and 14400 pt.
    pub fn add_page(&mut self, size: PageSize) -> Result<&mut Page> {
        if !PAGE_SIDE.contains(&size.width().0) || !PAGE_SIDE.contains(&size.height().0) {
            return Err(Error::InvalidPageSize {
                width: size.width(),
                height: size.height(),
            });
        }
        // A page that is done needs no table to look its images up; one that is drawn on in
        // turn with others through `page_mut` keeps it.
        if let Some(page) = self.open.and_then(|index| self.pages.get_mut(index)) {
            page.images.forget_numbers();
        }
        self.encode_open_page();
        let index = self.pages.len();
        self.pages.push(Page {
            size,
            fonts: Vec::new(),
            images: Numbered::default(),
            content: Vec::new(),
            clips: 0,
            actual_text: false,
            encoded_by: None,
            links: Vec::new(),
            link_targets: std::mem::take(&mut self.link_targets),
            destinations: Vec::new(),
        });
        self.open = Some(index);
        #[allow(clippy::indexing_slicing)] // reason: the page was just pushed at `index`
        let page = &mut self.pages[index];
        Ok(page)
    }

    /// The number of pages.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// The page at `index`, counting from 0 in the order the pages were added. Like the
    /// page [`add_page`](Self::add_page) returns, it belongs to the document ([`Page`]).
    pub fn page_mut(&mut self, index: usize) -> Option<&mut Page> {
        // The page being drawn stays as it is until another is: a caller that asks for it
        // for each thing it draws, as the C ABI does, encodes it once.
        if self.open != Some(index) {
            self.encode_open_page();
            if let Some(page) = self.pages.get_mut(index) {
                page.link_targets = std::mem::take(&mut self.link_targets);
                self.open = Some(index);
            }
        }
        self.pages.get_mut(index)
    }

    /// Encodes the text and glyph runs of the page handed out last.
    fn encode_open_page(&mut self) {
        if let Some(page) = self.open.take().and_then(|index| self.pages.get_mut(index)) {
            page.encode(&mut self.codes, self.id);
            self.link_targets = std::mem::take(&mut page.link_targets);
        }
    }

    /// Sets how the file stores page content, embedded fonts, and the samples and soft
    /// masks of images decoded from PNG files or made of pixels: [`Compression::Flate`]
    /// unless set otherwise. JPEG files, and PNG files that go into the PDF as they are,
    /// keep their own compression either way.
    ///
    /// ```
    /// use officewright_pdf::{Compression, Font, PageSize, Pt, StandardFont, text_to_pdf};
    ///
    /// let helvetica = Font::standard(StandardFont::Helvetica);
    /// let mut doc = text_to_pdf(&"Hello, world\n".repeat(40), PageSize::A4, &helvetica, Pt(11.0))?;
    /// let compressed = doc.to_bytes()?;
    /// doc.set_compression(Compression::None);
    /// assert!(doc.to_bytes()?.len() > compressed.len());
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    pub fn set_compression(&mut self, compression: Compression) {
        self.compression = compression;
    }

    /// How the file stores page content, embedded fonts, and the samples and soft masks of
    /// images decoded from PNG files or made of pixels.
    pub fn compression(&self) -> Compression {
        self.compression
    }

    /// Sets how much reducing the embedded fonts to the glyphs the document shows may read
    /// of their CFF charstrings in all, in operands, operators and hint mask bytes
    /// ([`SubsetBudget`](officewright_font::SubsetBudget)): 33,554,432 unless set
    /// otherwise, room for two CJK fonts the size of Noto Sans CJK SC kept whole. The fonts
    /// are reduced when the document is written, one after another in the order the pages
    /// first use them, and each subset is kept until the file is: a unit costs about 30
    /// bytes of memory while its font is reduced and about 5 bytes after. Fonts with
    /// TrueType outlines take nothing from the budget.
    ///
    /// ```
    /// use officewright_pdf::Document;
    ///
    /// let mut doc = Document::new();
    /// assert_eq!(doc.subset_budget(), 33_554_432);
    /// doc.set_subset_budget(1 << 20);
    /// assert_eq!(doc.subset_budget(), 1 << 20);
    /// ```
    pub fn set_subset_budget(&mut self, units: u64) {
        self.subset_budget = units;
    }

    /// How much reducing the embedded fonts may read of their CFF charstrings in all; see
    /// [`set_subset_budget`](Self::set_subset_budget).
    pub fn subset_budget(&self) -> u64 {
        self.subset_budget
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Sets what cutting the parts of image files that the pages draw
    /// ([`ImageFile::part`](crate::ImageFile::part)) may take, each time the document is written.
    pub fn set_image_allowance(&mut self, allowance: ImageAllowance) {
        self.image_allowance = allowance;
    }

    /// Writes the document as a PDF file to `out`.
    ///
    /// Embedded fonts are reduced to the glyphs the document shows now, unless a font's
    /// license forbids subsetting
    /// ([`EmbeddingNote::WholeFont`](crate::EmbeddingNote::WholeFont)). Nothing is written
    /// to `out` unless the whole document can be. The file is PDF 1.4, or PDF 1.5
    /// if some text needs replacement text for text extraction (where two characters share
    /// a glyph of an embedded font, or a cluster of a glyph run cannot be given by the
    /// ToUnicode map), or if an image keeps 16-bit samples: a PNG file of 16 bits per
    /// sample without interlacing or transparency, which goes into the PDF as it is.
    ///
    /// # Errors
    ///
    /// [`Error::NoPages`] if the document has no pages, [`Error::Embed`] if an embedded
    /// font turns out to be damaged when it is reduced, or its glyphs the document uses
    /// are past a limit of the library or past what is left of the
    /// [subset budget](Self::set_subset_budget) after the fonts reduced before it,
    /// [`Error::TooLarge`] if the file
    /// would exceed 10<sup>10</sup> bytes, [`Error::ForeignPage`] for a page that another
    /// document encoded ([`Page`]), and [`Error::Io`] if writing fails. A page's links
    /// and named destinations, which the layout engine draws, fail it when a link goes to
    /// a name that no page adds or two destinations have one name.
    pub fn write_to(&self, out: impl Write) -> Result<()> {
        self.write_naming_uncut(out).map(drop)
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Writes the document as [`write_to`](Self::write_to) does, and names the parts of image
    /// files ([`ImageFile::part`](crate::ImageFile::part)) that could not be cut out of them and
    /// are a grey pixel in the PDF, each with the reason. Where the pages draw the whole image of
    /// the file too ([`Image::from_bytes`] of the same `Arc`), such a part is drawn from that,
    /// and is not named.
    ///
    /// # Errors
    ///
    /// As [`write_to`](Self::write_to).
    pub fn write_naming_uncut(&self, out: impl Write) -> Result<Vec<UncutPart>> {
        let (images, page_images) = self.images();
        self.write(images, &page_images, (out, |_| None), MAX_XREF_OFFSET)
    }

    /// The images of the pages, each once, in the order the pages first use it, and for each
    /// page the index of each of its image resources.
    fn images(&self) -> (Vec<&Image>, Vec<Vec<usize>>) {
        let mut images = Numbered::default();
        let page_images = self.pages.iter().map(|page| {
            let page_images = page.images.things().iter();
            page_images.map(|image| images.number(&image)).collect()
        });
        let page_images = page_images.collect();
        (images.into_things(), page_images)
    }

    /// [`write_to`](Self::write_to) with the document's [`images`](Self::images), each
    /// dropped once it is written, and objects that start at byte `most` at the latest. If `out`
    /// comes with the PDF in memory that it writes to, the parts of image files are written there
    /// as they are cut.
    fn write<I: Borrow<Image>, W: Write>(
        &self,
        images: Vec<I>,
        page_images: &[Vec<usize>],
        out: (W, InMemory<W>),
        most: u64,
    ) -> Result<Vec<UncutPart>> {
        if self.pages.is_empty() {
            return Err(Error::NoPages);
        }
        if let Some(page) = self
            .pages
            .iter()
            .position(|page| page.encoded_by.is_some_and(|id| id != self.id))
        {
            return Err(Error::ForeignPage { page });
        }
        let destinations = Destinations::collect(
            self.pages
                .iter()
                .map(|page| (page.destinations.as_slice(), page.links.as_slice())),
        )?;
        // Each font is written once, in the order the pages first use it. For each page,
        // `page_fonts` has the document's index of each of its font resources.
        let mut fonts: Vec<&Font> = Vec::new();
        let page_fonts: Vec<Vec<usize>> = self
            .pages
            .iter()
            .map(|page| {
                page.fonts
                    .iter()
                    .map(|font| match fonts.iter().position(|known| *known == font) {
                        Some(index) => index,
                        None => {
                            fonts.push(font);
                            fonts.len() - 1
                        }
                    })
                    .collect()
            })
            .collect();
        // The last image starts after the data of the others, which can be gigabytes more than
        // the document takes in memory when their pixels are written uncompressed.
        let before_last = images.iter().rev().skip(1);
        let before_last = before_last.map(|image| image.borrow().data_len(self.compression));
        if before_last.fold(0, u64::saturating_add) > most {
            return Err(Error::TooLarge);
        }

        // Everything is prepared before anything is written, so an error leaves `out`
        // untouched. First the text and runs of the page drawn last, which give the last
        // glyphs their CIDs.
        let mut codes = self.codes.clone();
        // Only the page handed out last can have them, but every page that has is encoded.
        let mut encoded = Vec::new();
        let mut actual_text = false;
        for (i, page) in self.pages.iter().enumerate() {
            actual_text |= page.actual_text;
            if page.content.iter().any(Content::is_pending) {
                let mut stream = Vec::new();
                actual_text |= encode(&page.content, &page.fonts, &mut codes, &mut stream);
                encoded.push((i, stream));
            }
        }
        // The fonts share one budget, since all their subsets are kept until the file is
        // written.
        let entries: Vec<Option<usize>> = fonts.iter().map(|font| codes.entry(font)).collect();
        let mut budget = SubsetBudget::new(self.subset_budget);
        let prepared = fonts
            .iter()
            .zip(&entries)
            .map(|(font, entry)| match (font.embedded(), entry) {
                (Some(embedded), Some(entry)) => {
                    Prepared::new(embedded, codes.get(*entry), &mut budget).map(Some)
                }
                _ => Ok(None),
            })
            .collect::<Result<Vec<_>>>()?;

        // Objects: 1 catalog, 2 page tree, then a font dictionary per font, then a page
        // and its content stream per page, then the other objects of each embedded font,
        // then the objects of each image.
        let font_object = |i: usize| 3 + i;
        let first_page = 3 + fonts.len();
        let page_object = |i: usize| first_page + 2 * i;
        let mut next_object = first_page + 2 * self.pages.len();
        let mut font_dictionaries = Vec::with_capacity(fonts.len());
        let mut font_objects = Vec::new();
        for (font, prepared) in fonts.iter().zip(&prepared) {
            match prepared {
                None => {
                    font_dictionaries.push(font.standard_dictionary().unwrap_or_default().to_vec());
                }
                Some(prepared) => {
                    font_dictionaries.push(prepared.dictionary(next_object));
                    font_objects.extend(prepared.objects(next_object, self.compression));
                    next_object += EXTRA_OBJECTS;
                }
            }
        }
        // The images' objects are only numbered here: making them cannot fail, so each is
        // made as it is written, and the images are never all copied at once. A part that is cut
        // out of its file only then has as many numbers as it may need.
        let mut image_objects = Vec::with_capacity(images.len());
        for image in &images {
            image_objects.push(next_object);
            next_object += image.borrow().object_count();
        }
        // Then the annotation of each link, page by page, and the name tree of the named
        // destinations.
        let mut link_objects = Vec::with_capacity(self.pages.len());
        for page in &self.pages {
            link_objects.push(next_object);
            next_object += page.links.len();
        }
        // Then the action of each link target, once for all the links to it, in the order
        // the links first go to it; `link_actions` has each link's.
        // A target the links share is found by its address, without hashing it again, so
        // that a target many links go to costs its length once (#621).
        let mut actions: Vec<&Target> = Vec::new();
        let mut action_of: HashMap<&Target, usize> = HashMap::new();
        let mut shared_action: HashMap<*const Target, usize> = HashMap::new();
        let link_actions: Vec<usize> = self
            .pages
            .iter()
            .flat_map(|page| &page.links)
            .map(|link| {
                *shared_action
                    .entry(link.shared_target())
                    .or_insert_with(|| {
                        #[cfg(test)]
                        TARGETS_HASHED.with(|hashed| hashed.set(hashed.get() + 1));
                        *action_of.entry(link.target()).or_insert_with(|| {
                            actions.push(link.target());
                            actions.len() - 1
                        })
                    })
            })
            .collect();
        let action_object = next_object;
        next_object += actions.len();
        let tree_object = next_object;
        next_object += destinations.object_count();

        let mut out = CountingWriter::new(out, next_object);

        // Replacement text in marked content (§14.9.4) and 16-bit image samples (§8.9.5.1)
        // need PDF 1.5; everything else PDF 1.4. The comment's bytes above 127 tell
        // transfer tools the file is binary (§7.5.2).
        let pdf_15 = actual_text || images.iter().any(|image| image.borrow().needs_pdf_15());
        let version = if pdf_15 { "1.5" } else { "1.4" };
        out.put(format!("%PDF-{version}\n").as_bytes())?;
        out.put(b"%\xE2\xE3\xCF\xD3\n")?;

        let names = if destinations.object_count() == 0 {
            String::new()
        } else {
            format!(" /Names << /Dests {tree_object} 0 R >>")
        };
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R{names} >>");
        out.put_object(1, catalog.as_bytes())?;

        let kids: Vec<String> = (0..self.pages.len())
            .map(|i| format!("{} 0 R", page_object(i)))
            .collect();
        let tree = format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            self.pages.len()
        );
        out.put_object(2, tree.as_bytes())?;

        for (i, dictionary) in font_dictionaries.iter().enumerate() {
            out.put_object(font_object(i), dictionary)?;
        }

        for (i, ((page, fonts), images)) in self
            .pages
            .iter()
            .zip(&page_fonts)
            .zip(page_images)
            .enumerate()
        {
            let page_id = page_object(i);
            let fonts: Vec<String> = fonts
                .iter()
                .enumerate()
                .map(|(resource, &font)| format!("/F{} {} 0 R", resource + 1, font_object(font)))
                .collect();
            let images: Vec<String> = images
                .iter()
                .enumerate()
                .filter_map(|(resource, &image)| {
                    let object = image_objects.get(image)?;
                    Some(format!("/Im{} {object} 0 R", resource + 1))
                })
                .collect();
            let mut resources = Vec::new();
            if !fonts.is_empty() {
                resources.push(format!("/Font << {} >>", fonts.join(" ")));
            }
            if !images.is_empty() {
                resources.push(format!("/XObject << {} >>", images.join(" ")));
            }
            let resources = if resources.is_empty() {
                "<< >>".to_owned()
            } else {
                format!("<< {} >>", resources.join(" "))
            };
            let annotations = match link_objects.get(i) {
                Some(&first) if !page.links.is_empty() => {
                    let links: Vec<String> = (first..first + page.links.len())
                        .map(|link| format!("{link} 0 R"))
                        .collect();
                    format!(" /Annots [{}]", links.join(" "))
                }
                _ => String::new(),
            };
            let dictionary = format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources {resources} \
                 /Contents {} 0 R{annotations} >>",
                number(page.size.width().0),
                number(page.size.height().0),
                page_id + 1
            );
            out.put_object(page_id, dictionary.as_bytes())?;

            // One page's content stream at a time.
            let content = match encoded.iter().find(|(page, _)| *page == i) {
                Some((_, stream)) => page.content_stream(stream),
                None => page.content_stream(&[]),
            };
            out.put_object(page_id + 1, &stream_object("", &content, self.compression))?;
        }

        let mut id = first_page + 2 * self.pages.len();
        for object in &font_objects {
            out.put_object(id, object)?;
            id += 1;
        }
        let uncut = self.write_images(images, &image_objects, &mut out)?;
        id = link_objects.first().copied().unwrap_or(id);
        let links = self.pages.iter().flat_map(|page| &page.links);
        for (link, action) in links.zip(&link_actions) {
            out.put_object(id, &link.dictionary(action_object + action))?;
            id += 1;
        }
        for action in &actions {
            out.put_object(id, &action.action())?;
            id += 1;
        }
        for object in destinations.objects(tree_object, page_object) {
            out.put_object(id, &object)?;
            id += 1;
        }

        let xref = out.written;
        let offsets = std::mem::take(&mut out.offsets);
        let size = offsets.len() + 1;
        out.put(format!("xref\n0 {size}\n0000000000 65535 f\r\n").as_bytes())?;
        for offset in offsets {
            if offset > most {
                return Err(Error::TooLarge);
            }
            // Each entry is exactly 20 bytes, including its two-byte end-of-line (§7.5.4).
            out.put(format!("{offset:010} 00000 n\r\n").as_bytes())?;
        }
        out.put(
            format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
                .as_bytes(),
        )?;
        out.inner.flush()?;
        Ok(uncut)
    }

    /// Writes the objects of `images`, whose first numbers are `first_objects`, and drops each
    /// image once it is written. The parts that are to be cut out of one file are cut when the
    /// first of them is due, in as many readings of it as keep what waits to be written small, or
    /// if `out` is in memory, to its end. A part that is not cut is drawn from the whole image of
    /// its file if that is one of `images`. Returns the other parts that were not cut.
    fn write_images<I: Borrow<Image>>(
        &self,
        images: Vec<I>,
        first_objects: &[usize],
        out: &mut CountingWriter<impl Write>,
    ) -> Result<Vec<UncutPart>> {
        let mut parts_of: HashMap<*const u8, Vec<usize>> = HashMap::new();
        // The object of the whole image of a file, and its size.
        let mut whole_of: HashMap<*const u8, (usize, (u32, u32))> = HashMap::new();
        let mut files = Files::default();
        for (index, image) in images.iter().enumerate() {
            let image = image.borrow();
            if let Some(file) = image.file_to_cut() {
                parts_of.entry(file).or_default().push(index);
            } else if let Some(file) = image.whole_file() {
                let first = first_objects.get(index).copied().unwrap_or_default();
                let size = (image.width(), image.height());
                if whole_of.insert(file, (first, size)).is_none() {
                    files.whole = files.whole.saturating_add(image.file_len());
                }
            }
        }
        let mut allowance = self.image_allowance.clone();
        // The work that is kept for each file that one part alone is cut out of, and for all of
        // them that are still to come.
        let mut kept_for: HashMap<*const u8, u64> = HashMap::new();
        let mut kept = 0_u64;
        for (file, parts) in &parts_of {
            if !whole_of.contains_key(file) {
                let part = parts.first().and_then(|&index| images.get(index));
                let length = part.map_or(0, |part| part.borrow().file_len());
                let of_these = match parts.len() {
                    1 => &mut files.in_one_part,
                    _ => &mut files.in_parts,
                };
                *of_these = of_these.saturating_add(length);
                if let ([_], Some(part)) = (parts.as_slice(), part) {
                    let work = allowance.work_for(part.borrow());
                    kept_for.insert(*file, work);
                    kept = kept.saturating_add(work);
                }
            }
        }
        allowance.keep_work(kept);
        let in_memory = (out.memory)(&mut out.inner).is_some();
        allowance.beside(files, in_memory);
        let by_byte = allowance.room_by_byte();
        let mut uncut = Vec::new();
        // The files that parts are cut out of come first, those of the largest images before the
        // others: what reading one takes of memory is beside as little of the PDF as can be.
        let mut order: Vec<usize> = (0..images.len()).collect();
        let pixels = |index: usize| images.get(index)?.borrow().pixels_to_cut();
        order.sort_by_key(|&index| Reverse(pixels(index)));
        let mut images: Vec<Option<I>> = images.into_iter().map(Some).collect();
        for index in order {
            // One already written with another part of its file is gone.
            let Some(image) = images.get_mut(index).and_then(Option::take) else {
                continue;
            };
            let file = image.borrow().file_to_cut();
            let whole = file.and_then(|file| whole_of.get(&file).copied());
            let Some(parts) = file.and_then(|file| parts_of.remove(&file)) else {
                let first = first_objects.get(index).copied().unwrap_or_default();
                let objects = image.borrow().objects(first, self.compression);
                for (id, object) in (first..).zip(&objects) {
                    out.put_stream(id, object)?;
                }
                continue;
            };
            let kept_for_it = file.and_then(|file| kept_for.remove(&file));
            if let Some(work) = kept_for_it {
                kept = kept.saturating_sub(work);
                allowance.give_kept_work();
            }
            let others = allowance.begin_file(by_byte, parts.len(), whole.is_some());
            let mut due = vec![image];
            due.extend(
                (parts.iter().skip(1))
                    .filter_map(|&part| images.get_mut(part).and_then(Option::take)),
            );
            let mut waiting: VecDeque<(usize, &Image)> = parts
                .into_iter()
                .zip(due.iter().map(Borrow::borrow))
                .collect();
            let mut again = false;
            let mut most = PARTS_LOOKED_AT;
            // Each reading of the file cuts some of the parts, the first that waits at least,
            // and they are gone before the next. It looks at so many of them as twice those that
            // the one before was the last for, so that all readings together look at each part
            // some times, however many there are.
            while !waiting.is_empty() {
                let now: Vec<(usize, &Image)> = waiting.drain(..most.min(waiting.len())).collect();
                let of_file: Vec<&Image> = now.iter().map(|&(_, part)| part).collect();
                #[cfg(test)]
                LOOKED_AT.with(|parts| parts.set(parts.get() + of_file.len()));
                // What is not compressed is not written as it is kept.
                let pdf = match self.compression {
                    Compression::Flate => (out.memory)(&mut out.inner).map(std::mem::take),
                    Compression::None => None,
                };
                let mut blocks = pdf.map(SideBySide::new);
                let cut = Image::cut(&of_file, again, blocks.as_mut(), &mut allowance);
                again = true;
                let mut later = Vec::new();
                let mut objects = blocks.is_some().then(Vec::new);
                for ((index, part), cut) in now.into_iter().zip(cut) {
                    let first = first_objects.get(index).copied().unwrap_or_default();
                    let written = match &cut {
                        None => {
                            later.push((index, part));
                            continue;
                        }
                        Some(Ok(cut)) => cut.objects(first, self.compression),
                        Some(Err(why)) => {
                            let clipped = whole.and_then(|(id, size)| part.clipped(size, id));
                            if let Some(clipped) = clipped {
                                vec![clipped]
                            } else {
                                let why = *why;
                                let named = part.part().map(|part| UncutPart { part, why });
                                uncut.extend(named.map(|part| (index, part)));
                                part.objects(first, self.compression)
                            }
                        }
                    };
                    // The numbers the part did not need.
                    let rest = first + written.len()..first + part.object_count();
                    match &mut objects {
                        Some(objects) => {
                            let streams = (first..).zip(&written);
                            objects.extend(streams.map(|(id, object)| object.numbered(id)));
                            objects.extend(rest.map(Object::null));
                        }
                        None => {
                            for (id, object) in (first..).zip(&written) {
                                out.put_stream(id, object)?;
                            }
                            for id in rest {
                                out.put_object(id, b"null")?;
                            }
                        }
                    }
                }
                if let (Some(blocks), Some(objects)) = (blocks, objects) {
                    let pdf = blocks.finish(&objects, |id, offset| out.starts(id, offset));
                    out.written = pdf.len() as u64;
                    if let Some(place) = (out.memory)(&mut out.inner) {
                        *place = pdf;
                    }
                }
                most = (2 * (of_file.len() - later.len())).max(FEWEST_LOOKED_AT);
                for part in later.into_iter().rev() {
                    waiting.push_front(part);
                }
            }
            allowance.end_file(others);
            if kept_for_it.is_some() {
                allowance.keep_work(kept);
            }
        }
        // They are named in the order of the images, not in that of cutting.
        uncut.sort_by_key(|&(index, _)| index);
        Ok(uncut.into_iter().map(|(_, part)| part).collect())
    }

    /// Returns the document as a PDF file in memory.
    ///
    /// # Errors
    ///
    /// As [`write_to`](Self::write_to).
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.write_to(&mut bytes)?;
        Ok(bytes)
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// The document as a PDF file in memory, as [`to_bytes`](Self::to_bytes) returns it, and the
    /// parts of image files that [`write_naming_uncut`](Self::write_naming_uncut) names. Each
    /// image is dropped once it is written, so that the images are not held twice, and the parts
    /// are written to the end of the file as they are cut. Where cutting all parts would take
    /// more than the document's allowance, others of them can be the ones that are not cut.
    ///
    /// # Errors
    ///
    /// As [`write_to`](Self::write_to).
    ///
    /// ```
    /// use officewright_pdf::{Document, PageSize};
    ///
    /// let mut doc = Document::new();
    /// doc.add_page(PageSize::A4)?;
    /// let bytes = doc.to_bytes()?;
    /// let (written, uncut) = doc.into_bytes_naming_uncut()?;
    /// assert_eq!(written, bytes);
    /// assert!(uncut.is_empty());
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    pub fn into_bytes_naming_uncut(self) -> Result<(Vec<u8>, Vec<UncutPart>)> {
        let mut bytes = Vec::new();
        let uncut = self.write_dropping((&mut bytes, |bytes| Some(bytes)))?;
        Ok((bytes, uncut))
    }

    /// [`write_to`](Self::write_to), with each image dropped once it is written.
    fn write_dropping<W: Write>(mut self, out: (W, InMemory<W>)) -> Result<Vec<UncutPart>> {
        let (images, page_images) = self.images();
        let images = images.into_iter().cloned().collect();
        for page in &mut self.pages {
            page.images = Numbered::default();
        }
        self.write(images, &page_images, out, MAX_XREF_OFFSET)
    }

    /// Writes the document as a PDF file at `path`, replacing any existing file.
    ///
    /// The file is written as it is made, so that it is never in memory as a whole. An I/O
    /// error can leave a partial file, and so can [`Error::TooLarge`] where it shows only once
    /// the file is written; no other error of the document touches `path`.
    ///
    /// # Errors
    ///
    /// As [`write_to`](Self::write_to), and [`Error::Write`] if the file cannot be written.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        self.save_naming_uncut(path).map(drop)
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Writes the document as [`save`](Self::save) does, and names the parts of image files that
    /// [`write_naming_uncut`](Self::write_naming_uncut) names.
    ///
    /// # Errors
    ///
    /// As [`save`](Self::save).
    pub fn save_naming_uncut(&self, path: impl AsRef<Path>) -> Result<Vec<UncutPart>> {
        let path = path.as_ref();
        self.write_naming_uncut(NewFile { path, file: None })
            .map_err(|error| match error {
                Error::Io(source) => Error::Write {
                    path: path.to_path_buf(),
                    source,
                },
                error => error,
            })
    }
}

impl Page {
    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// The most clipping paths that can be in effect at once. Each is saved with the
    /// graphics state, which every PDF reader can nest 28 deep (PDF Reference 1.4,
    /// Appendix C), and drawing takes one more level.
    pub const MAX_CLIPS: usize = 27;

    /// The page size.
    pub fn size(&self) -> PageSize {
        self.size
    }

    /// Draws `text` as a single line in `font` at `font_size`.
    ///
    /// Coordinates are native PDF coordinates in points: the origin is the bottom-left
    /// corner of the page, `y` grows upwards, and (`x`, `y`) is where the baseline of the
    /// first character starts. The text is not wrapped or clipped;
    /// [`Font::text_width`] measures it.
    ///
    /// A font from [`Font::resolve`] draws the styles its face lacks on top of it: italic
    /// slanted by a third about the baseline, bold filled and stroked with a stroke a
    /// thirtieth of `font_size` wide, in the text's colour, black.
    ///
    /// Each character is drawn with its own glyph, one after the other, without
    /// kerning, ligatures or other shaping. With an embedded font that is right for the
    /// Latin, Greek, Cyrillic, Armenian, Georgian, Han, Hiragana and Katakana scripts,
    /// precomposed Hangul syllables, and the punctuation, digits and symbols every script
    /// shares; combining marks are drawn where the font places them. Text in other
    /// scripts needs shaping or right-to-left layout and is refused rather than drawn
    /// wrong.
    ///
    /// # Errors
    ///
    /// - [`Error::Unencodable`] for a standard font if `text` has a character
    ///   WinAnsiEncoding lacks: anything but Latin text, including control characters
    ///   such as `\n` and `\t`.
    /// - [`Error::UnsupportedCharacter`] for an embedded font if `text` has a character
    ///   of another script, a bidirectional formatting character, a conjoining Hangul
    ///   jamo, a control character, or an unassigned or private-use code point.
    /// - [`Error::MissingGlyph`] if an embedded font has no glyph for a character.
    /// - [`Error::InvalidFontSize`] for a size outside [`Font::MIN_SIZE`] to
    ///   [`Font::MAX_SIZE`], and [`Error::InvalidPosition`] for a position outside
    ///   -32767 to 32767 pt.
    ///
    /// On error the page is unchanged.
    pub fn add_text(&mut self, x: Pt, y: Pt, font: &Font, font_size: Pt, text: &str) -> Result<()> {
        check_font_size(font_size)?;
        check_position(x, y)?;
        let lookup = font.lookup();
        let mut glyphs = Vec::new();
        for (offset, ch) in text.char_indices() {
            glyphs.push(lookup.glyph(ch, offset)?.id);
        }
        // Text in a standard font needs no CIDs, and is encoded at once.
        let standard = match font.embedded() {
            None => Some(font.encode(text)?),
            Some(_) => None,
        };
        let synthetic = font.synthetic();
        let font = self.font_index(font);
        let resource = font + 1;
        let size = number(font_size.0);
        let (x, y) = (number(x.0), number(y.0));
        let head = if synthetic == Synthetic::default() {
            format!("BT\n/F{resource} {size} Tf\n{x} {y} Td\n")
        } else {
            // The styles the face lacks, inside `q` … `Q`, so that nothing drawn after
            // inherits the stroke or the rendering mode.
            let mut head = String::from("q\n");
            if synthetic.bold {
                let width = number(font_size.0 * SYNTHETIC_BOLD_STROKE);
                head.push_str(&format!("{width} w\n"));
            }
            head.push_str(&format!("BT\n/F{resource} {size} Tf\n"));
            if synthetic.bold {
                // Fill, then stroke (ISO 32000-1, 9.3.6).
                head.push_str("2 Tr\n");
            }
            if synthetic.italic {
                let skew = number(SYNTHETIC_ITALIC_SKEW);
                head.push_str(&format!("1 0 {skew} 1 {x} {y} Tm\n"));
            } else {
                head.push_str(&format!("{x} {y} Td\n"));
            }
            head
        };
        self.push_operators(head.as_bytes());
        match standard {
            Some(encoded) => {
                let mut operators = Vec::new();
                show_standard(&mut operators, &encoded);
                self.push_operators(&operators);
            }
            None => self.content.push(Content::Text {
                font,
                text: text.to_owned(),
                glyphs,
            }),
        }
        self.push_operators(b"\nET\n");
        if synthetic != Synthetic::default() {
            self.push_operators(b"Q\n");
        }
        Ok(())
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Draws a run of glyphs at the positions it gives them.
    ///
    /// This is how text that a layout engine has shaped is drawn: the run says which
    /// glyphs of an embedded font go where and which text each cluster of them stands
    /// for, and nothing is measured, kerned or refused by script here. A run without
    /// clusters draws nothing. See [`GlyphRun`] for an example.
    ///
    /// # Errors
    ///
    /// - [`Error::NotEmbedded`] if the run's font is a standard font.
    /// - [`Error::InvalidGlyph`] if a glyph ID is not in the font,
    ///   [`Error::EmptyCluster`] if a cluster has no glyphs, and [`Error::ClusterTooLong`]
    ///   if a cluster's text has more than 16382 UTF-16 code units.
    /// - [`Error::InvalidFontSize`] for a size outside [`Font::MIN_SIZE`] to
    ///   [`Font::MAX_SIZE`]; [`Error::InvalidPosition`] if the origin, a glyph's offset
    ///   or a glyph's position is outside -32767 to 32767 pt; and [`Error::OutOfRange`]
    ///   for a horizontal scale outside 0.01 to 10, a skew outside -1 to 1, a rotation
    ///   outside -360 to 360 degrees, or a stroke width outside 0 to 32767 pt.
    ///
    /// On error the page is unchanged.
    pub fn draw_glyphs(&mut self, run: &GlyphRun) -> Result<()> {
        run.check()?;
        if run.glyphs().is_empty() {
            return Ok(());
        }
        let font = self.font_index(run.font());
        self.content.push(Content::Glyphs {
            font,
            run: run.clone(),
        });
        Ok(())
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Draws `image` stretched over the rectangle with its lower-left corner at (`x`, `y`)
    /// and the given width and height, in points. The image's own resolution is ignored;
    /// a document embeds each image once however often its pages draw it.
    ///
    /// ```
    /// use officewright_pdf::{Document, Image, PageSize, Pt};
    ///
    /// # let png = &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0\x90wS\xde\
    /// #     \0\0\0\x0cIDATx\xdac\xf8\xcf\xc0\0\0\x03\x01\x01\0\xf7\x03AC\
    /// #     \0\0\0\0IEND\xaeB`\x82"[..];
    /// let image = Image::from_bytes(png)?;
    /// let mut doc = Document::new();
    /// let page = doc.add_page(PageSize::A4)?;
    /// // 2 inches wide, keeping the image's proportions.
    /// let width = 144.0;
    /// let height = width * f64::from(image.height()) / f64::from(image.width());
    /// page.draw_image(&image, Pt(72.0), Pt(600.0), Pt(width), Pt(height))?;
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::OutOfRange`] if the width or height is outside 0.01 to 32767 pt, and
    /// [`Error::InvalidPosition`] if a corner of the rectangle is outside -32767 to 32767
    /// pt. On error the page is unchanged.
    pub fn draw_image(&mut self, image: &Image, x: Pt, y: Pt, width: Pt, height: Pt) -> Result<()> {
        check_range("image width", width.0, MIN_IMAGE_SIDE, MAX_POSITION)?;
        check_range("image height", height.0, MIN_IMAGE_SIDE, MAX_POSITION)?;
        check_position(x, y)?;
        check_position(Pt(x.0 + width.0), Pt(y.0 + height.0))?;
        self.place_image(image, [width.0, 0.0, 0.0, height.0, x.0, y.0]);
        Ok(())
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Draws `image` turned, mirrored or slanted: over the parallelogram that `matrix`
    /// makes of the unit square, as the `cm` operator takes it (ISO 32000-1, 8.3.4). For
    /// `[a, b, c, d, e, f]` the image's lower-left corner is at (`e`, `f`), its lower-right
    /// one at (`e + a`, `f + b`) and its upper-left one at (`e + c`, `f + d`), in points.
    /// [`draw_image`](Self::draw_image) draws the same for `[width, 0, 0, height, x, y]`.
    ///
    /// ```
    /// use officewright_pdf::{Document, Image, PageSize};
    ///
    /// # let png = &b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0\x90wS\xde\
    /// #     \0\0\0\x0cIDATx\xdac\xf8\xcf\xc0\0\0\x03\x01\x01\0\xf7\x03AC\
    /// #     \0\0\0\0IEND\xaeB`\x82"[..];
    /// let image = Image::from_bytes(png)?;
    /// let mut doc = Document::new();
    /// // 144 pt wide and 72 pt high, turned clockwise by a quarter: the image's lower-left
    /// // corner is at the upper left, its lower-right one 144 pt below.
    /// doc.add_page(PageSize::A4)?
    ///     .draw_image_placed(&image, [0.0, -144.0, 72.0, 0.0, 200.0, 600.0])?;
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::OutOfRange`] if the parallelogram's width (its lower side) or its height
    /// (its left side) is outside 0.01 to 32767 pt, or if the distance between two of its
    /// opposite sides is below 0.01 pt, and [`Error::InvalidPosition`] if one of its corners
    /// is outside -32767 to 32767 pt. On error the page is unchanged.
    pub fn draw_image_placed(&mut self, image: &Image, matrix: [f64; 6]) -> Result<()> {
        let [a, b, c, d, e, f] = matrix;
        let (width, height) = (a.hypot(b), c.hypot(d));
        check_range("image width", width, MIN_IMAGE_SIDE, MAX_POSITION)?;
        check_range("image height", height, MIN_IMAGE_SIDE, MAX_POSITION)?;
        for (x, y) in [
            (e, f),
            (e + a, f + b),
            (e + c, f + d),
            (e + a + c, f + b + d),
        ] {
            check_position(Pt(x), Pt(y))?;
        }
        // The smaller of the two distances. For a rectangle it is the shorter side, which
        // rounding may leave a hair below the least one allowed.
        let distance = (a * d - b * c).abs() / width.max(height);
        if distance < MIN_IMAGE_SIDE * (1.0 - 1e-9) {
            return Err(Error::OutOfRange {
                what: "distance between the sides of an image",
                value: distance,
                min: MIN_IMAGE_SIDE,
                max: MAX_POSITION,
            });
        }
        self.place_image(image, matrix);
        Ok(())
    }

    /// Draws `image` where `matrix`, which is within what a PDF holds, takes the unit square.
    fn place_image(&mut self, image: &Image, matrix: [f64; 6]) {
        let resource = self.images.number(image);
        let operators = draw_operators(resource + 1, matrix);
        self.push_operators(operators.as_bytes());
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Fills the inside of `path` with `color`, as its [`FillRule`] tells it.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPosition`] if a point of the path is outside -32767 to 32767 pt.
    /// On error the page is unchanged.
    pub fn fill_path(&mut self, path: &GraphicsPath, color: Color) -> Result<()> {
        path.check()?;
        let mut operators = format!("q\n{} rg\n", crate::path::color(color));
        path.write(&mut operators);
        operators.push_str(match path.fill_rule() {
            FillRule::Nonzero => "f\nQ\n",
            FillRule::EvenOdd => "f*\nQ\n",
        });
        self.push_operators(operators.as_bytes());
        Ok(())
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Strokes the outline of `path` as `stroke` says. Open subpaths get the stroke's caps
    /// at their ends, closed ones joins at every corner.
    ///
    /// ```
    /// use officewright_pdf::{Color, Document, GraphicsPath, PageSize, Pt, Stroke};
    ///
    /// // A frame around a box of text, 0.75 pt wide in grey.
    /// let mut doc = Document::new();
    /// let frame = GraphicsPath::rect(Pt(70.0), Pt(690.0), Pt(200.0), Pt(30.0));
    /// doc.add_page(PageSize::A4)?
    ///     .stroke_path(&frame, &Stroke::new(Pt(0.75), Color::rgb(128, 128, 128)))?;
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPosition`] if a point of the path is outside -32767 to 32767 pt;
    /// [`Error::OutOfRange`] if the line width, a dash length or the dash phase is outside
    /// 0 to 32767 pt or the dash pattern has more than 8191 lengths; [`Error::InvalidDash`]
    /// if all its lengths are 0. On error the page is unchanged.
    pub fn stroke_path(&mut self, path: &GraphicsPath, stroke: &Stroke) -> Result<()> {
        path.check()?;
        stroke.check()?;
        let mut operators = String::from("q\n");
        stroke.write(&mut operators);
        path.write(&mut operators);
        operators.push_str("S\nQ\n");
        self.push_operators(operators.as_bytes());
        Ok(())
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Clips everything drawn on the page from now on to the inside of `path`, as its
    /// [`FillRule`] tells it, until [`pop_clip`](Self::pop_clip) removes it. Clipping paths
    /// nest: what is drawn shows only inside all of those in effect. The end of the page
    /// removes those still in effect.
    ///
    /// ```
    /// use officewright_pdf::{Color, Document, GraphicsPath, PageSize, Pt};
    ///
    /// let mut doc = Document::new();
    /// let page = doc.add_page(PageSize::A4)?;
    /// // Only the left half of the square is drawn.
    /// page.push_clip(&GraphicsPath::rect(Pt(100.0), Pt(100.0), Pt(50.0), Pt(100.0)))?;
    /// page.fill_path(&GraphicsPath::rect(Pt(100.0), Pt(100.0), Pt(100.0), Pt(100.0)), Color::BLACK)?;
    /// page.pop_clip()?;
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPosition`] if a point of the path is outside -32767 to 32767 pt, and
    /// [`Error::TooManyClips`] if [`MAX_CLIPS`](Self::MAX_CLIPS) clipping paths are in
    /// effect already. On error the page is unchanged.
    pub fn push_clip(&mut self, path: &GraphicsPath) -> Result<()> {
        path.check()?;
        if self.clips >= Self::MAX_CLIPS {
            return Err(Error::TooManyClips);
        }
        let mut operators = String::from("q\n");
        path.write(&mut operators);
        operators.push_str(match path.fill_rule() {
            FillRule::Nonzero => "W n\n",
            FillRule::EvenOdd => "W* n\n",
        });
        self.push_operators(operators.as_bytes());
        self.clips += 1;
        Ok(())
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Removes the clipping path added last by [`push_clip`](Self::push_clip).
    ///
    /// # Errors
    ///
    /// [`Error::NoClip`] if no clipping path is in effect.
    pub fn pop_clip(&mut self) -> Result<()> {
        if self.clips == 0 {
            return Err(Error::NoClip);
        }
        self.push_operators(b"Q\n");
        self.clips -= 1;
        Ok(())
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Makes the rectangle with its lower-left corner at (`x`, `y`) and the given width and
    /// height, in points, a link to `target`: a reader opens the URI, or shows the named
    /// destination that a page of the document adds with
    /// [`add_destination`](Self::add_destination), before or after the link. The link is
    /// an annotation without a border, so it shows only as what the page draws under it.
    /// Each call makes one link; a link that spans several lines of text takes one
    /// rectangle for each. The links of one target, on any page of the document, keep it
    /// once, and the file writes it once, as the action their annotations share.
    ///
    /// ```
    /// use officewright_pdf::{Document, LinkTarget, PageSize, Pt};
    ///
    /// let mut doc = Document::new();
    /// let first = doc.add_page(PageSize::A4)?;
    /// let site = LinkTarget::Uri("https://example.com/".to_owned());
    /// first.add_link(Pt(72.0), Pt(700.0), Pt(120.0), Pt(14.0), &site)?;
    /// // A link to a destination of a page that comes later.
    /// let appendix = LinkTarget::Destination("Appendix".to_owned());
    /// first.add_link(Pt(72.0), Pt(680.0), Pt(80.0), Pt(14.0), &appendix)?;
    /// doc.add_page(PageSize::A4)?.add_destination("Appendix", Pt(72.0), Pt(770.0))?;
    /// assert!(doc.to_bytes()?.starts_with(b"%PDF-1.4"));
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::OutOfRange`] if the width or height is outside 0.01 to 32767 pt, the URI or
    /// name is empty or longer than 32767 bytes as written ([`LinkTarget`],
    /// [`add_destination`](Self::add_destination)), or the page has 8191 links already,
    /// the most elements an array may have in PDF 1.4; [`Error::InvalidPosition`] if a
    /// corner of the rectangle is outside -32767 to 32767 pt. A link to a name that no page
    /// adds makes [`Document::write_to`] fail with [`Error::UnknownDestination`]. On error
    /// the page is unchanged.
    pub fn add_link(
        &mut self,
        x: Pt,
        y: Pt,
        width: Pt,
        height: Pt,
        target: &LinkTarget,
    ) -> Result<()> {
        let rect = self.link_rect(x, y, width, height)?;
        let link = Link::new(rect, target, &mut self.link_targets)?;
        self.links.push(link);
        Ok(())
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Makes the rectangle a link to `target`, checked once before
    /// ([`LinkTarget::check`]), as [`add_link`](Self::add_link) does: the link neither
    /// checks, hashes nor copies the target, so that the links of a target many go to, a
    /// link over many lines among them, cost its length once. See
    /// [`LinkTarget::check`] for an example.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfRange`] if the width or height is outside 0.01 to 32767 pt, or the
    /// page has 8191 links already; [`Error::InvalidPosition`] if a corner of the rectangle
    /// is outside -32767 to 32767 pt. A link to a name that no page adds makes
    /// [`Document::write_to`] fail with [`Error::UnknownDestination`]. On error the page is
    /// unchanged.
    pub fn add_checked_link(
        &mut self,
        x: Pt,
        y: Pt,
        width: Pt,
        height: Pt,
        target: &CheckedLinkTarget,
    ) -> Result<()> {
        let rect = self.link_rect(x, y, width, height)?;
        self.links.push(Link::checked(rect, target));
        Ok(())
    }

    /// The corners of a link's rectangle ([`Link::rect`]), if the page has room for one
    /// more link.
    fn link_rect(&self, x: Pt, y: Pt, width: Pt, height: Pt) -> Result<[f64; 4]> {
        let rect = Link::rect(x, y, width, height)?;
        if self.links.len() >= MAX_LINKS {
            return Err(Error::OutOfRange {
                what: "number of links on the page",
                value: (self.links.len() + 1) as f64,
                min: 0.0,
                max: MAX_LINKS as f64,
            });
        }
        Ok(rect)
    }

    #[cfg_attr(not(feature = "unstable-drawing"), doc(hidden))]
    /// Adds a destination named `name` at the point (`x`, `y`) of the page, in points, for
    /// links to go to ([`LinkTarget::Destination`]): a reader shows the page with that
    /// point at the top-left corner of its window, at the zoom it has. Any text can be a
    /// name, but a document has only one destination of each. See
    /// [`add_link`](Self::add_link) for an example.
    ///
    /// The file stores a name in printable ASCII: each printable ASCII character but `%`
    /// as it is, and every other byte of the name's UTF-8 form as `%XX`, so that "Résumé" is
    /// `R%C3%A9sum%C3%A9`. Every reader then sorts the names alike, whether it compares them as
    /// bytes or as text, and finds each.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPosition`] if the point is outside -32767 to 32767 pt, and
    /// [`Error::OutOfRange`] if the name is empty or longer than 32767 bytes as written: a
    /// byte for each printable ASCII character but `%`, and three for each other byte of
    /// its UTF-8 form. Two destinations of one name make [`Document::write_to`] fail with
    /// [`Error::DuplicateDestination`]. On error the page is unchanged.
    pub fn add_destination(&mut self, name: &str, x: Pt, y: Pt) -> Result<()> {
        self.destinations.push(Destination::new(name, x, y)?);
        Ok(())
    }

    /// The index of `font` in the page's fonts, adding it on its first use. The font at
    /// index `i` is the page's font resource `/F(i + 1)`.
    fn font_index(&mut self, font: &Font) -> usize {
        match self.fonts.iter().position(|known| known == font) {
            Some(index) => index,
            None => {
                self.fonts.push(font.clone());
                self.fonts.len() - 1
            }
        }
    }

    fn push_operators(&mut self, operators: &[u8]) {
        match self.content.last_mut() {
            Some(Content::Operators(last)) => last.extend_from_slice(operators),
            _ => self.content.push(Content::Operators(operators.to_vec())),
        }
    }

    /// Encodes the text and glyph runs drawn since the page was last encoded, giving their
    /// glyphs CIDs in `codes`, those of document `document`.
    fn encode(&mut self, codes: &mut FontCodes, document: u64) {
        // A page another document encoded keeps its text and runs as they were drawn: the
        // document whose codes its encoded text uses can still encode them, and any other
        // refuses the page when it is written.
        if self.encoded_by.is_some_and(|id| id != document) {
            return;
        }
        let Some(first) = self.content.iter().position(Content::is_pending) else {
            return;
        };
        self.encoded_by = Some(document);
        let pending: Vec<Content> = self.content.drain(first..).collect();
        // Operators that come one after another are kept as one piece.
        let mut stream = match self.content.pop() {
            Some(Content::Operators(operators)) => operators,
            Some(other) => {
                self.content.push(other);
                Vec::new()
            }
            None => Vec::new(),
        };
        self.actual_text |= encode(&pending, &self.fonts, codes, &mut stream);
        // The page is left: what it keeps until the file is written is no larger than it
        // needs to be.
        stream.shrink_to_fit();
        self.content.push(Content::Operators(stream));
    }

    /// The content stream: the page's operators, or `encoded` for a page whose text and
    /// runs `write_to` encoded itself, and the end of the clipping paths still in effect.
    fn content_stream(&self, encoded: &[u8]) -> Vec<u8> {
        let mut stream = Vec::new();
        if self.content.iter().any(Content::is_pending) {
            stream.extend_from_slice(encoded);
        } else {
            for piece in &self.content {
                if let Content::Operators(operators) = piece {
                    stream.extend_from_slice(operators);
                }
            }
        }
        for _ in 0..self.clips {
            stream.extend_from_slice(b"Q\n");
        }
        stream
    }
}

impl Content {
    /// Whether the piece is text or a run that has not been encoded yet.
    fn is_pending(&self) -> bool {
        !matches!(self, Self::Operators(_))
    }
}

/// Writes `pieces` of the content of a page whose fonts are `fonts` to `out`, encoding
/// their text and glyph runs with the CIDs of `codes`, which gives CIDs to the glyphs
/// shown for the first time, and says whether some text needed replacement text.
fn encode(pieces: &[Content], fonts: &[Font], codes: &mut FontCodes, out: &mut Vec<u8>) -> bool {
    let mut actual_text = false;
    // Where the codes of each of the page's fonts are, found once: finding them compares
    // the font with the document's, which compares the font data of two fonts loaded
    // from the same bytes.
    let mut entries: Vec<Option<Option<usize>>> = vec![None; fonts.len()];
    for piece in pieces {
        let (font, text) = match piece {
            Content::Operators(operators) => {
                out.extend_from_slice(operators);
                continue;
            }
            Content::Text { font, .. } | Content::Glyphs { font, .. } => (*font, piece),
        };
        // Text and runs are kept only in embedded fonts, which have codes.
        let Some((embedded, entry)) = fonts.get(font).and_then(|of_page| {
            let entry = *entries
                .get_mut(font)?
                .get_or_insert_with(|| codes.entry(of_page));
            Some((of_page.embedded()?, entry?))
        }) else {
            continue;
        };
        let codes = codes.get_mut(entry);
        match text {
            Content::Text { text, glyphs, .. } => actual_text |= show(out, codes, text, glyphs),
            Content::Glyphs { run, .. } => {
                run.record(codes);
                actual_text |= run.write(out, font + 1, embedded, codes);
            }
            Content::Operators(_) => {}
        }
    }
    actual_text
}

/// The CIDs of each embedded font of a document.
#[derive(Clone, Debug, Default)]
struct FontCodes(Vec<(Font, Codes)>);

impl FontCodes {
    /// Where the codes of `font` are, added on its first use; `None` for a standard font.
    fn entry(&mut self, font: &Font) -> Option<usize> {
        let embedded = font.embedded()?;
        match self.0.iter().position(|(known, _)| known == font) {
            Some(index) => Some(index),
            None => {
                self.0.push((font.clone(), Codes::new(embedded.whole)));
                Some(self.0.len() - 1)
            }
        }
    }

    fn get(&self, entry: usize) -> &Codes {
        // reason: entries come from `entry`, and none is ever removed
        #[allow(clippy::indexing_slicing)]
        &self.0[entry].1
    }

    fn get_mut(&mut self, entry: usize) -> &mut Codes {
        // reason: as for `get`
        #[allow(clippy::indexing_slicing)]
        &mut self.0[entry].1
    }
}

/// Writes text in a standard font, `encoded` with one byte a character, with the operators
/// that show it.
fn show_standard(out: &mut Vec<u8>, encoded: &[u8]) {
    // Long text is shown with several strings, each within the 32767 bytes readers have
    // to handle (ISO 32000-1, Annex C).
    let mut pieces = encoded.chunks(MAX_STRING_BYTES).peekable();
    if pieces.peek().is_none() {
        out.extend_from_slice(b"() Tj");
    }
    for (i, piece) in pieces.enumerate() {
        if i > 0 {
            out.push(b'\n');
        }
        push_string(out, piece);
        out.extend_from_slice(b" Tj");
    }
}

/// Fails unless (`x`, `y`) is within -32767 to 32767 pt of the origin.
pub(crate) fn check_position(x: Pt, y: Pt) -> Result<()> {
    let positions = -MAX_POSITION..=MAX_POSITION;
    if positions.contains(&x.0) && positions.contains(&y.0) {
        Ok(())
    } else {
        Err(Error::InvalidPosition { x, y })
    }
}

/// Formats a finite number as a PDF real: at most four decimals, no exponent.
pub(crate) fn number(value: f64) -> String {
    let fixed = format!("{value:.4}");
    match fixed.trim_end_matches('0').trim_end_matches('.') {
        "-0" => "0".to_owned(),
        trimmed => trimmed.to_owned(),
    }
}

/// Appends `bytes` as a PDF literal string (§7.3.4.2). Bytes outside printable ASCII are
/// written as octal escapes, so content streams stay ASCII.
pub(crate) fn push_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'(');
    for &byte in bytes {
        match byte {
            b'(' | b')' | b'\\' => out.extend_from_slice(&[b'\\', byte]),
            b' '..=b'~' => out.push(byte),
            _ => out.extend_from_slice(&[
                b'\\',
                b'0' + (byte >> 6),
                b'0' + ((byte >> 3) & 7),
                b'0' + (byte & 7),
            ]),
        }
    }
    out.push(b')');
}

/// A file that is made, or emptied if there is one at its path, when the first bytes are
/// written to it: a document that cannot be written leaves the file there as it is.
struct NewFile<'a> {
    path: &'a Path,
    file: Option<BufWriter<File>>,
}

impl Write for NewFile<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let file = match &mut self.file {
            Some(file) => file,
            none => none.insert(BufWriter::new(File::create(self.path)?)),
        };
        file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}

/// The PDF that a writer has written so far, if it is all in memory and nothing else.
type InMemory<W> = fn(&mut W) -> Option<&mut Vec<u8>>;

/// Counts the bytes written, and keeps where each object starts for the cross-reference table.
struct CountingWriter<W> {
    inner: W,
    memory: InMemory<W>,
    written: u64,
    /// The offset of each object, the first that of object 1.
    offsets: Vec<u64>,
}

impl<W: Write> CountingWriter<W> {
    /// A writer of a file with objects numbered below `end`.
    fn new((inner, memory): (W, InMemory<W>), end: usize) -> Self {
        Self {
            inner,
            memory,
            written: 0,
            offsets: vec![0; end.saturating_sub(1)],
        }
    }

    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write_all(bytes)?;
        self.written += bytes.len() as u64;
        Ok(())
    }

    /// Keeps that indirect object `id` starts at `offset`.
    fn starts(&mut self, id: usize, at: u64) {
        if let Some(offset) = self.offsets.get_mut(id.saturating_sub(1)) {
            *offset = at;
        }
    }

    /// Writes indirect object `id` with `body`, a dictionary, a stream or `null`.
    fn put_object(&mut self, id: usize, body: &[u8]) -> io::Result<()> {
        self.put_pieces(id, [body])
    }

    /// Writes indirect object `id`, a stream none of whose data is in the PDF already.
    fn put_stream(&mut self, id: usize, stream: &StreamObject<'_>) -> io::Result<()> {
        self.put_pieces(id, stream.pieces())
    }

    fn put_pieces<'a>(
        &mut self,
        id: usize,
        pieces: impl IntoIterator<Item = &'a [u8]>,
    ) -> io::Result<()> {
        self.starts(id, self.written);
        self.put(format!("{id} 0 obj\n").as_bytes())?;
        for piece in pieces {
            self.put(piece)?;
        }
        self.put(b"\nendobj\n")
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::StandardFont;

    fn helvetica() -> Font {
        Font::standard(StandardFont::Helvetica)
    }

    fn hello() -> Document {
        let mut doc = Document::new();
        doc.add_page(PageSize::A4)
            .unwrap()
            .add_text(Pt(72.0), Pt(769.89), &helvetica(), Pt(12.0), "Hello, world")
            .unwrap();
        doc
    }

    /// Shows the bytes line by line, escaping everything outside printable ASCII.
    /// Update with `INSTA_UPDATE=always cargo test` or `cargo insta review`.
    fn readable(bytes: &[u8]) -> String {
        bytes
            .split(|&b| b == b'\n')
            .map(|line| line.escape_ascii().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The literal strings of `content`, decoded: escaped characters and octal codes are
    /// one byte each.
    fn literal_strings(content: &[u8]) -> Vec<Vec<u8>> {
        let mut strings = Vec::new();
        let mut bytes = content.iter().copied();
        while let Some(byte) = bytes.next() {
            if byte != b'(' {
                continue;
            }
            let mut string = Vec::new();
            while let Some(byte) = bytes.next() {
                match byte {
                    b')' => break,
                    b'\\' => match bytes.next().unwrap() {
                        digit @ b'0'..=b'7' => {
                            let rest = [bytes.next().unwrap(), bytes.next().unwrap()];
                            let octal = [digit, rest[0], rest[1]].map(|d| d - b'0');
                            string.push(octal[0] << 6 | octal[1] << 3 | octal[2]);
                        }
                        escaped => string.push(escaped),
                    },
                    _ => string.push(byte),
                }
            }
            strings.push(string);
        }
        strings
    }

    #[test]
    fn shows_long_text_with_strings_readers_handle() {
        // 70,000 characters, some of them escaped in the string: more than the 65,535
        // bytes of a string in PDF 1.4 and the 32,767 of PDF 1.5.
        let text = "ab(c\u{e9}".repeat(14_000);
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        page.add_text(Pt(72.0), Pt(700.0), &helvetica(), Pt(12.0), &text)
            .unwrap();
        page.add_text(Pt(72.0), Pt(680.0), &helvetica(), Pt(12.0), "")
            .unwrap();
        doc.set_compression(Compression::None);
        let pdf = doc.to_bytes().unwrap();
        let content = String::from_utf8_lossy(&pdf);
        let strings = literal_strings(&pdf);
        let lengths: Vec<usize> = strings.iter().map(Vec::len).collect();
        // Three strings for the long text, at the limit, and one for the empty text.
        assert_eq!(lengths, [32767, 32767, 4466, 0]);
        assert_eq!(strings.concat(), helvetica().encode(&text).unwrap());
        assert_eq!(content.matches(" Tj").count(), 4, "{content}");
        assert!(content.contains("680 Td\n() Tj\nET"), "{content}");
    }

    #[test]
    fn writes_a_minimal_pdf() {
        insta::assert_snapshot!(readable(&hello().to_bytes().unwrap()));
    }

    #[test]
    fn writes_a_compressed_pdf() {
        // The same bytes on every platform: CI runs this on Linux, macOS and Windows.
        let text = "Hello, world\n".repeat(10);
        let doc = crate::text_to_pdf(&text, PageSize::A4, &helvetica(), Pt(12.0)).unwrap();
        let pdf = doc.to_bytes().unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("/Filter /FlateDecode"));
        insta::assert_snapshot!(readable(&pdf));
    }

    #[test]
    fn xref_offsets_point_at_their_objects() {
        let mut doc = hello();
        // Enough text on the first page for its content stream to be compressed.
        for line in 0..30 {
            let y = Pt(700.0 - 14.0 * f64::from(line));
            doc.page_mut(0)
                .unwrap()
                .add_text(Pt(72.0), y, &helvetica(), Pt(12.0), "Hello, world")
                .unwrap();
        }
        for _ in 0..2 {
            doc.add_page(PageSize::LETTER)
                .unwrap()
                .add_text(Pt(10.0), Pt(10.0), &helvetica(), Pt(9.5), "(a) \\ b")
                .unwrap();
        }
        let pdf = doc.to_bytes().unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert_eq!(text.matches("/Filter /FlateDecode").count(), 1);

        let startxref: usize = text
            .rsplit_once("startxref\n")
            .and_then(|(_, tail)| tail.lines().next())
            .and_then(|line| line.parse().ok())
            .unwrap();
        assert!(pdf[startxref..].starts_with(b"xref\n0 10\n"));

        let entries = &pdf[startxref + b"xref\n0 10\n".len()..];
        assert!(entries.starts_with(b"0000000000 65535 f\r\n"));
        for object in 1..10 {
            let entry = &entries[object * 20..(object + 1) * 20];
            assert!(entry.ends_with(b" 00000 n\r\n"), "{}", entry.escape_ascii());
            let offset: usize = std::str::from_utf8(&entry[..10]).unwrap().parse().unwrap();
            assert!(
                pdf[offset..].starts_with(format!("{object} 0 obj\n").as_bytes()),
                "object {object} is not at {offset}"
            );
        }
        assert!(entries[10 * 20..].starts_with(b"trailer\n<< /Size 10 /Root 1 0 R >>"));
    }

    #[test]
    fn compressed_content_decompresses_to_the_uncompressed_content() {
        /// The dictionary and data of object 5, the first page's content stream.
        fn content(pdf: &[u8]) -> (String, Vec<u8>) {
            let find = |from: usize, what: &[u8]| {
                from + pdf[from..]
                    .windows(what.len())
                    .position(|w| w == what)
                    .unwrap()
            };
            let dictionary = find(0, b"\n5 0 obj\n") + b"\n5 0 obj\n".len();
            let data = find(dictionary, b"\nstream\n") + b"\nstream\n".len();
            let dictionary = String::from_utf8(pdf[dictionary..data - 8].to_vec()).unwrap();
            let (_, length) = dictionary.split_once("/Length ").unwrap();
            let length: usize = length.split(' ').next().unwrap().parse().unwrap();
            assert!(pdf[data + length..].starts_with(b"\nendstream\nendobj\n"));
            (dictionary, pdf[data..data + length].to_vec())
        }

        let text = "Hello, world\n".repeat(40);
        let mut doc = crate::text_to_pdf(&text, PageSize::A4, &helvetica(), Pt(11.0)).unwrap();
        assert_eq!(doc.compression(), Compression::Flate);
        let compressed = doc.to_bytes().unwrap();
        doc.set_compression(Compression::None);
        let uncompressed = doc.to_bytes().unwrap();

        let (dictionary, data) = content(&compressed);
        assert_eq!(
            dictionary,
            format!("<< /Length {} /Filter /FlateDecode >>", data.len())
        );
        let (dictionary, plain) = content(&uncompressed);
        assert_eq!(dictionary, format!("<< /Length {} >>", plain.len()));
        assert_eq!(
            miniz_oxide::inflate::decompress_to_vec_zlib(&data).unwrap(),
            plain
        );
        assert!(
            data.len() * 5 < plain.len(),
            "{} of {}",
            data.len(),
            plain.len()
        );
        assert!(!String::from_utf8_lossy(&uncompressed).contains("/Filter"));
    }

    #[test]
    fn stream_length_counts_the_content_exactly() {
        let pdf = hello().to_bytes().unwrap();
        let text = String::from_utf8_lossy(&pdf);
        let (_, after) = text.split_once("/Length ").unwrap();
        let (length, after) = after.split_once(" >>\nstream\n").unwrap();
        let length: usize = length.parse().unwrap();
        assert!(after[length..].starts_with("\nendstream\n"));
    }

    #[test]
    fn escapes_strings() {
        let mut out = Vec::new();
        push_string(&mut out, b"a(b)c\\d\x80\xFF\x07");
        assert_eq!(out, b"(a\\(b\\)c\\\\d\\200\\377\\007)");
    }

    #[test]
    fn formats_numbers_without_exponents() {
        assert_eq!(number(0.0), "0");
        assert_eq!(number(-0.00001), "0");
        assert_eq!(number(12.0), "12");
        assert_eq!(number(100.0), "100");
        assert_eq!(number(595.275_590_551), "595.2756");
        assert_eq!(number(-3.5), "-3.5");
        assert_eq!(number(1e-7), "0");
        assert_eq!(number(1e20), "100000000000000000000");
    }

    #[test]
    fn rejects_invalid_page_sizes() {
        let mut doc = Document::new();
        for (w, h) in [
            (2.9, 100.0),
            (100.0, 14400.1),
            (f64::NAN, 100.0),
            (100.0, f64::INFINITY),
        ] {
            let err = doc.add_page(PageSize::new(Pt(w), Pt(h))).unwrap_err();
            assert!(matches!(err, Error::InvalidPageSize { .. }), "{err:?}");
        }
        assert!(doc.add_page(PageSize::new(Pt(3.0), Pt(14400.0))).is_ok());
    }

    #[test]
    fn rejects_invalid_text_arguments_and_leaves_the_page_unchanged() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        for size in [0.0, 0.009, -1.0, 32767.1, 1e39, f64::NAN, f64::INFINITY] {
            let err = page
                .add_text(Pt(0.0), Pt(0.0), &helvetica(), Pt(size), "x")
                .unwrap_err();
            assert!(matches!(err, Error::InvalidFontSize(_)), "{err:?}");
        }
        for (x, y) in [
            (f64::NAN, 0.0),
            (0.0, f64::INFINITY),
            (1e19, 0.0),
            (0.0, -32767.1),
        ] {
            let err = page
                .add_text(Pt(x), Pt(y), &helvetica(), Pt(10.0), "x")
                .unwrap_err();
            assert!(matches!(err, Error::InvalidPosition { .. }), "{err:?}");
        }
        let err = page
            .add_text(Pt(0.0), Pt(0.0), &helvetica(), Pt(10.0), "x\ny")
            .unwrap_err();
        assert!(
            matches!(
                err,
                Error::Unencodable {
                    ch: '\n',
                    offset: 1
                }
            ),
            "{err:?}"
        );
        assert!(page.content.is_empty());
        assert!(page.fonts.is_empty());
    }

    /// The object `id` of `pdf`, from `obj` to `endobj`.
    fn object(pdf: &str, id: usize) -> &str {
        let start = pdf.find(&format!("\n{id} 0 obj\n")).unwrap() + 1;
        let end = start + pdf[start..].find("endobj\n").unwrap();
        &pdf[start..end]
    }

    #[test]
    fn writes_each_font_once_for_the_pages_that_use_it() {
        let mut doc = Document::new();
        doc.add_page(PageSize::A4)
            .unwrap()
            .add_text(Pt(72.0), Pt(700.0), &helvetica(), Pt(12.0), "one")
            .unwrap();
        doc.add_page(PageSize::A4).unwrap();
        let page = doc.add_page(PageSize::A4).unwrap();
        for (y, text) in [(700.0, "three"), (680.0, "again")] {
            page.add_text(Pt(72.0), Pt(y), &helvetica(), Pt(12.0), text)
                .unwrap();
        }
        // Uncompressed, to read the content streams.
        doc.set_compression(Compression::None);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();

        // 1 catalog, 2 page tree, 3 Helvetica, then each page and its content stream.
        assert_eq!(pdf.matches("/Type /Font").count(), 1, "{pdf}");
        assert!(object(&pdf, 3).contains("/BaseFont /Helvetica"), "{pdf}");
        assert!(
            object(&pdf, 2).contains("/Kids [4 0 R 6 0 R 8 0 R]"),
            "{pdf}"
        );
        for page in [4, 8] {
            assert!(
                object(&pdf, page).contains("/Resources << /Font << /F1 3 0 R >> >>"),
                "{pdf}"
            );
        }
        assert!(object(&pdf, 6).contains("/Resources << >>"), "{pdf}");
        assert!(
            object(&pdf, 9).contains(
                "BT\n/F1 12 Tf\n72 700 Td\n(three) Tj\nET\nBT\n/F1 12 Tf\n72 680 Td\n(again) Tj\nET\n"
            ),
            "{pdf}"
        );
    }

    #[test]
    fn a_document_without_text_has_no_font() {
        let mut doc = Document::new();
        doc.add_page(PageSize::A4).unwrap();
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert!(!pdf.contains("/Font"), "{pdf}");
        assert!(
            object(&pdf, 3).contains("/Resources << >> /Contents 4 0 R"),
            "{pdf}"
        );
        assert!(pdf.contains("xref\n0 5\n"), "{pdf}");
    }

    #[test]
    fn accepts_the_extremes_of_the_ranges() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        page.add_text(Pt(-32767.0), Pt(32767.0), &helvetica(), Font::MAX_SIZE, "x")
            .unwrap();
        page.add_text(Pt(0.0), Pt(0.0), &helvetica(), Font::MIN_SIZE, "x")
            .unwrap();
        doc.set_compression(Compression::None);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert!(pdf.contains("/F1 32767 Tf\n-32767 32767 Td"), "{pdf}");
        assert!(pdf.contains("/F1 0.01 Tf\n0 0 Td"), "{pdf}");
    }

    /// The content stream of the only page of `doc`, uncompressed.
    fn content(doc: &mut Document) -> String {
        doc.set_compression(Compression::None);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        let (_, stream) = pdf.split_once("stream\n").unwrap();
        let (content, _) = stream.split_once("\nendstream").unwrap();
        content.to_owned()
    }

    #[test]
    fn fills_and_strokes_paths_in_a_state_of_their_own() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let mut triangle = GraphicsPath::new(Pt(10.0), Pt(20.0));
        triangle.line_to(Pt(30.0), Pt(20.0)).close();
        page.fill_path(&triangle, Color::rgb(255, 0, 0)).unwrap();
        page.stroke_path(
            &GraphicsPath::rect(Pt(1.0), Pt(2.0), Pt(3.0), Pt(4.0)),
            &Stroke::new(Pt(0.5), Color::rgb(0, 0, 255)).with_dash(&[Pt(2.0)], Pt(1.0)),
        )
        .unwrap();
        // Text after the shapes is black again: their colours ended with their Q.
        page.add_text(Pt(72.0), Pt(700.0), &helvetica(), Pt(12.0), "x")
            .unwrap();
        assert_eq!(
            content(&mut doc),
            "q\n1 0 0 rg\n10 20 m\n30 20 l\nh\nf\nQ\n\
             q\n0.5 w\n[2] 1 d\n0 0 1 RG\n1 2 3 4 re\nS\nQ\n\
             BT\n/F1 12 Tf\n72 700 Td\n(x) Tj\nET\n"
        );
    }

    #[test]
    fn fills_and_clips_by_the_rule_of_the_path_and_strokes_without_it() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let path = GraphicsPath::rect(Pt(1.0), Pt(2.0), Pt(3.0), Pt(4.0))
            .with_fill_rule(FillRule::EvenOdd);
        page.push_clip(&path).unwrap();
        page.fill_path(&path, Color::BLACK).unwrap();
        page.stroke_path(&path, &Stroke::new(Pt(1.0), Color::BLACK))
            .unwrap();
        page.pop_clip().unwrap();
        assert_eq!(
            content(&mut doc),
            "q\n1 2 3 4 re\nW* n\nq\n0 0 0 rg\n1 2 3 4 re\nf*\nQ\n\
             q\n1 w\n0 0 0 RG\n1 2 3 4 re\nS\nQ\nQ\n"
        );
    }

    #[test]
    fn clips_until_popped_and_closes_the_rest_at_the_end_of_the_page() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let clip = GraphicsPath::rect(Pt(0.0), Pt(0.0), Pt(100.0), Pt(50.0));
        page.push_clip(&clip).unwrap();
        page.fill_path(&clip, Color::BLACK).unwrap();
        page.pop_clip().unwrap();
        assert!(matches!(page.pop_clip(), Err(Error::NoClip)));
        page.push_clip(&clip).unwrap();
        page.push_clip(&clip).unwrap();
        page.pop_clip().unwrap();
        let content = content(&mut doc);
        assert_eq!(
            content,
            "q\n0 0 100 50 re\nW n\nq\n0 0 0 rg\n0 0 100 50 re\nf\nQ\nQ\n\
             q\n0 0 100 50 re\nW n\nq\n0 0 100 50 re\nW n\nQ\n\
             Q\n"
        );
        // Every q has its Q.
        let operators: Vec<&str> = content.split_whitespace().collect();
        let saves = operators.iter().filter(|&&op| op == "q").count();
        assert_eq!(saves, operators.iter().filter(|&&op| op == "Q").count());
    }

    #[test]
    fn nests_at_most_max_clips_clipping_paths() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let clip = GraphicsPath::rect(Pt(0.0), Pt(0.0), Pt(100.0), Pt(50.0));
        for _ in 0..Page::MAX_CLIPS {
            page.push_clip(&clip).unwrap();
        }
        let before = page.content.len();
        assert!(matches!(page.push_clip(&clip), Err(Error::TooManyClips)));
        assert_eq!(page.content.len(), before);
        // The deepest drawing still fits in the 28 levels every reader nests.
        page.fill_path(&clip, Color::BLACK).unwrap();
        let mut depth: usize = 0;
        let mut deepest = 0;
        for op in content(&mut doc).split_whitespace() {
            match op {
                "q" => depth += 1,
                "Q" => depth -= 1,
                _ => {}
            }
            deepest = deepest.max(depth);
        }
        assert_eq!((deepest, depth), (28, 0));
        assert_eq!(
            Error::TooManyClips.to_string(),
            "more than 27 clipping paths would be in effect at once"
        );
    }

    #[test]
    fn rejects_invalid_shapes_and_leaves_the_page_unchanged() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let far = GraphicsPath::new(Pt(0.0), Pt(40000.0));
        let fine = GraphicsPath::rect(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0));
        let solid = Stroke::new(Pt(1.0), Color::BLACK);
        let position = |result: Result<()>| matches!(result, Err(Error::InvalidPosition { .. }));
        assert!(position(page.fill_path(&far, Color::BLACK)));
        assert!(position(page.stroke_path(&far, &solid)));
        assert!(position(page.push_clip(&far)));
        assert!(matches!(
            page.stroke_path(&fine, &Stroke::new(Pt(-1.0), Color::BLACK)),
            Err(Error::OutOfRange {
                what: "line width",
                ..
            })
        ));
        assert!(matches!(
            page.stroke_path(&fine, &solid.clone().with_dash(&[Pt(0.0)], Pt(0.0))),
            Err(Error::InvalidDash)
        ));
        assert!(page.content.is_empty());
        assert_eq!(page.clips, 0);
        assert_eq!(
            Error::InvalidPosition {
                x: Pt(0.0),
                y: Pt(40000.0)
            }
            .to_string(),
            "position (0, 40000) pt is outside the -32767 to 32767 pt range"
        );
    }

    #[test]
    fn glyph_runs_need_an_embedded_font() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let mut run = GlyphRun::new(&helvetica(), Pt(12.0), Pt(0.0), Pt(0.0));
        run.push_cluster(
            "A",
            [crate::PlacedGlyph::new(
                crate::GlyphId::new(65),
                Pt(0.0),
                Pt(0.0),
            )],
        );
        let err = page.draw_glyphs(&run).unwrap_err();
        assert_eq!(
            err.to_string(),
            "glyphs can be drawn only in an embedded font, and Helvetica is a standard font"
        );
        assert!(page.content.is_empty() && page.fonts.is_empty());
    }

    #[test]
    fn new_errors_are_invalid_arguments() {
        for err in [
            Error::NotEmbedded {
                font: "Helvetica".to_owned(),
            },
            Error::InvalidGlyph {
                glyph: 7,
                font: "F".to_owned(),
            },
            Error::EmptyCluster { cluster: 0 },
            Error::ClusterTooLong {
                cluster: 1,
                units: 20000,
            },
            Error::OutOfRange {
                what: "skew",
                value: 2.0,
                min: -1.0,
                max: 1.0,
            },
            Error::InvalidDash,
            Error::NoClip,
            Error::TooManyClips,
            Error::ForeignPage { page: 2 },
            Error::UnknownDestination {
                name: "a".to_owned(),
                page: 1,
            },
            Error::DuplicateDestination {
                name: "a".to_owned(),
                first: 0,
                second: 1,
            },
        ] {
            let message = err.to_string();
            assert!(
                matches!(
                    officewright_core::Error::from(err),
                    officewright_core::Error::InvalidArgument(m) if m == message
                ),
                "{message}"
            );
        }
    }

    #[test]
    fn draws_each_image_once_for_the_pages_that_use_it() {
        use crate::image::tests::Png;
        let png = Image::from_bytes(Png::new(3, 2, 2, 8).encode()).unwrap();
        // With an alpha channel: an image and its soft mask.
        let alpha = Image::from_bytes(Png::new(2, 2, 6, 8).encode()).unwrap();
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        page.draw_image(&alpha, Pt(10.0), Pt(20.0), Pt(30.0), Pt(40.0))
            .unwrap();
        page.draw_image(&png, Pt(0.5), Pt(0.0), Pt(1.25), Pt(2.0))
            .unwrap();
        page.add_text(Pt(72.0), Pt(700.0), &helvetica(), Pt(12.0), "x")
            .unwrap();
        // The same image, read again, on a second page.
        let again = Image::from_bytes(Png::new(3, 2, 2, 8).encode()).unwrap();
        doc.add_page(PageSize::A4)
            .unwrap()
            .draw_image(&again, Pt(0.0), Pt(0.0), Pt(100.0), Pt(100.0))
            .unwrap();
        doc.set_compression(Compression::None);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        // 1 catalog, 2 page tree, 3 Helvetica, 4 and 6 the pages, 5 and 7 their content,
        // 8 the image with alpha and 9 its mask, 10 the other image.
        assert!(pdf.starts_with("%PDF-1.4\n"));
        assert!(
            object(&pdf, 4).contains(
                "/Resources << /Font << /F1 3 0 R >> /XObject << /Im1 8 0 R /Im2 10 0 R >> >>"
            ),
            "{pdf}"
        );
        assert!(
            object(&pdf, 6).contains("/Resources << /XObject << /Im1 10 0 R >> >>"),
            "{pdf}"
        );
        assert!(
            object(&pdf, 5).contains(
                "q\n30 0 0 40 10 20 cm\n/Im1 Do\nQ\nq\n1.25 0 0 2 0.5 0 cm\n/Im2 Do\nQ\nBT\n"
            ),
            "{pdf}"
        );
        assert!(object(&pdf, 7).contains("q\n100 0 0 100 0 0 cm\n/Im1 Do\nQ\n"));
        assert!(object(&pdf, 8).contains("/SMask 9 0 R"), "{pdf}");
        assert!(object(&pdf, 9).contains("/ColorSpace /DeviceGray"), "{pdf}");
        assert!(object(&pdf, 10).contains("/Predictor 15"), "{pdf}");
        assert_eq!(pdf.matches("/Subtype /Image").count(), 3);
        assert!(pdf.contains("xref\n0 11\n"));
    }

    #[test]
    fn an_image_drawn_twice_on_a_page_is_one_resource() {
        use crate::image::tests::Png;
        let image = Image::from_bytes(Png::new(2, 2, 0, 8).encode()).unwrap();
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        for x in [0.0, 50.0] {
            page.draw_image(&image, Pt(x), Pt(0.0), Pt(10.0), Pt(10.0))
                .unwrap();
        }
        doc.set_compression(Compression::None);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert!(
            object(&pdf, 3).contains("/Resources << /XObject << /Im1 5 0 R >> >>"),
            "{pdf}"
        );
        assert_eq!(pdf.matches("/Im1 Do").count(), 2);
        assert_eq!(pdf.matches("/Subtype /Image").count(), 1);
    }

    #[test]
    fn a_page_drawn_on_again_still_knows_its_images() {
        use crate::image::tests::Png;
        let [one, two] =
            [1, 2].map(|width| Image::from_bytes(Png::new(width, 2, 0, 8).encode()).unwrap());
        let mut doc = Document::new();
        for page in 0..2 {
            doc.add_page(PageSize::A4).unwrap();
            for image in [&one, &two] {
                let page = doc.page_mut(page).unwrap();
                page.draw_image(image, Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0))
                    .unwrap();
            }
        }
        // A new page frees what it takes to look up the images of the one before.
        let kept = |doc: &Document| {
            let pages = doc.pages.iter();
            pages
                .map(|page| page.images.has_numbers())
                .collect::<Vec<_>>()
        };
        assert_eq!(kept(&doc), [false, true]);
        for image in [&two, &one] {
            let page = doc.page_mut(0).unwrap();
            page.draw_image(image, Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0))
                .unwrap();
        }
        // Pages drawn on in turn keep it, so that it is not built again for each image.
        doc.page_mut(1).unwrap();
        assert_eq!(kept(&doc), [true, true]);
        doc.set_compression(Compression::None);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        let drawn: Vec<&str> = pdf.lines().filter(|line| line.ends_with(" Do")).collect();
        assert_eq!(
            drawn,
            [
                "/Im1 Do", "/Im2 Do", "/Im2 Do", "/Im1 Do", "/Im1 Do", "/Im2 Do"
            ]
        );
        assert_eq!(pdf.matches("/Subtype /Image").count(), 2);
    }

    #[test]
    fn sixteen_bit_images_make_the_file_pdf_1_5() {
        use crate::image::tests::Png;
        let mut doc = Document::new();
        let image = Image::from_bytes(Png::new(2, 2, 0, 16).encode()).unwrap();
        doc.add_page(PageSize::A4)
            .unwrap()
            .draw_image(&image, Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0))
            .unwrap();
        assert!(doc.to_bytes().unwrap().starts_with(b"%PDF-1.5\n"));
    }

    #[test]
    fn rejects_image_rectangles_out_of_range_and_leaves_the_page_unchanged() {
        use crate::image::tests::Png;
        let image = Image::from_bytes(Png::new(1, 1, 0, 8).encode()).unwrap();
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let cases = [
            (
                (0.0, 0.0, 0.0, 1.0),
                "image width 0 is outside the 0.01 to 32767 range",
            ),
            (
                (0.0, 0.0, 1.0, -1.0),
                "image height -1 is outside the 0.01 to 32767 range",
            ),
            (
                (0.0, 0.0, f64::NAN, 1.0),
                "image width NaN is outside the 0.01 to 32767 range",
            ),
            (
                (0.0, 0.0, 32767.5, 1.0),
                "image width 32767.5 is outside the 0.01 to 32767 range",
            ),
            (
                (f64::INFINITY, 0.0, 1.0, 1.0),
                "position (inf, 0) pt is outside the -32767 to 32767 pt range",
            ),
            (
                (32767.0, 0.0, 1.0, 1.0),
                "position (32768, 1) pt is outside the -32767 to 32767 pt range",
            ),
            // Wider than high: the far corner is x + width, y + height.
            (
                (32000.0, 0.0, 1000.0, 1.0),
                "position (33000, 1) pt is outside the -32767 to 32767 pt range",
            ),
        ];
        for ((x, y, width, height), message) in cases {
            let err = page
                .draw_image(&image, Pt(x), Pt(y), Pt(width), Pt(height))
                .unwrap_err();
            assert_eq!(err.to_string(), message);
        }
        assert!(page.content.is_empty() && page.images.things().is_empty());
        page.draw_image(&image, Pt(-32767.0), Pt(0.0), Pt(0.01), Pt(32767.0))
            .unwrap();
    }

    #[test]
    fn places_images_by_a_matrix_as_the_cm_operator_takes_it() {
        use crate::image::tests::Png;
        let image = Image::from_bytes(Png::new(2, 1, 0, 8).encode()).unwrap();
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        // A quarter turn, a mirroring, and an eighth of a turn.
        let eighth = 50.0_f64.sqrt();
        for matrix in [
            [0.0, -144.0, 72.0, 0.0, 200.0, 600.0],
            [-144.0, 0.0, 0.0, 72.0, 344.0, 100.0],
            [eighth, eighth, -eighth, eighth, 300.0, 300.0],
        ] {
            page.draw_image_placed(&image, matrix).unwrap();
        }
        doc.set_compression(Compression::None);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        let content = object(&pdf, 4);
        assert!(
            content.contains(
                "q\n0 -144 72 0 200 600 cm\n/Im1 Do\nQ\n\
                 q\n-144 0 0 72 344 100 cm\n/Im1 Do\nQ\n\
                 q\n7.0711 7.0711 -7.0711 7.0711 300 300 cm\n/Im1 Do\nQ\n"
            ),
            "{content}"
        );
        assert_eq!(pdf.matches("/Subtype /Image").count(), 1);
    }

    #[test]
    fn rejects_image_matrices_out_of_range_and_leaves_the_page_unchanged() {
        use crate::image::tests::Png;
        let image = Image::from_bytes(Png::new(1, 1, 0, 8).encode()).unwrap();
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let far = "is outside the -32767 to 32767 pt range";
        let cases = [
            (
                [0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                "image width 0 is outside the 0.01 to 32767 range".to_owned(),
            ),
            (
                [1.0, 0.0, 0.003, 0.004, 0.0, 0.0],
                "image height 0.005 is outside the 0.01 to 32767 range".to_owned(),
            ),
            (
                [f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0],
                "image width NaN is outside the 0.01 to 32767 range".to_owned(),
            ),
            (
                [1.0, 0.0, 0.0, f64::INFINITY, 0.0, 0.0],
                "image height inf is outside the 0.01 to 32767 range".to_owned(),
            ),
            // Each corner past the range on its own.
            (
                [1.0, 0.0, 0.0, 1.0, -32768.0, 5.0],
                format!("position (-32768, 5) pt {far}"),
            ),
            (
                [10.0, 0.0, -20.0, 10.0, 32760.0, 0.0],
                format!("position (32770, 0) pt {far}"),
            ),
            (
                [10.0, -10.0, 0.0, 10.0, 0.0, 32760.0],
                format!("position (0, 32770) pt {far}"),
            ),
            (
                [5.0, 5.0, -5.0, 5.0, 0.0, 32760.0],
                format!("position (0, 32770) pt {far}"),
            ),
            (
                [f64::MAX, 0.0, 0.0, 1.0, 0.0, 0.0],
                format!(
                    "image width {} is outside the 0.01 to 32767 range",
                    f64::MAX
                ),
            ),
            // A short lower side and a long left one that is nearly parallel to it.
            (
                [1.0, 0.0, 1000.0, 1.0, 0.0, 0.0],
                format!(
                    "distance between the sides of an image {} is outside the 0.01 to 32767 range",
                    1.0 / 1000.0_f64.hypot(1.0)
                ),
            ),
            (
                [3.0, 4.0, 6.0, 8.0, 0.0, 0.0],
                "distance between the sides of an image 0 is outside the 0.01 to 32767 range"
                    .to_owned(),
            ),
        ];
        for (matrix, message) in cases {
            let err = page.draw_image_placed(&image, matrix).unwrap_err();
            assert_eq!(err.to_string(), message, "{matrix:?}");
        }
        assert!(page.content.is_empty() && page.images.things().is_empty());
        // The least and the largest sides, turned, are within it, though rounding leaves
        // these a hair less than 0.01 pt apart.
        let turn = |side: f64| (side * 0.2_f64.cos(), side * 0.2_f64.sin());
        let ((a, b), (d, c)) = (turn(30000.0), turn(0.01));
        page.draw_image_placed(&image, [a, b, -c, d, 0.0, 0.0])
            .unwrap();
    }

    #[test]
    fn image_errors_have_their_kinds() {
        let malformed = Error::MalformedImage {
            path: None,
            reason: "x".to_owned(),
        };
        assert!(matches!(
            officewright_core::Error::from(malformed),
            officewright_core::Error::Malformed(m) if m == "image data is damaged: x"
        ));
        let unsupported = Error::UnsupportedImage {
            path: Some("a.gif".into()),
            reason: "y".to_owned(),
        };
        assert!(matches!(
            officewright_core::Error::from(unsupported),
            officewright_core::Error::Unsupported(m) if m == "image a.gif cannot be used: y"
        ));
        for too_large in [
            Error::ImageTooLarge { path: None },
            Error::DecodedImagesTooLarge { path: None },
        ] {
            assert!(matches!(
                officewright_core::Error::from(too_large),
                officewright_core::Error::LimitExceeded(_)
            ));
        }
    }

    #[test]
    fn refuses_to_write_a_document_without_pages() {
        assert!(matches!(Document::new().to_bytes(), Err(Error::NoPages)));
    }

    #[test]
    fn saves_the_same_bytes_as_to_bytes() {
        let dir = std::env::temp_dir().join(format!("officewright-pdf-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hello.pdf");
        hello().save(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), hello().to_bytes().unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn drops_each_image_once_it_is_written() {
        /// Counts the images there still are each time an image's data comes by.
        struct Watch<'a, F>(&'a [F], &'a mut Vec<usize>);

        impl<F: Fn() -> bool> Write for Watch<'_, F> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if bytes.windows(14).any(|found| found == b"/Subtype /Imag") {
                    self.1.push(self.0.iter().filter(|there| there()).count());
                }
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut doc = Document::new();
        let mut images = Vec::new();
        for page in 0..2 {
            let page_of = doc.add_page(PageSize::A4).unwrap();
            // The second image of the first page is the first of the second.
            for shade in page..page + 2 {
                let pixels = crate::Pixels::gray(1, 1, vec![shade]);
                let image = Image::from_pixels(pixels, &mut crate::ImageAllowance::default());
                let image = image.unwrap();
                let side = Pt(10.0);
                page_of
                    .draw_image(&image, Pt(0.0), Pt(0.0), side, side)
                    .unwrap();
                images.push(image.watch());
            }
        }
        let bytes = doc.to_bytes().unwrap();
        assert_eq!(doc.clone().into_bytes_naming_uncut().unwrap().0, bytes);
        let mut left = Vec::new();
        let watch = Watch(&images, &mut left);
        doc.write_dropping((watch, |_| None)).unwrap();
        assert_eq!(left, [3, 2, 1]);
    }

    #[test]
    fn a_document_that_cannot_be_written_leaves_the_file_as_it_is() {
        let dir =
            std::env::temp_dir().join(format!("officewright-pdf-kept-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kept.pdf");
        fs::write(&path, "kept").unwrap();
        assert!(matches!(Document::new().save(&path), Err(Error::NoPages)));
        assert_eq!(fs::read(&path).unwrap(), b"kept");
        // The size limit too, where the images alone pass it.
        let image = |shade: u8| {
            let pixels = crate::Pixels::gray(100, 100, vec![shade; 10_000]);
            Image::from_pixels(pixels, &mut crate::ImageAllowance::default()).unwrap()
        };
        let mut doc = Document::new();
        doc.set_compression(Compression::None);
        let page = doc.add_page(PageSize::A4).unwrap();
        for shade in 0..3 {
            let side = Pt(10.0);
            page.draw_image(&image(shade), Pt(0.0), Pt(0.0), side, side)
                .unwrap();
        }
        let write = |most: u64| {
            let file = NewFile {
                path: &path,
                file: None,
            };
            let (images, page_images) = doc.images();
            doc.write(images, &page_images, (file, |_| None), most)
        };
        assert!(matches!(write(19_999), Err(Error::TooLarge)));
        assert_eq!(fs::read(&path).unwrap(), b"kept");
        // The last image does not count: it may start at the limit, if nothing else is before.
        assert!(matches!(write(20_000), Err(Error::TooLarge)));
        assert!(fs::read(&path).unwrap().starts_with(b"%PDF"));
        write(30_000).unwrap();
        assert_eq!(fs::read(&path).unwrap(), doc.to_bytes().unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn names_the_file_whose_disk_is_full() {
        let error = hello().save("/dev/full").unwrap_err();
        assert!(matches!(error, Error::Write { .. }));
        assert_eq!(error.to_string(), "cannot write /dev/full");
    }

    #[test]
    fn names_the_path_it_cannot_write() {
        let path = std::env::temp_dir().join("officewright-missing-dir/x/out.pdf");
        let err = hello().save(&path).unwrap_err();
        assert_eq!(err.to_string(), format!("cannot write {}", path.display()));
        assert!(std::error::Error::source(&err).is_some());
    }

    /// Checks that the cross-reference table gives where each object starts.
    fn assert_xref_is_right(pdf: &[u8]) {
        let at = pdf.windows(10).rposition(|w| w == b"startxref\n").unwrap() + 10;
        let end = at + pdf[at..].iter().position(|&b| b == b'\n').unwrap();
        let xref: usize = std::str::from_utf8(&pdf[at..end]).unwrap().parse().unwrap();
        let header = pdf[xref..].split(|&b| b == b'\n').nth(1).unwrap();
        let count: usize = std::str::from_utf8(header)
            .unwrap()
            .strip_prefix("0 ")
            .unwrap()
            .parse()
            .unwrap();
        let entries = &pdf[xref + b"xref\n".len() + header.len() + 1..];
        for object in 1..count {
            let entry = &entries[object * 20..object * 20 + 10];
            let offset: usize = std::str::from_utf8(entry).unwrap().parse().unwrap();
            assert!(
                pdf[offset..].starts_with(format!("{object} 0 obj\n").as_bytes()),
                "object {object} is not at {offset}"
            );
        }
    }

    /// Three pages: on the first, a link to a URI and one to a destination of the third,
    /// which also has a destination with a Cyrillic name and a link to it.
    fn linked() -> Document {
        let mut doc = Document::new();
        doc.set_compression(Compression::None);
        let first = doc.add_page(PageSize::A4).unwrap();
        let uri = LinkTarget::Uri("https://example.com/a b/(Ж)".to_owned());
        first
            .add_link(Pt(72.0), Pt(700.0), Pt(120.0), Pt(14.5), &uri)
            .unwrap();
        let appendix = LinkTarget::Destination("Appendix".to_owned());
        first
            .add_link(Pt(72.0), Pt(680.0), Pt(80.0), Pt(14.0), &appendix)
            .unwrap();
        doc.add_page(PageSize::A4).unwrap();
        let third = doc.add_page(PageSize::LETTER).unwrap();
        // Added after the link to it, and before the name that sorts first, "%D0%93…".
        third
            .add_destination("Appendix", Pt(72.0), Pt(770.25))
            .unwrap();
        third.add_destination("Глава", Pt(0.0), Pt(400.0)).unwrap();
        let chapter = LinkTarget::Destination("Глава".to_owned());
        third
            .add_link(Pt(-10.0), Pt(0.0), Pt(20.0), Pt(10.0), &chapter)
            .unwrap();
        doc
    }

    #[test]
    fn writes_links_as_annotations_and_destinations_as_a_name_tree() {
        let pdf = linked().to_bytes().unwrap();
        insta::assert_snapshot!(readable(&pdf));
        assert_xref_is_right(&pdf);
        let pdf = String::from_utf8_lossy(&pdf);
        // No fonts: pages and their contents are 3 to 8, the links 9 to 11, the actions of
        // their three targets 12 to 14 and the name tree 15.
        assert_eq!(
            object(&pdf, 1),
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R /Names << /Dests 15 0 R >> >>\n"
        );
        assert!(object(&pdf, 3).ends_with("/Contents 4 0 R /Annots [9 0 R 10 0 R] >>\n"));
        assert!(object(&pdf, 5).ends_with("/Contents 6 0 R >>\n"));
        assert!(object(&pdf, 7).ends_with("/Contents 8 0 R /Annots [11 0 R] >>\n"));
        assert_eq!(
            object(&pdf, 9),
            "9 0 obj\n<< /Type /Annot /Subtype /Link /Rect [72 700 192 714.5] /Border [0 0 0] \
             /A 12 0 R >>\n"
        );
        assert_eq!(
            object(&pdf, 10),
            "10 0 obj\n<< /Type /Annot /Subtype /Link /Rect [72 680 152 694] /Border [0 0 0] \
             /A 13 0 R >>\n"
        );
        assert_eq!(
            object(&pdf, 11),
            "11 0 obj\n<< /Type /Annot /Subtype /Link /Rect [-10 0 10 10] /Border [0 0 0] \
             /A 14 0 R >>\n"
        );
        assert_eq!(
            object(&pdf, 12),
            "12 0 obj\n<< /S /URI /URI (https://example.com/a%20b/\\(%D0%96\\)) >>\n"
        );
        assert_eq!(object(&pdf, 13), "13 0 obj\n<< /S /GoTo /D (Appendix) >>\n");
        assert_eq!(
            object(&pdf, 14),
            "14 0 obj\n<< /S /GoTo /D (%D0%93%D0%BB%D0%B0%D0%B2%D0%B0) >>\n"
        );
        // Sorted by their bytes, and the root has no limits.
        assert_eq!(
            object(&pdf, 15),
            "15 0 obj\n<< /Names [\n(%D0%93%D0%BB%D0%B0%D0%B2%D0%B0) [7 0 R /XYZ 0 400 null]\n\
             (Appendix) [7 0 R /XYZ 72 770.25 null]\n] >>\n"
        );
    }

    #[test]
    fn writes_no_name_tree_without_destinations() {
        let mut doc = hello();
        let uri = LinkTarget::Uri("https://example.com/".to_owned());
        doc.page_mut(0)
            .unwrap()
            .add_link(Pt(72.0), Pt(769.0), Pt(70.0), Pt(12.0), &uri)
            .unwrap();
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert_eq!(
            object(&pdf, 1),
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\n"
        );
        assert!(object(&pdf, 4).ends_with("/Contents 5 0 R /Annots [6 0 R] >>\n"));
        assert!(object(&pdf, 6).ends_with("/A 7 0 R >>\n"));
        assert_eq!(
            object(&pdf, 7),
            "7 0 obj\n<< /S /URI /URI (https://example.com/) >>\n"
        );
        assert!(!pdf.contains("/Names"));
    }

    #[test]
    fn a_destination_without_links_is_written() {
        let mut doc = hello();
        doc.page_mut(0)
            .unwrap()
            .add_destination("top", Pt(0.0), Pt(841.89))
            .unwrap();
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert!(object(&pdf, 1).contains("/Names << /Dests 6 0 R >>"));
        assert!(!pdf.contains("/Annots"));
        assert_eq!(
            object(&pdf, 6),
            "6 0 obj\n<< /Names [\n(top) [4 0 R /XYZ 0 841.89 null]\n] >>\n"
        );
    }

    #[test]
    fn splits_many_destinations_into_a_tree_of_small_nodes() {
        let mut doc = Document::new();
        doc.set_compression(Compression::None);
        for page in 0..2 {
            let page_ = doc.add_page(PageSize::A4).unwrap();
            // Added out of order: the tree sorts them.
            for i in (0..100).rev() {
                let name = format!("d{:03}", 100 * page + i);
                page_
                    .add_destination(&name, Pt(1.0), Pt(f64::from(i)))
                    .unwrap();
                page_
                    .add_link(
                        Pt(1.0),
                        Pt(1.0),
                        Pt(1.0),
                        Pt(1.0),
                        &LinkTarget::Destination(name),
                    )
                    .unwrap();
            }
        }
        let pdf = doc.to_bytes().unwrap();
        assert_xref_is_right(&pdf);
        let pdf = String::from_utf8_lossy(&pdf);
        let key = |i: usize| format!("d{i:03}");
        // Pages and contents are 3 to 6, the links 7 to 206, their actions 207 to 406, the
        // tree 407 to 411: a root above four leaves of 64, 64, 64 and 8 names.
        assert!(object(&pdf, 1).contains("/Names << /Dests 407 0 R >>"));
        assert_eq!(
            object(&pdf, 407),
            "407 0 obj\n<< /Kids [408 0 R 409 0 R 410 0 R 411 0 R] >>\n"
        );
        for (leaf, names) in [0..64, 64..128, 128..192, 192..200].into_iter().enumerate() {
            let node = object(&pdf, 408 + leaf);
            let listed: Vec<&str> = node.lines().filter(|line| line.starts_with('(')).collect();
            assert_eq!(listed.len(), names.len());
            for (line, i) in listed.iter().zip(names.clone()) {
                let page = 3 + 2 * (i / 100);
                assert_eq!(
                    *line,
                    format!("({}) [{page} 0 R /XYZ 1 {} null]", key(i), i % 100)
                );
            }
            assert!(node.ends_with(&format!(
                "] /Limits [({}) ({})] >>\n",
                key(names.start),
                key(names.end - 1)
            )));
        }
    }

    #[test]
    fn sorts_names_the_same_as_bytes_and_as_text() {
        // Names whose UTF-8 forms sort otherwise than their keys, among them a character
        // from U+E000 to U+FFFF and one outside the BMP.
        let names = [
            "Zeta",
            "Résumé",
            "_Toc123",
            "Éclair",
            "\u{FB00}",
            "\u{1F600}x",
            "100%",
        ];
        let mut doc = Document::new();
        doc.set_compression(Compression::None);
        let page = doc.add_page(PageSize::A4).unwrap();
        for name in names {
            page.add_destination(name, Pt(0.0), Pt(0.0)).unwrap();
            let target = LinkTarget::Destination(name.to_owned());
            page.add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &target)
                .unwrap();
        }
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        // The links are 5 to 11, their actions 12 to 18 and the name tree 19.
        let keys: Vec<&str> = object(&pdf, 19)
            .lines()
            .filter_map(|line| line.strip_prefix('(')?.split_once(") ["))
            .map(|(key, _)| key)
            .collect();
        assert_eq!(
            keys,
            [
                "%C3%89clair",
                "%EF%AC%80",
                "%F0%9F%98%80x",
                "100%25",
                "R%C3%A9sum%C3%A9",
                "Zeta",
                "_Toc123",
            ]
        );
        // Each link's action names its destination by the same key.
        let keys = ["Zeta", "R%C3%A9sum%C3%A9", "_Toc123", "%C3%89clair"];
        for (link, key) in (5..12).zip(keys) {
            assert!(object(&pdf, link).ends_with(&format!("/A {} 0 R >>\n", link + 7)));
            assert!(object(&pdf, link + 7).ends_with(&format!("/D ({key}) >>\n")));
        }
    }

    #[test]
    fn escapes_the_delimiters_of_a_string_in_keys() {
        let names = ["a)b", "c(d", "e\\f"];
        let mut doc = Document::new();
        doc.set_compression(Compression::None);
        let page = doc.add_page(PageSize::A4).unwrap();
        for name in names {
            page.add_destination(name, Pt(0.0), Pt(0.0)).unwrap();
            let target = LinkTarget::Destination(name.to_owned());
            page.add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &target)
                .unwrap();
        }
        let pdf = doc.to_bytes().unwrap();
        assert_xref_is_right(&pdf);
        let pdf = String::from_utf8_lossy(&pdf).into_owned();
        // The links are 5 to 7, their actions 8 to 10 and the name tree 11.
        for (link, key) in (5..8).zip([r"a\)b", r"c\(d", r"e\\f"]) {
            assert!(object(&pdf, link).ends_with(&format!("/A {} 0 R >>\n", link + 3)));
            assert!(object(&pdf, link + 3).ends_with(&format!("/D ({key}) >>\n")));
        }
        assert_eq!(
            object(&pdf, 11),
            "11 0 obj\n<< /Names [\n(a\\)b) [3 0 R /XYZ 0 0 null]\n(c\\(d) [3 0 R /XYZ 0 0 null]\n\
             (e\\\\f) [3 0 R /XYZ 0 0 null]\n] >>\n"
        );
    }

    #[test]
    fn links_of_one_target_share_one_action_on_every_page() {
        // A link over three lines of two pages, another's between, and one more box of it
        // added to the first page after the second was handed out.
        let mut doc = Document::new();
        doc.set_compression(Compression::None);
        let site = LinkTarget::Uri("https://example.com/long".to_owned());
        let top = LinkTarget::Destination("top".to_owned());
        let first = doc.add_page(PageSize::A4).unwrap();
        first.add_destination("top", Pt(0.0), Pt(800.0)).unwrap();
        first
            .add_link(Pt(0.0), Pt(100.0), Pt(10.0), Pt(10.0), &site)
            .unwrap();
        first
            .add_link(Pt(0.0), Pt(80.0), Pt(10.0), Pt(10.0), &top)
            .unwrap();
        first
            .add_link(Pt(0.0), Pt(60.0), Pt(10.0), Pt(10.0), &site)
            .unwrap();
        doc.add_page(PageSize::A4)
            .unwrap()
            .add_link(Pt(0.0), Pt(800.0), Pt(10.0), Pt(10.0), &site)
            .unwrap();
        doc.page_mut(0)
            .unwrap()
            .add_link(Pt(0.0), Pt(40.0), Pt(10.0), Pt(10.0), &site)
            .unwrap();
        // The links keep one target, each, on both pages.
        let targets: Vec<*const Target> = doc
            .pages
            .iter()
            .flat_map(|page| &page.links)
            .map(|link| std::ptr::from_ref(link.target()))
            .collect();
        assert_eq!(targets.len(), 5);
        let site_target = targets[0];
        assert_eq!(
            targets,
            [
                site_target,
                targets[1],
                site_target,
                site_target,
                site_target
            ]
        );
        assert_ne!(targets[1], site_target);
        // And the file writes each target once: pages and contents are 3 to 6, the links 7
        // to 10 on the first page and 11 on the second, the two actions 12 and 13.
        let pdf = doc.to_bytes().unwrap();
        assert_xref_is_right(&pdf);
        let pdf = String::from_utf8_lossy(&pdf);
        for (link, action) in [(7, 12), (8, 13), (9, 12), (10, 12), (11, 12)] {
            assert!(object(&pdf, link).ends_with(&format!("/A {action} 0 R >>\n")));
        }
        assert_eq!(
            object(&pdf, 12),
            "12 0 obj\n<< /S /URI /URI (https://example.com/long) >>\n"
        );
        assert_eq!(object(&pdf, 13), "13 0 obj\n<< /S /GoTo /D (top) >>\n");
        assert_eq!(pdf.matches("example.com/long").count(), 1);
    }

    #[test]
    fn links_asked_in_turn_share_targets_that_need_encoding() {
        // Two links over several lines whose boxes come in turn, with a space, "%" and a
        // character outside ASCII: each target is kept once, whichever was asked last.
        let site = LinkTarget::Uri("https://example.com/a b%20c/Ж".to_owned());
        let place = LinkTarget::Destination("Глава 2 (100%)".to_owned());
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        page.add_destination("Глава 2 (100%)", Pt(0.0), Pt(800.0))
            .unwrap();
        for line in 0..6 {
            let target = if line % 2 == 0 { &site } else { &place };
            let y = 700.0 - 20.0 * f64::from(line);
            page.add_link(Pt(0.0), Pt(y), Pt(10.0), Pt(10.0), target)
                .unwrap();
        }
        let targets: Vec<*const Target> = doc.pages[0]
            .links
            .iter()
            .map(|link| std::ptr::from_ref(link.target()))
            .collect();
        for (i, target) in targets.iter().enumerate() {
            assert_eq!(*target, targets[i % 2], "link {i}");
        }
        assert_ne!(targets[0], targets[1]);
    }

    #[test]
    fn a_page_put_into_another_document_keeps_the_targets_of_its_links() {
        // The page handed out last keeps the document's checked targets; swapped into
        // another document, each document still writes its own links' targets.
        let site = LinkTarget::Uri("https://example.com/".to_owned());
        let other = LinkTarget::Uri("https://example.org/".to_owned());
        let mut first = Document::new();
        first
            .add_page(PageSize::A4)
            .unwrap()
            .add_link(Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0), &site)
            .unwrap();
        let mut second = Document::new();
        second
            .add_page(PageSize::A4)
            .unwrap()
            .add_link(Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0), &other)
            .unwrap();
        std::mem::swap(first.page_mut(0).unwrap(), second.page_mut(0).unwrap());
        for (doc, target) in [(&mut first, &site), (&mut second, &other)] {
            doc.page_mut(0)
                .unwrap()
                .add_link(Pt(0.0), Pt(20.0), Pt(10.0), Pt(10.0), target)
                .unwrap();
        }
        let first = String::from_utf8_lossy(&first.to_bytes().unwrap()).into_owned();
        let second = String::from_utf8_lossy(&second.to_bytes().unwrap()).into_owned();
        // Each document now has a link of each target, and writes each target once.
        for pdf in [&first, &second] {
            assert_eq!(
                pdf.matches("/URI (https://example.com/)").count(),
                1,
                "{pdf}"
            );
            assert_eq!(
                pdf.matches("/URI (https://example.org/)").count(),
                1,
                "{pdf}"
            );
        }
    }

    #[test]
    fn a_target_is_written_once_for_links_that_came_from_two_documents() {
        // The second page comes from another document whose link goes where the first
        // page's does: the two links were checked apart, and the file writes their
        // target once all the same.
        let site = LinkTarget::Uri("https://example.com/".to_owned());
        let mut doc = Document::new();
        doc.add_page(PageSize::A4)
            .unwrap()
            .add_link(Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0), &site)
            .unwrap();
        doc.add_page(PageSize::A4).unwrap();
        let mut other = Document::new();
        other
            .add_page(PageSize::A4)
            .unwrap()
            .add_link(Pt(0.0), Pt(20.0), Pt(10.0), Pt(10.0), &site)
            .unwrap();
        std::mem::swap(doc.page_mut(1).unwrap(), other.page_mut(0).unwrap());
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert_eq!(
            pdf.matches("/URI (https://example.com/)").count(),
            1,
            "{pdf}"
        );
        assert_eq!(pdf.matches("/A ").count(), 2, "{pdf}");
    }

    #[test]
    fn links_to_a_checked_target_share_it_and_the_file_finds_it_once() {
        // 3,000 links over two pages to one checked URI, then one to a URI checked
        // separately that equals it, and 1,000 on both pages to a checked destination.
        let mut doc = Document::new();
        doc.set_compression(Compression::None);
        let site = LinkTarget::Uri("https://example.com/long".to_owned());
        let checked = site.check().unwrap();
        let top = LinkTarget::Destination("top".to_owned()).check().unwrap();
        for _ in 0..2 {
            let page = doc.add_page(PageSize::A4).unwrap();
            for line in 0..1_500 {
                let y = Pt(f64::from(line) / 2.0);
                page.add_checked_link(Pt(0.0), y, Pt(10.0), Pt(10.0), &checked)
                    .unwrap();
            }
        }
        let last = doc.page_mut(1).unwrap();
        last.add_destination("top", Pt(0.0), Pt(800.0)).unwrap();
        last.add_checked_link(Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0), &site.check().unwrap())
            .unwrap();
        for _ in 0..500 {
            last.add_checked_link(Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0), &top)
                .unwrap();
        }
        let first = doc.page_mut(0).unwrap();
        for _ in 0..500 {
            first
                .add_checked_link(Pt(0.0), Pt(0.0), Pt(10.0), Pt(10.0), &top)
                .unwrap();
        }
        // Every link of the first target keeps that one.
        let shared: std::collections::HashSet<*const Target> = doc
            .pages
            .iter()
            .flat_map(|page| page.links.iter().take(1_500))
            .map(Link::shared_target)
            .collect();
        assert_eq!(shared.len(), 1);
        // Checks of one target are equal, as are equal checks, and print without the
        // bytes.
        assert_eq!(checked, checked.clone());
        assert_eq!(checked, site.check().unwrap());
        assert_ne!(checked, top);
        assert_eq!(
            format!("{checked:?}"),
            "CheckedLinkTarget { kind: \"uri\", bytes: 24 }"
        );
        assert_eq!(
            format!("{top:?}"),
            "CheckedLinkTarget { kind: \"destination\", bytes: 3 }"
        );
        // The file writes the URI once, and finds an action by hashing a target only for
        // the three that the links do not share: the first, the equal URI and "top", whose
        // name it looks up once among the destinations.
        let hashed = TARGETS_HASHED.with(std::cell::Cell::get);
        let looked_up = crate::link::DESTINATIONS_LOOKED_UP.with(std::cell::Cell::get);
        let pdf = doc.to_bytes().unwrap();
        assert_eq!(TARGETS_HASHED.with(std::cell::Cell::get) - hashed, 3);
        assert_eq!(
            crate::link::DESTINATIONS_LOOKED_UP.with(std::cell::Cell::get) - looked_up,
            1
        );
        assert_xref_is_right(&pdf);
        let pdf = String::from_utf8_lossy(&pdf);
        assert_eq!(pdf.matches("/Subtype /Link").count(), 4_001);
        assert_eq!(pdf.matches("example.com/long").count(), 1);
        assert_eq!(pdf.matches("<< /S /GoTo /D (top) >>").count(), 1);
    }

    #[test]
    fn a_checked_link_is_refused_where_a_link_is() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let site = LinkTarget::Uri("https://example.com/".to_owned())
            .check()
            .unwrap();
        let narrow = page
            .add_checked_link(Pt(0.0), Pt(0.0), Pt(0.001), Pt(1.0), &site)
            .unwrap_err();
        assert!(
            matches!(
                narrow,
                Error::OutOfRange {
                    what: "link width",
                    ..
                }
            ),
            "{narrow}"
        );
        let outside = page
            .add_checked_link(Pt(40000.0), Pt(0.0), Pt(1.0), Pt(1.0), &site)
            .unwrap_err();
        assert!(
            matches!(outside, Error::InvalidPosition { .. }),
            "{outside}"
        );
        for _ in 0..MAX_LINKS {
            page.add_checked_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &site)
                .unwrap();
        }
        let full = page
            .add_checked_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &site)
            .unwrap_err();
        assert_eq!(
            full.to_string(),
            "number of links on the page 8192 is outside the 0 to 8191 range"
        );
        assert_eq!(page.links.len(), MAX_LINKS);
        // A target is refused when it is checked, as add_link refuses it.
        let long = LinkTarget::Uri("a".repeat(32_768)).check().unwrap_err();
        assert!(matches!(long, Error::OutOfRange { .. }), "{long}");
        assert!(LinkTarget::Destination(String::new()).check().is_err());
    }

    #[test]
    fn a_page_has_at_most_max_links_links() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let site = LinkTarget::Uri("https://example.com/".to_owned());
        for _ in 0..MAX_LINKS {
            page.add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &site)
                .unwrap();
        }
        let err = page
            .add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &site)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "number of links on the page 8192 is outside the 0 to 8191 range"
        );
        assert_eq!(page.links.len(), 8191);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert_eq!(pdf.matches("/Subtype /Link").count(), 8191);
    }

    #[test]
    fn refuses_links_to_unknown_names_and_names_two_destinations_share() {
        let refused = |doc: &Document| {
            let mut out = Vec::new();
            let err = doc.write_to(&mut out).unwrap_err();
            assert!(out.is_empty());
            err
        };
        let mut doc = linked();
        // Names are compared exactly.
        let other = LinkTarget::Destination("appendix".to_owned());
        doc.page_mut(1)
            .unwrap()
            .add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &other)
            .unwrap();
        let err = refused(&doc);
        assert!(matches!(&err, Error::UnknownDestination { name, page: 1 } if name == "appendix"));
        assert_eq!(
            err.to_string(),
            "a link on the page at index 1 goes to the destination \"appendix\", which no page \
             adds"
        );
        // A name outside ASCII is named as it was given.
        let mut doc = linked();
        let unknown = LinkTarget::Destination("Глава 2 (100%)".to_owned());
        doc.page_mut(2)
            .unwrap()
            .add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &unknown)
            .unwrap();
        let err = refused(&doc);
        assert!(
            matches!(&err, Error::UnknownDestination { name, page: 2 } if name == "Глава 2 (100%)"),
            "{err}"
        );

        let mut doc = linked();
        doc.page_mut(0)
            .unwrap()
            .add_destination("Глава", Pt(0.0), Pt(0.0))
            .unwrap();
        let err = refused(&doc);
        assert!(matches!(
            &err,
            Error::DuplicateDestination { name, first: 0, second: 2 } if name == "Глава"
        ));
        assert_eq!(
            err.to_string(),
            "the pages at index 0 and 2 both add a destination named \"Глава\""
        );

        let mut doc = linked();
        doc.page_mut(2)
            .unwrap()
            .add_destination("Appendix", Pt(0.0), Pt(0.0))
            .unwrap();
        assert_eq!(
            refused(&doc).to_string(),
            "the page at index 2 adds two destinations named \"Appendix\""
        );
    }

    #[test]
    fn rejects_invalid_links_and_destinations_and_leaves_the_page_unchanged() {
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        let uri = |text: &str| LinkTarget::Uri(text.to_owned());
        let site = uri("https://example.com/");
        let out_of_range = |result: Result<()>, expected: &str, length: f64| match result {
            Err(Error::OutOfRange { what, value, .. }) => {
                assert_eq!((what, value), (expected, length));
            }
            other => panic!("{other:?}"),
        };
        let position = |result: Result<()>| {
            assert!(
                matches!(result, Err(Error::InvalidPosition { .. })),
                "{result:?}"
            );
        };
        out_of_range(
            page.add_link(Pt(0.0), Pt(0.0), Pt(0.009), Pt(1.0), &site),
            "link width",
            0.009,
        );
        out_of_range(
            page.add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(32768.0), &site),
            "link height",
            32768.0,
        );
        assert!(matches!(
            page.add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(f64::NAN), &site),
            Err(Error::OutOfRange { what: "link height", value, .. }) if value.is_nan()
        ));
        position(page.add_link(Pt(-32768.0), Pt(0.0), Pt(1.0), Pt(1.0), &site));
        position(page.add_link(Pt(32766.5), Pt(0.0), Pt(1.0), Pt(1.0), &site));
        position(page.add_link(Pt(0.0), Pt(32767.0), Pt(1.0), Pt(0.01), &site));
        out_of_range(
            page.add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &uri("")),
            "URI length in bytes",
            0.0,
        );
        // Each "é" is written as "%C3%A9".
        out_of_range(
            page.add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &uri(&"é".repeat(5462))),
            "URI length in bytes",
            32772.0,
        );
        let unnamed = LinkTarget::Destination(String::new());
        out_of_range(
            page.add_link(Pt(0.0), Pt(0.0), Pt(1.0), Pt(1.0), &unnamed),
            "destination name length in bytes",
            0.0,
        );
        position(page.add_destination("a", Pt(0.0), Pt(40000.0)));
        out_of_range(
            page.add_destination("", Pt(0.0), Pt(0.0)),
            "destination name length in bytes",
            0.0,
        );
        assert!(page.links.is_empty() && page.destinations.is_empty());
    }

    #[test]
    fn accepts_the_extremes_of_links_and_destinations() {
        let mut doc = Document::new();
        doc.set_compression(Compression::None);
        let page = doc.add_page(PageSize::A4).unwrap();
        let longest = LinkTarget::Uri("é".repeat(5461));
        page.add_link(Pt(-32767.0), Pt(-32767.0), Pt(0.01), Pt(0.01), &longest)
            .unwrap();
        let name = "a".repeat(32767);
        let target = LinkTarget::Destination(name.clone());
        page.add_link(Pt(0.0), Pt(0.0), Pt(32767.0), Pt(32767.0), &target)
            .unwrap();
        page.add_destination(&name, Pt(32767.0), Pt(-32767.0))
            .unwrap();
        let pdf = doc.to_bytes().unwrap();
        assert_xref_is_right(&pdf);
        let pdf = String::from_utf8_lossy(&pdf);
        assert!(object(&pdf, 5).starts_with(
            "5 0 obj\n<< /Type /Annot /Subtype /Link /Rect [-32767 -32767 -32766.99 -32766.99]"
        ));
        assert!(object(&pdf, 6).contains("/Rect [0 0 32767 32767]"));
        assert!(object(&pdf, 7).starts_with("7 0 obj\n<< /S /URI /URI (%C3%A9%C3%A9"));
        assert!(object(&pdf, 8).starts_with("8 0 obj\n<< /S /GoTo /D (aaaa"));
        assert!(object(&pdf, 9).ends_with(" [3 0 R /XYZ 32767 -32767 null]\n] >>\n"));
    }
}
