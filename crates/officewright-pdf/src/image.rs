//! Raster images: JPEG files passed through with the DCTDecode filter, and PNG files passed
//! through with the PNG predictors of the FlateDecode filter where PDF can show their colours as
//! they are, taken apart or decoded otherwise (ISO 32000-1, 8.9 and 7.4.4.4). Of either only
//! what draws the picture goes into the PDF, and nothing else that its file holds.

use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fmt, fs};

use miniz_oxide::inflate::core::inflate_flags::{
    TINFL_FLAG_HAS_MORE_INPUT, TINFL_FLAG_PARSE_ZLIB_HEADER, TINFL_FLAG_STOP_ON_BLOCK_BOUNDARY,
    TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
};
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};
use miniz_oxide::inflate::{DecompressError, TINFLStatus};

use crate::blocks::SideBySide;
use crate::document::number;
use crate::parts::{
    ByRows, Cut, CutAllowance, CutPlane, Cuts, Files, ImagePart, PixelRows, Reading, Turn, Uncut,
};
use crate::pixels::Pixels;
use crate::planes::{Rows, unfiltered_rows};
use crate::stream::{Kept, StreamObject};
use crate::{Compression, Error, Result, jpeg};

/// The most bytes of pixel data a PNG may have once decompressed, and once decoded: 256
/// MiB, room for an RGBA image of 67 million pixels while a document stays well within a
/// gigabyte of memory.
pub(crate) const MAX_PNG_DATA: u64 = 1 << 28;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_SIGNATURE: &[u8] = b"\xFF\xD8";

/// The grey of the pixel in the place of a part that is not cut, that of the boxes the layout
/// draws for pictures it cannot draw.
const UNCUT_GREY: u8 = 0xC0;

/// A raster image to draw on pages with [`Page::draw_image`](crate::Page::draw_image): a
/// JPEG or PNG file, or pixels ([`from_pixels`](Self::from_pixels)).
///
/// The coded picture of a JPEG file goes into the PDF as it is, and so does that of a PNG file
/// whenever PDF can show it unchanged: greyscale, colour or palette images without interlacing,
/// with no transparency or with fully transparent palette entries that form one range. Any other
/// transparency becomes a soft mask. Files with an alpha channel, whose samples are parted
/// into colours and mask, and interlaced ones, which are decoded, are reduced from 16 bits a
/// sample to 8.
///
/// What a file holds beside its picture stays out of the PDF: EXIF data with the place, the
/// author and the camera, other metadata, thumbnails, comments, further images and any bytes
/// after the picture, and the rows of a PNG file below the height it gives.
///
/// Colour profiles and gamma are ignored, as Word's PDF export ignores them; colours are
/// written as sRGB device colours.
///
/// Cloning is cheap: the image data is shared. Two images are equal if they were read
/// from the same data or made of the same pixels, and a document embeds each image once
/// however often it is drawn. An `Image` is `Send` and `Sync`.
///
/// One of the drawing primitives the layout engine paints with: public, but exempt from
/// semantic versioning until officewright 1.0 (feature `unstable-drawing`).
///
/// ```
/// use officewright_pdf::{Document, Image, PageSize, Pt};
///
/// // A 1 × 1 PNG with one red pixel.
/// let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0\x90wS\xde\
///     \0\0\0\x0cIDATx\xdac\xf8\xcf\xc0\0\0\x03\x01\x01\0\xf7\x03AC\
///     \0\0\0\0IEND\xaeB`\x82";
/// let image = Image::from_bytes(&png[..])?;
/// assert_eq!((image.width(), image.height()), (1, 1));
///
/// let mut doc = Document::new();
/// doc.add_page(PageSize::A4)?
///     .draw_image(&image, Pt(72.0), Pt(600.0), Pt(144.0), Pt(144.0))?;
/// # Ok::<(), officewright_pdf::Error>(())
/// ```
#[derive(Clone)]
pub struct Image {
    inner: Arc<Inner>,
}

/// Shows the image's size, encoding and the length of its file, not the file's bytes.
impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        let (one, other) = (&self.inner, &other.inner);
        Arc::ptr_eq(one, other)
            || one.part == other.part && one.source == other.source && one.same_pixels(other)
    }
}

impl Eq for Image {}

/// Takes no longer for a long file than for a short one: the file was hashed as it was read.
impl Hash for Image {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.inner.digest, self.inner.part).hash(state);
    }
}

/// A hash of `data`, the same in every run.
fn digest(data: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    data.hash(&mut hasher);
    hasher.finish()
}

struct Inner {
    /// The file, which tells images apart; empty for one made of pixels
    /// ([`Image::from_pixels`]), whose pixels do.
    source: Arc<[u8]>,
    /// A hash of the file, or of the pixels of an image made of them.
    digest: u64,
    /// The part of the file's image that this is; `None` for the whole of it.
    part: Option<ImagePart>,
    width: u32,
    height: u32,
    encoding: Encoding,
}

impl Inner {
    /// Whether an image of the same file shows the same as this one: it does unless both are
    /// made of pixels, which are then compared.
    fn same_pixels(&self, other: &Self) -> bool {
        match (&self.encoding, &other.encoding) {
            (
                Encoding::Decoded {
                    samples,
                    space,
                    alpha,
                },
                Encoding::Decoded {
                    samples: other_samples,
                    space: other_space,
                    alpha: other_alpha,
                },
            ) if self.source.is_empty() => {
                (self.width, self.height) == (other.width, other.height)
                    && (samples, space, alpha) == (other_samples, other_space, other_alpha)
            }
            _ => true,
        }
    }

    /// The image object of the zlib stream of a PNG file, or of rows compressed for the PDF.
    fn png_object<'a>(&'a self, data: &'a PngData, entries: &str) -> StreamObject<'a> {
        let (placed, data) = match data {
            PngData::Compressed(kept) => {
                let (placed, data) = kept.kept();
                (placed, vec![Cow::Borrowed(data)])
            }
            PngData::File(data) => (None, self.in_pieces(data)),
        };
        StreamObject::of_pieces("", entries, placed, data)
    }

    /// The pieces of `data`, taken out of the file, for a stream object.
    fn in_pieces<'a>(&'a self, data: &'a FileData) -> Vec<Cow<'a, [u8]>> {
        data.pieces(&self.source).map(Cow::Borrowed).collect()
    }

    /// The compressed data of a PNG file, joined.
    #[cfg(test)]
    fn png_data(&self, data: &PngData) -> Vec<u8> {
        let pieces = match data {
            PngData::Compressed(kept) => vec![kept.kept().1],
            PngData::File(data) => data.pieces(&self.source).collect(),
        };
        pieces.concat()
    }
}

/// What goes into a PDF of an image file as the file has it: where its pieces are in the file,
/// which is kept anyway, or a copy, once there are more than [`PIECES`](Self::PIECES) and one for
/// each [`BYTES_PER_PIECE`](Self::BYTES_PER_PIECE) of the data read so far.
enum FileData {
    InFile { pieces: Vec<Piece>, length: usize },
    Copied(Vec<u8>),
}

/// A piece of what goes into a PDF of an image file.
enum Piece {
    /// The bytes at this place in the file.
    InFile(Range<usize>),
    /// Bytes that stand for others of the file, or for some that it lacks.
    Instead(&'static [u8]),
}

impl FileData {
    /// The pieces that any file may have, more than a JPEG file with segments to leave out
    /// between all that a program writes: those are small, and come before the coded data.
    const PIECES: usize = 64;

    /// The bytes of data for each piece more that are worth pointing at: a piece takes 24 bytes.
    const BYTES_PER_PIECE: usize = 64;

    fn new() -> Self {
        Self::InFile {
            pieces: Vec::new(),
            length: 0,
        }
    }

    /// The bytes of the data.
    fn len(&self) -> usize {
        match self {
            Self::InFile { length, .. } => *length,
            Self::Copied(data) => data.len(),
        }
    }

    /// The bytes of memory that the data takes beside the file.
    fn held(&self) -> usize {
        match self {
            Self::InFile { pieces, .. } => pieces.len() * size_of::<Piece>(),
            Self::Copied(data) => data.len(),
        }
    }

    /// The data in pieces, those of `file`.
    fn pieces<'a>(&'a self, file: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
        let (copy, pieces) = match self {
            Self::InFile { pieces, .. } => (None, pieces.as_slice()),
            Self::Copied(data) => (Some(data.as_slice()), &[][..]),
        };
        let pieces = pieces.iter().filter_map(|piece| match piece {
            Piece::InFile(place) => file.get(place.clone()),
            Piece::Instead(bytes) => Some(bytes),
        });
        copy.into_iter().chain(pieces)
    }

    /// Adds what is at `place` in `file`: to the piece before it, if it follows that there.
    fn add(&mut self, file: &[u8], place: Range<usize>) {
        if let Self::InFile { pieces, length } = self {
            if let Some(Piece::InFile(last)) = pieces.last_mut() {
                if last.end == place.start {
                    *length += place.len();
                    last.end = place.end;
                    return;
                }
            }
        }
        self.add_piece(file, Piece::InFile(place));
    }

    /// Adds `piece` as one of its own, and copies the data once there are too many.
    fn add_piece(&mut self, file: &[u8], piece: Piece) {
        let bytes = match &piece {
            Piece::InFile(place) => file.get(place.clone()).unwrap_or_default(),
            Piece::Instead(bytes) => bytes,
        };
        if bytes.is_empty() {
            return;
        }
        match self {
            Self::Copied(data) => data.extend_from_slice(bytes),
            Self::InFile { pieces, length } => {
                *length += bytes.len();
                pieces.push(piece);
                if pieces.len() > Self::PIECES + *length / Self::BYTES_PER_PIECE {
                    *self = Self::Copied(self.pieces(file).collect::<Vec<_>>().concat());
                }
            }
        }
    }

    /// Leaves out what is after the first `length` bytes.
    fn truncate(&mut self, length: usize) {
        match self {
            Self::Copied(data) => data.truncate(length),
            Self::InFile {
                pieces,
                length: whole,
            } => {
                let mut left = length;
                pieces.retain_mut(|piece| {
                    let kept = match piece {
                        Piece::InFile(place) => {
                            place.end = place.end.min(place.start.saturating_add(left));
                            place.len()
                        }
                        Piece::Instead(bytes) => {
                            *bytes = bytes.get(..left).unwrap_or(bytes);
                            bytes.len()
                        }
                    };
                    left -= kept;
                    kept > 0
                });
                *whole = length - left;
            }
        }
    }

    /// Gives back the room that more pieces would have had.
    fn shrink_to_fit(&mut self) {
        match self {
            Self::InFile { pieces, .. } => pieces.shrink_to_fit(),
            Self::Copied(data) => data.shrink_to_fit(),
        }
    }
}

/// The zlib stream of the rows of a PNG image.
enum PngData {
    /// That of the file, in its `IDAT` chunks.
    File(FileData),
    /// Rows compressed for the PDF: those of a part, or of a whole image whose stream in the file
    /// does not end with them.
    Compressed(Kept),
}

impl PngData {
    /// The bytes of the zlib stream.
    fn len(&self) -> usize {
        match self {
            Self::File(data) => data.len(),
            Self::Compressed(kept) => kept.kept_len(),
        }
    }
}

impl fmt::Debug for Inner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("bytes", &self.source.len())
            .field("width", &self.width)
            .field("height", &self.height)
            .field("encoding", &self.encoding)
            .finish()
    }
}

/// How an image goes into a PDF.
enum Encoding {
    /// What a decoder needs of a JPEG file, as the file has it ([`read_jpeg`]).
    Jpeg {
        components: u8,
        /// The file has Adobe's `APP14` marker, so its CMYK samples are inverted.
        adobe: bool,
        data: FileData,
    },
    /// A part cut out of a JPEG file, as a file of its own.
    JpegPart {
        components: u8,
        adobe: bool,
        cut: jpeg::Cut,
    },
    /// The filtered rows of a PNG file, compressed, whose filters the PNG predictors undo.
    Png {
        data: PngData,
        space: ColorSpace,
        bits: u8,
        /// The range of palette indices that are fully transparent.
        mask: Option<(u8, u8)>,
        /// The alpha of each pixel, where the file gives a transparent colour or palette
        /// entries that `mask` cannot express.
        alpha: Option<Plane>,
    },
    /// Decoded samples, 8 bits each, and the alpha of each pixel unless all are opaque.
    /// They are kept compressed: a document may show a hundred screenshots of 4 million
    /// pixels each, which would take over a gigabyte until it is written (#834).
    Decoded {
        samples: Plane,
        space: ColorSpace,
        alpha: Option<Plane>,
    },
    /// A part that is cut out of its file each time the document is written, so that no part
    /// waits for that in memory ([`ImageFile::part`]).
    ToCut {
        /// The most objects that the part takes: whether it needs the second shows only once it
        /// is cut.
        objects: usize,
        /// The part has 16 bits a sample.
        deep: bool,
        /// The pixels of the whole image of the file.
        pixels: u64,
    },
}

/// What the parts of an image take from it, besides what is cut out of its rows or its blocks.
enum Format {
    Jpeg {
        components: u8,
        adobe: bool,
    },
    /// The rows of a PNG file as they are.
    Png {
        space: ColorSpace,
        bits: u8,
        mask: Option<(u8, u8)>,
        alpha_bits: u8,
    },
    Decoded {
        space: ColorSpace,
    },
}

impl Format {
    /// How a part goes into a PDF of which `cut` was cut out of the image; `None` if that is
    /// not of this format, or nothing.
    fn of_part(&self, cut: Cut) -> Option<Encoding> {
        let plane = |cut: CutPlane, bits: u8, channels: u8| Plane {
            data: cut.data,
            bits,
            channels: channels.into(),
            filtered: cut.filtered,
        };
        Some(match (self, cut) {
            (&Self::Jpeg { components, adobe }, Cut::Jpeg(cut)) => Encoding::JpegPart {
                components,
                adobe,
                cut,
            },
            (
                Self::Png {
                    space,
                    bits,
                    mask,
                    alpha_bits,
                },
                Cut::Planes { samples, alpha },
            ) => Encoding::Png {
                data: PngData::Compressed(samples?.data),
                space: space.clone(),
                bits: *bits,
                mask: *mask,
                alpha: alpha.map(|alpha| plane(alpha, *alpha_bits, 1)),
            },
            (Self::Decoded { space }, Cut::Planes { samples, alpha }) => Encoding::Decoded {
                samples: plane(samples?, 8, space.components()),
                space: space.clone(),
                alpha: alpha.map(|alpha| plane(alpha, 8, 1)),
            },
            _ => return None,
        })
    }
}

/// What was read of an image file.
struct ReadImage<'t> {
    width: u32,
    height: u32,
    format: Format,
    /// The whole image, if it is one of the parts asked for.
    whole: Option<Encoding>,
    cuts: Cuts<'t>,
}

/// Samples of an image: its colours or its alpha.
#[derive(PartialEq, Hash)]
struct Plane {
    data: Kept,
    /// The bits of a sample: 8, or 1 for an alpha that is all or nothing. Each row begins at
    /// a byte.
    bits: u8,
    /// The samples in a pixel.
    channels: usize,
    /// Whether each row still has its PNG filter, and the byte of its type before it. Then
    /// the data is kept compressed: the filters are undone with Flate only.
    filtered: bool,
}

impl Plane {
    fn new(data: Kept, channels: usize) -> Self {
        Self {
            data,
            bits: 8,
            channels,
            filtered: false,
        }
    }

    /// The plane of `rows` of `width` pixels that are filtered, as [`Rows::plane`] gives
    /// them, for an image whose file has `compressed` bytes of data and of which `taken`
    /// bytes are kept already.
    fn filtered(
        rows: Vec<u8>,
        (width, channels): (usize, usize),
        allowance: &mut ImageAllowance,
        (compressed, taken): (usize, usize),
    ) -> std::result::Result<Self, Problem> {
        let data = allowance.keep(rows, compressed, taken)?;
        if data.is_compressed() {
            return Ok(Self {
                data,
                bits: 8,
                channels,
                filtered: true,
            });
        }
        let rows = data.data().unwrap_or_default();
        let samples = unfiltered(&rows, width, channels);
        let data = allowance.keep(samples, compressed, taken)?;
        Ok(Self::new(data, channels))
    }

    /// The samples of a plane whose rows have `width` pixels.
    fn samples(&self, width: usize) -> Option<Cow<'_, [u8]>> {
        let data = self.data.data()?;
        Some(if self.filtered {
            Cow::Owned(unfiltered(&data, width, self.channels))
        } else {
            data
        })
    }

    /// The image object of the plane, whose rows have `width` pixels.
    fn object(&self, entries: &str, width: usize, compression: Compression) -> StreamObject<'_> {
        if !self.filtered {
            return self.data.stream_object(entries, compression);
        }
        match compression {
            Compression::Flate => {
                let parameters = format!(
                    " /DecodeParms << /Predictor 15 /Colors {} /Columns {width} >>{entries}",
                    self.channels
                );
                self.data.stream_object(&parameters, compression)
            }
            Compression::None => {
                let samples = self.samples(width).unwrap_or_default();
                StreamObject::new("", entries, samples)
            }
        }
    }
}

/// The samples of filtered `rows` of `width` pixels.
fn unfiltered(rows: &[u8], width: usize, channels: usize) -> Vec<u8> {
    let mut samples = Vec::with_capacity(rows.len());
    unfiltered_rows(rows, width * channels, channels, |row| {
        samples.extend_from_slice(row);
        true
    });
    samples
}

impl fmt::Debug for Encoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Jpeg {
                components,
                adobe,
                data,
            } => f
                .debug_struct("Jpeg")
                .field("components", components)
                .field("adobe", adobe)
                .field("data", &data.len())
                .finish(),
            Self::JpegPart {
                components,
                adobe,
                cut,
            } => f
                .debug_struct("JpegPart")
                .field("components", components)
                .field("adobe", adobe)
                .field("bytes", &cut.data.len())
                .field("size", &(cut.width, cut.height))
                .field("before", &(cut.left, cut.top))
                .finish(),
            Self::Png {
                data,
                space,
                bits,
                mask,
                alpha,
            } => f
                .debug_struct("Png")
                .field("data", &data.len())
                .field("space", space)
                .field("bits", bits)
                .field("mask", mask)
                .field("alpha", &alpha.is_some())
                .finish(),
            Self::Decoded {
                samples,
                space,
                alpha,
            } => f
                .debug_struct("Decoded")
                .field("samples", &samples.data.len())
                .field("space", space)
                .field("alpha", &alpha.is_some())
                .finish(),
            Self::ToCut {
                objects,
                deep,
                pixels,
            } => f
                .debug_struct("ToCut")
                .field("objects", objects)
                .field("deep", deep)
                .field("pixels", pixels)
                .finish(),
        }
    }
}

/// The colour space of an image's samples.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ColorSpace {
    Gray,
    Rgb,
    Cmyk,
    /// Indices into a palette of RGB colours, with as many entries as the bit depth can
    /// address.
    Indexed(Vec<u8>),
}

impl ColorSpace {
    /// The number of samples per pixel.
    fn components(&self) -> u8 {
        match self {
            Self::Gray | Self::Indexed(_) => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }

    /// The `/ColorSpace` entry.
    fn entry(&self) -> String {
        match self {
            Self::Gray => "/DeviceGray".to_owned(),
            Self::Rgb => "/DeviceRGB".to_owned(),
            Self::Cmyk => "/DeviceCMYK".to_owned(),
            Self::Indexed(palette) => {
                let hex: String = palette.iter().map(|byte| format!("{byte:02X}")).collect();
                format!("[/Indexed /DeviceRGB {} <{hex}>]", palette.len() / 3 - 1)
            }
        }
    }
}

/// What the images of a document may take over what the size of their files lets expect, in
/// room and in work: one for all the images of a document, given to
/// [`Image::from_bytes_within`], [`Image::from_bytes_with_parts`] and
/// [`Image::from_pixels`].
///
/// The pixels of a PNG file that is interlaced, has an alpha channel or gives a transparency
/// that PDF has no entry for are taken apart, and compressed again, and so are the rows of one
/// whose data goes on after the last. For the files programs write that takes about as much as
/// the file. A file made for it can hold a thousand times
/// as much: its filters turn a few bytes into noise, or its rows repeat at a distance that
/// is out of reach once the pixels are apart. Some such files together would take gigabytes
/// and minutes. An image that needs more room than is left is refused, and uses the rest up,
/// since compressing it that far took the time already; then only images that take no more
/// than their files let expect are read. An image with more pixels than are left is refused
/// before they are read. One whose compressed data has far more blocks than its length lets
/// expect, each of which takes time however little it holds, is refused once they are more
/// than are left.
///
/// Parts cut out of the images take work and room of their own, which an image that is only
/// shown whole needs none of. There is more of both for each byte of the files that parts are
/// cut out of, so that any number of photos can be cropped. A part that needs more than is left
/// is not cut: one of many of a single image, or of a small file with a large image. The parts of
/// an [`ImageFile`] are cut each time a document is written, within an allowance of its own
/// ([`Document::set_image_allowance`](crate::Document::set_image_allowance)). There a file whose
/// whole image is in the document too adds no room: a part of it that is not cut is drawn from
/// that image, which hides nothing. The room gets less where the files and what is written of
/// them come to more than 800 MiB, unless [`with_cutting`](Self::with_cutting) sets it.
///
/// One of the drawing primitives the layout engine paints with: public, but exempt from
/// semantic versioning until officewright 1.0 (feature `unstable-drawing`).
#[derive(Clone, Debug)]
pub struct ImageAllowance {
    /// The bytes that images may still take over [`TIMES`](Self::TIMES) their files.
    left: usize,
    /// The pixels that may still be taken apart over
    /// [`PIXELS_PER_BYTE`](Self::PIXELS_PER_BYTE) of the files.
    pixels: u64,
    /// The blocks of compressed data that PNG files may still have over one for each
    /// [`BYTES_PER_BLOCK`](Self::BYTES_PER_BLOCK) of theirs.
    blocks: usize,
    /// What cutting parts out of the images may still take.
    parts: CutAllowance,
}

impl ImageAllowance {
    /// The bytes of a document unless [`new`](Self::new) sets another number: 32 MiB. Of
    /// the PNG files in the corpora none takes more than a few kilobytes of it, and samples
    /// that hardly compress take some seconds to fill it.
    const DEFAULT: usize = 1 << 25;

    /// How many times the data of its file an image may take before the allowance is
    /// touched.
    const TIMES: usize = 4;

    /// The pixels of a document, as [`Header::work`] counts them. Drawings of a few lines at
    /// 600 dpi and scans in black and white have a hundred and more for each byte of their
    /// files, and a report has dozens of them, which take a third of this. All of it takes
    /// ten to twenty seconds, with what the files' bytes allow beside it.
    const PIXELS: u64 = 1 << 30;

    /// How many pixels for each byte of its file's data an image may have before the
    /// allowance is touched: a screenshot has 10 to 50.
    const PIXELS_PER_BYTE: u64 = 64;

    /// The blocks of a document. Each has tables of its own to set up, which takes two to four
    /// microseconds, and an empty one can be ten bits long (RFC 1951): a file of a megabyte
    /// would take two seconds. Of the PNG files in the corpora none has a thousand more than
    /// its length allows.
    const BLOCKS: usize = 1 << 18;

    /// How many bytes of its file's data an image may have for each block before the allowance
    /// is touched. Programs write blocks of kilobytes, and shorter ones only where they end one
    /// after each row or so.
    const BYTES_PER_BLOCK: usize = 64;

    /// An allowance of `bytes` over four times the data of the files.
    pub fn new(bytes: usize) -> Self {
        Self {
            left: bytes,
            pixels: Self::PIXELS,
            blocks: Self::BLOCKS,
            parts: CutAllowance::default(),
        }
    }

    /// Allows `work` and `room` for cutting parts out of the images
    /// ([`Image::from_bytes_with_parts`]), whatever the size of their files. The work is counted
    /// in tenths of a nanosecond, by what reading a file and cutting parts out of it takes on
    /// the slower cores of a desktop computer of 2024: by the bytes of the file, those of its
    /// rows or its blocks of 8 by 8 samples and how often its scans go over them, and by the
    /// rows, bytes and blocks of the parts. The room is the bytes of the compressed parts.
    #[must_use]
    pub fn with_cutting(mut self, work: u64, room: usize) -> Self {
        self.parts = CutAllowance::fixed(work, room);
        self
    }

    /// Allows `work` and `room` more for each byte of the files that parts are cut out of, in
    /// the units of [`with_cutting`](Self::with_cutting).
    #[must_use]
    pub fn with_cutting_by_byte(mut self, work: u64, room: usize) -> Self {
        self.parts.by_byte = (work, room.saturating_mul(CutAllowance::OF_A_BYTE));
        self
    }

    /// Has about `bytes` of the compressed parts of one file in memory at a time while a document
    /// is written, at least 1, or one part that takes more: the others wait for another reading of
    /// the file.
    /// The rows of a PNG image that take more than `bytes`, as its parts do, are not in memory
    /// together either, unless the image has more than 49,152 rows; its parts are then cut side
    /// by side, and take up to twice `bytes`.
    ///
    /// [`Document::into_bytes_naming_uncut`](crate::Document::into_bytes_naming_uncut) writes
    /// compressed parts to the PDF as they are cut, where they do not count. Up to 64 parts of an
    /// image without an alpha whose rows take more than 8 MiB, or than `bytes`, are cut side by
    /// side there.
    #[must_use]
    pub fn with_held(mut self, bytes: usize) -> Self {
        self.parts.held = bytes.max(1);
        self
    }

    /// Shares the room for parts out among the files ([`CutAllowance::beside`]).
    pub(crate) fn beside(&mut self, files: Files, in_memory: bool) {
        self.parts.beside(files, in_memory);
    }

    /// Begins the parts of a file ([`CutAllowance::begin_file`]).
    pub(crate) fn begin_file(&mut self, by_byte: usize, parts: usize, whole: bool) -> usize {
        self.parts.begin_file(by_byte, parts, whole)
    }

    /// Ends the parts of a file ([`CutAllowance::end_file`]).
    pub(crate) fn end_file(&mut self, others: usize) {
        self.parts.end_file(others);
    }

    /// The room that each byte of a file adds, in parts of a byte.
    pub(crate) fn room_by_byte(&self) -> usize {
        self.parts.by_byte.1
    }

    /// Takes the `pixels` of an image whose file has `compressed` bytes of data, which are
    /// to be taken apart, as [`Header::work`] counts them.
    fn work(&mut self, pixels: u64, compressed: usize) -> std::result::Result<(), Problem> {
        let compressed = u64::try_from(compressed).unwrap_or(u64::MAX);
        let over = pixels.saturating_sub(compressed.saturating_mul(Self::PIXELS_PER_BYTE));
        self.pixels = self
            .pixels
            .checked_sub(over)
            .ok_or(Problem::AllowanceUsedUp)?;
        Ok(())
    }

    /// `samples` as they are kept for an image whose file has `compressed` bytes of data,
    /// and of which `taken` bytes are kept already.
    fn keep(
        &mut self,
        samples: Vec<u8>,
        compressed: usize,
        taken: usize,
    ) -> std::result::Result<Kept, Problem> {
        self.keep_within(compressed, taken, |room| Kept::within(samples, room))
    }

    /// The `rows` of an image whose file has `compressed` bytes of data, compressed, whether or
    /// not that makes them shorter.
    fn compress(&mut self, rows: &[u8], compressed: usize) -> std::result::Result<Kept, Problem> {
        self.keep_within(compressed, 0, |room| Kept::compressed_within(rows, room))
    }

    /// What `keep` makes of the room there is for an image, as [`keep`](Self::keep) says.
    fn keep_within(
        &mut self,
        compressed: usize,
        taken: usize,
        keep: impl FnOnce(usize) -> Option<Kept>,
    ) -> std::result::Result<Kept, Problem> {
        let expected = compressed.saturating_mul(Self::TIMES).saturating_sub(taken);
        let Some(kept) = keep(expected.saturating_add(self.left)) else {
            self.left = 0;
            return Err(Problem::AllowanceUsedUp);
        };
        self.left -= kept.room().saturating_sub(expected).min(self.left);
        Ok(kept)
    }
}

impl Default for ImageAllowance {
    fn default() -> Self {
        Self::new(Self::DEFAULT)
    }
}

impl Image {
    /// Reads a JPEG or PNG file.
    ///
    /// The file is read into memory once; it may change or go away afterwards.
    ///
    /// # Errors
    ///
    /// [`Error::Read`] if the file cannot be read, and the errors of
    /// [`from_bytes`](Self::from_bytes), which name the file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let data = fs::read(path).map_err(|source| Error::Read {
            path: path.to_owned(),
            source,
        })?;
        let mut allowance = ImageAllowance::default();
        Self::read_whole(data.into(), Some(path), &mut allowance)
    }

    /// Reads a JPEG or PNG file in memory.
    ///
    /// # Errors
    ///
    /// - [`Error::UnsupportedImage`] for data in another format, and for JPEG and PNG
    ///   features PDF cannot show: lossless, hierarchical and arithmetic-coded JPEG,
    ///   12-bit JPEG, JPEG with 2 components or a height given only after the first
    ///   scan, PNG with a compression or filter method other than the standard one or
    ///   with a critical chunk this reader does not know.
    /// - [`Error::MalformedImage`] for a damaged file: truncated, with a wrong checksum
    ///   of a critical PNG chunk, missing or invalid headers, or compressed data that
    ///   does not decompress to the size its header gives.
    /// - [`Error::ImageTooLarge`] for a PNG whose pixel data would exceed 256 MiB.
    /// - [`Error::DecodedImagesTooLarge`] for a PNG that needs more than an
    ///   [`ImageAllowance`] of its own.
    pub fn from_bytes(data: impl Into<Arc<[u8]>>) -> Result<Self> {
        Self::from_bytes_within(data, &mut ImageAllowance::default())
    }

    /// Reads a JPEG or PNG file in memory for a document whose decoded images share
    /// `allowance`.
    ///
    /// # Errors
    ///
    /// Those of [`from_bytes`](Self::from_bytes); [`Error::DecodedImagesTooLarge`] is for a
    /// PNG that needs more than is left of `allowance`.
    pub fn from_bytes_within(
        data: impl Into<Arc<[u8]>>,
        allowance: &mut ImageAllowance,
    ) -> Result<Self> {
        Self::read_whole(data.into(), None, allowance)
    }

    /// Reads the parts of a JPEG or PNG file in memory that `parts` names once it gets the
    /// image's width and height, each an image of its own, in their order: a PDF that draws one
    /// holds no other pixel of the file. A part of the image's size is the whole image, as
    /// [`from_bytes_within`](Self::from_bytes_within) reads it; any other is cut out, and keeps the image's colours, bit depth
    /// and transparency, and the whole palette of an image that has one, with the colours of
    /// the rest too. All parts are cut while the image is read, which decompresses it once, or
    /// not at all when no part can be cut.
    ///
    /// A part of a JPEG file is not decoded and encoded again: its blocks of 8 by 8 samples stay
    /// as they are, but those that an edge of the part cuts.
    ///
    /// # Errors
    ///
    /// Those of [`from_bytes_within`](Self::from_bytes_within) if the image cannot be read, and
    /// for a part that is not cut:
    ///
    /// - [`Uncut::Outside`] if it is empty or reaches past the image.
    /// - [`Uncut::Jpeg`] for any part but the whole of a JPEG file that is damaged where the part
    ///   needs it, whose components together have more than ten blocks in an MCU, once what
    ///   divides the blocks of all of them is taken out, or that has several components with
    ///   one identifier and not all of them in one scan.
    /// - [`Uncut::Allowance`] if cutting it takes more than is left of `allowance`, or the rows
    ///   of the image have more than 4 MiB, or the part of a JPEG file has more than about two
    ///   million blocks of 8 by 8 samples (45 million pixels in colour, or 90 million where four
    ///   pixels share a sample of colour), or the image down to the part's end four times that.
    ///
    /// ```
    /// use officewright_pdf::{Image, ImageAllowance, ImagePart, Uncut};
    ///
    /// // A PNG of a red pixel and a green one beside it.
    /// let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x01\x08\x02\0\0\0{@\xe8\xdd\
    ///     \0\0\0\x0fIDATx\xdac\xf8\xcf\xc0\xc0\xf0\x9f\x01\0\x07\xff\x01\xff\xb8\x045\xe0\
    ///     \0\0\0\0IEND\xaeB`\x82";
    /// let mut allowance = ImageAllowance::default();
    /// let parts = Image::from_bytes_with_parts(&png[..], &mut allowance, |width, _| {
    ///     vec![ImagePart::new(0, 0, 1, 1), ImagePart::new(1, 0, width, 1)]
    /// })?;
    /// assert_eq!(parts[0].as_ref().map(|red| (red.width(), red.height())), Ok((1, 1)));
    /// assert_eq!(parts[1], Err(Uncut::Outside));
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    pub fn from_bytes_with_parts(
        data: impl Into<Arc<[u8]>>,
        allowance: &mut ImageAllowance,
        parts: impl FnOnce(u32, u32) -> Vec<ImagePart>,
    ) -> Result<Vec<std::result::Result<Self, Uncut>>> {
        let data = data.into();
        let digest = digest(&data);
        let parts = Self::read(data, digest, None, Turn::ALL, allowance, parts)?;
        // None waits for another reading.
        let parts = parts.into_iter();
        Ok(parts
            .map(|part| part.unwrap_or(Err(Uncut::Allowance)))
            .collect())
    }

    /// Cuts `parts` of one file, which are still to be cut ([`file_to_cut`](Self::file_to_cut)),
    /// out of it in one reading, each an image or why it is not cut; `None` for one that is to
    /// wait for another reading, so that no more than some are in memory at a time. The first
    /// does not wait. `again` tells that the file was read for others before. The blocks of the
    /// parts go to `blocks`, the end of a PDF in memory, if there are any: such a part is only
    /// to be written to that PDF.
    pub(crate) fn cut(
        parts: &[&Self],
        again: bool,
        blocks: Option<&mut SideBySide>,
        allowance: &mut ImageAllowance,
    ) -> Vec<Option<std::result::Result<Self, Uncut>>> {
        let Some(Self { inner }) = parts.first() else {
            return Vec::new();
        };
        let wanted = parts.iter().filter_map(|part| part.inner.part).collect();
        let source = Arc::clone(&inner.source);
        let turn = Turn {
            checked: true,
            again,
            held: allowance.parts.held,
            blocks,
        };
        let cut = Self::read(source, inner.digest, None, turn, allowance, |_, _| wanted);
        cut.unwrap_or_else(|error| {
            let why = match error {
                Error::ImageTooLarge { .. } | Error::DecodedImagesTooLarge { .. } => {
                    Uncut::Allowance
                }
                _ if inner.source.starts_with(PNG_SIGNATURE) => Uncut::Png,
                _ => Uncut::Jpeg,
            };
            vec![Some(Err(why)); parts.len()]
        })
    }

    /// Where the data of the file is in memory that this part is still to be cut out of; `None`
    /// for an image that is ready to be written.
    pub(crate) fn file_to_cut(&self) -> Option<*const u8> {
        matches!(self.inner.encoding, Encoding::ToCut { .. }).then(|| self.inner.source.as_ptr())
    }

    /// The pixels of the whole image that this part is still to be cut out of; `None` for an
    /// image that is ready to be written.
    pub(crate) fn pixels_to_cut(&self) -> Option<u64> {
        match self.inner.encoding {
            Encoding::ToCut { pixels, .. } => Some(pixels),
            _ => None,
        }
    }

    /// The object that draws the part this is into the unit square, clipped out of the image of
    /// its whole file, whose width and height are `whole` and which is the object `id`. `None` if
    /// this is no part.
    pub(crate) fn clipped(&self, whole: (u32, u32), id: usize) -> Option<StreamObject<'static>> {
        self.inner.part.map(|part| clip(part, whole, id))
    }

    /// Where the data of the file is in memory that this is the whole image of; `None` for a
    /// part, and for an image of pixels.
    pub(crate) fn whole_file(&self) -> Option<*const u8> {
        let whole = self.inner.part.is_none() && !self.inner.source.is_empty();
        whole.then(|| self.inner.source.as_ptr())
    }

    /// The bytes of the file of the image.
    pub(crate) fn file_len(&self) -> usize {
        self.inner.source.len()
    }

    /// The bytes that the whole image of a file takes in memory with its file, and those that a
    /// PDF holds of it. What is decoded counts as much as the file.
    pub(crate) fn whole_len(&self) -> (usize, usize) {
        let file = self.file_len();
        match &self.inner.encoding {
            Encoding::Jpeg { data, .. }
            | Encoding::Png {
                data: PngData::File(data),
                ..
            } => (file.saturating_add(data.held()), data.len()),
            Encoding::Png {
                data: PngData::Compressed(rows),
                ..
            } => (file.saturating_add(rows.held()), rows.kept_len()),
            _ => (file, file),
        }
    }

    /// Makes an image of decoded pixels, for a document whose decoded images share
    /// `allowance`. They are kept compressed until the document is written.
    ///
    /// ```
    /// use officewright_pdf::{Image, ImageAllowance, Pixels};
    ///
    /// // A red pixel beside a green one that is half transparent.
    /// let pixels = Pixels::rgb(2, 1, vec![255, 0, 0, 0, 255, 0]).with_alpha(vec![255, 128]);
    /// let image = Image::from_pixels(pixels, &mut ImageAllowance::default())?;
    /// assert_eq!((image.width(), image.height()), (2, 1));
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// - [`Error::MalformedImage`] for an image without pixels, and for another number of
    ///   samples or alphas than its size asks for.
    /// - [`Error::ImageTooLarge`] for more than 256 MiB of samples and alphas, the limit of
    ///   PNG files.
    /// - [`Error::DecodedImagesTooLarge`] for an image that needs more than is left of
    ///   `allowance`.
    pub fn from_pixels(pixels: Pixels, allowance: &mut ImageAllowance) -> Result<Self> {
        let (width, height) = (pixels.width, pixels.height);
        let encoding = encode(pixels, allowance).map_err(|problem| problem.error(None))?;
        let digest = match &encoding {
            Encoding::Decoded {
                samples,
                space,
                alpha,
            } => digest((width, height, samples, space, alpha)),
            _ => 0,
        };
        Ok(Self {
            inner: Arc::new(Inner {
                source: Arc::new([]),
                digest,
                part: None,
                width,
                height,
                encoding,
            }),
        })
    }

    /// The whole image of the file `source`.
    fn read_whole(
        source: Arc<[u8]>,
        path: Option<&Path>,
        allowance: &mut ImageAllowance,
    ) -> Result<Self> {
        let whole = |width, height| vec![ImagePart::new(0, 0, width, height)];
        let digest = digest(&source);
        let mut parts = Self::read(source, digest, path, Turn::ALL, allowance, whole)?;
        let whole = parts.pop().flatten().and_then(std::result::Result::ok);
        whole.ok_or_else(|| Error::UnsupportedImage {
            path: path.map(Path::to_owned),
            reason: "it has no pixels".to_owned(),
        })
    }

    /// The parts that `parts` names of the image of the file `source`, whose hash is `digest`,
    /// in one reading; `None` for one that waits for another.
    fn read(
        source: Arc<[u8]>,
        digest: u64,
        path: Option<&Path>,
        turn: Turn,
        allowance: &mut ImageAllowance,
        parts: impl FnOnce(u32, u32) -> Vec<ImagePart>,
    ) -> Result<Vec<Option<std::result::Result<Self, Uncut>>>> {
        let path = || path.map(Path::to_owned);
        let read = if source.starts_with(PNG_SIGNATURE) {
            read_png(&source, turn, allowance, parts).map_err(|problem| problem.error(path()))?
        } else if source.starts_with(JPEG_SIGNATURE) {
            read_jpeg_parts(&source, turn, allowance, parts)
                .map_err(|problem| problem.error(path()))?
        } else {
            return Err(Problem::other_format().error(path()));
        };
        let image = |part: Option<ImagePart>, encoding: Encoding| {
            let (width, height) = part.map_or((read.width, read.height), |part| {
                (part.width(), part.height())
            });
            Self {
                inner: Arc::new(Inner {
                    source: Arc::clone(&source),
                    digest,
                    part,
                    width,
                    height,
                    encoding,
                }),
            }
        };
        let whole = read.whole.map(|encoding| image(None, encoding));
        let cuts = read.cuts.finish().into_iter();
        Ok(cuts
            .map(|(part, cut)| match cut {
                Cut::Waits => None,
                Cut::Whole => Some(whole.clone().ok_or(Uncut::Outside)),
                Cut::Uncut(why) => Some(Err(why)),
                cut => {
                    let encoding = read.format.of_part(cut).ok_or(Uncut::Outside);
                    Some(encoding.map(|encoding| image(Some(part), encoding)))
                }
            })
            .collect())
    }

    /// The width in pixels.
    pub fn width(&self) -> u32 {
        self.inner.width
    }

    /// The height in pixels.
    pub fn height(&self) -> u32 {
        self.inner.height
    }

    /// The part of its file's image that this is; `None` for the whole of it.
    pub(crate) fn part(&self) -> Option<ImagePart> {
        self.inner.part
    }

    /// Whether the image needs PDF 1.5: 16-bit samples do.
    pub(crate) fn needs_pdf_15(&self) -> bool {
        matches!(
            self.inner.encoding,
            Encoding::Png { bits: 16, .. } | Encoding::ToCut { deep: true, .. }
        )
    }

    /// Tells whether the image is still held somewhere.
    #[cfg(test)]
    pub(crate) fn watch(&self) -> impl Fn() -> bool + use<> {
        let image = Arc::downgrade(&self.inner);
        move || image.strong_count() > 0
    }

    /// The bytes of data that the image's objects hold in a PDF, or some fewer.
    pub(crate) fn data_len(&self, compression: Compression) -> u64 {
        let plane = |plane: &Plane| match compression {
            Compression::Flate => plane.data.room(),
            Compression::None => plane.data.len(),
        };
        let bytes = match &self.inner.encoding {
            Encoding::Jpeg { data, .. } => data.len(),
            Encoding::JpegPart { cut, .. } => cut.len(),
            Encoding::Png { data, .. } => data.len(),
            Encoding::Decoded { samples, .. } => plane(samples),
            Encoding::ToCut { .. } => 0,
        };
        u64::try_from(bytes).unwrap_or(u64::MAX)
    }

    /// How many objects the image takes in a PDF: one, and one more for a soft mask or for
    /// the form that clips a part of a JPEG file. A part that is still to be cut may take fewer
    /// once it is.
    pub(crate) fn object_count(&self) -> usize {
        match &self.inner.encoding {
            Encoding::Decoded { alpha: Some(_), .. } | Encoding::Png { alpha: Some(_), .. } => 2,
            Encoding::JpegPart { cut, .. } if cut.left > 0 || cut.top > 0 => 2,
            Encoding::ToCut { objects, .. } => *objects,
            _ => 1,
        }
    }

    /// The bytes of the image's [`objects`](Self::objects), each without its number.
    #[cfg(test)]
    fn object_bytes(&self, first: usize, compression: Compression) -> Vec<Vec<u8>> {
        let objects = self.objects(first, compression);
        let bytes = objects
            .iter()
            .map(|object| object.pieces().collect::<Vec<_>>());
        bytes.map(|pieces| pieces.concat()).collect()
    }

    /// The image's objects, the first numbered `first`, which is what draws the image into
    /// the unit square: the image XObject and its soft mask, if any, or for a part of a JPEG
    /// file whose image begins before the part, a form XObject that clips it. For a part that is
    /// not cut it is a grey pixel, which hides nothing.
    ///
    /// [`clipped`](Self::clipped) draws such a part where the whole image is in the document.
    pub(crate) fn objects<'a>(
        &'a self,
        first: usize,
        compression: Compression,
    ) -> Vec<StreamObject<'a>> {
        let inner = &self.inner;
        let size = size_entries(inner.width, inner.height);
        let width = usize::try_from(inner.width).unwrap_or(usize::MAX);
        let mask_entry = |alpha: &Option<Plane>| match alpha {
            Some(_) => format!(" /SMask {} 0 R", first + 1),
            None => String::new(),
        };
        let mask_object = |alpha: &'a Plane| {
            let entries = format!(
                "{size} /ColorSpace /DeviceGray /BitsPerComponent {}",
                alpha.bits
            );
            alpha.object(&entries, width, compression)
        };
        match &inner.encoding {
            Encoding::Jpeg {
                components,
                adobe,
                data,
            } => {
                let entries = jpeg_entries(&size, *components, *adobe);
                let data = inner.in_pieces(data);
                vec![StreamObject::of_pieces("", &entries, None, data)]
            }
            Encoding::JpegPart {
                components,
                adobe,
                cut,
            } => {
                let size = size_entries(cut.width, cut.height);
                let entries = jpeg_entries(&size, *components, *adobe);
                let data = vec![Cow::Borrowed(&cut.data[..])];
                let image = StreamObject::of_pieces("", &entries, cut.placed, data);
                if (cut.left, cut.top) == (0, 0) {
                    return vec![image];
                }
                // The part is the lower right of the JPEG file's image.
                let part = ImagePart::new(cut.left, cut.top, inner.width, inner.height);
                vec![clip(part, (cut.width, cut.height), first + 1), image]
            }
            Encoding::Png {
                data,
                space,
                bits,
                mask,
                alpha,
            } => {
                let mask =
                    mask.map_or_else(String::new, |(min, max)| format!(" /Mask [{min} {max}]"));
                let entries = format!(
                    " /Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors {} \
                     /BitsPerComponent {bits} /Columns {} >>{size} /ColorSpace {} \
                     /BitsPerComponent {bits}{mask}{}",
                    space.components(),
                    inner.width,
                    space.entry(),
                    mask_entry(alpha)
                );
                let mut objects = vec![inner.png_object(data, &entries)];
                objects.extend(alpha.as_ref().map(mask_object));
                objects
            }
            Encoding::Decoded {
                samples,
                space,
                alpha,
            } => {
                let entries = format!(
                    "{size} /ColorSpace {} /BitsPerComponent 8{}",
                    space.entry(),
                    mask_entry(alpha)
                );
                let mut objects = vec![samples.object(&entries, width, compression)];
                objects.extend(alpha.as_ref().map(mask_object));
                objects
            }
            Encoding::ToCut { .. } => {
                let entries = format!(
                    "{} /ColorSpace /DeviceGray /BitsPerComponent 8",
                    size_entries(1, 1)
                );
                vec![StreamObject::new("", &entries, &[UNCUT_GREY][..])]
            }
        }
    }
}

/// The form XObject that draws `part` of the image `whole`, its width and height, which is the
/// object `image`, into the unit square. The form's space is the part in pixels, and what is
/// beyond the part lies outside its box.
fn clip(part: ImagePart, whole: (u32, u32), image: usize) -> StreamObject<'static> {
    let (width, height) = (part.width(), part.height());
    let matrix = [
        whole.0.into(),
        0.0,
        0.0,
        whole.1.into(),
        -f64::from(part.x()),
        f64::from(part.y()) + f64::from(height) - f64::from(whole.1),
    ];
    let entries = format!(
        " /Type /XObject /Subtype /Form /BBox [0 0 {width} {height}] \
         /Matrix [{} 0 0 {} 0 0] /Resources << /XObject << /Im0 {image} 0 R >> >>",
        1.0 / width as f32,
        1.0 / height as f32,
    );
    StreamObject::new("", &entries, draw_operators(0, matrix).into_bytes())
}

/// A JPEG or PNG file in memory whose header is read, and whose parts are cut out of it each
/// time a document that draws them is written: a part takes no memory until then, and no longer
/// than it is written.
///
/// One of the drawing primitives the layout engine paints with: public, but exempt from
/// semantic versioning until officewright 1.0 (feature `unstable-drawing`).
#[derive(Clone, Debug)]
pub struct ImageFile {
    source: Arc<[u8]>,
    digest: u64,
    width: u32,
    height: u32,
    /// What the parts are, as the header tells.
    parts: PartsOf,
}

/// What the header of a file tells of the parts of its image.
#[derive(Clone, Copy, Debug)]
enum PartsOf {
    Jpeg,
    Png {
        /// A pixel of the image may be transparent, and a colour key does not say which.
        alpha: bool,
        /// The parts have 16 bits a sample.
        deep: bool,
    },
}

impl ImageFile {
    /// Reads the header of a JPEG or PNG file, and all that can be told of the file without
    /// decompressing its image.
    ///
    /// # Errors
    ///
    /// Those of [`Image::from_bytes`], but for what only shows once the image is decompressed.
    pub fn from_bytes(data: impl Into<Arc<[u8]>>) -> Result<Self> {
        let source = data.into();
        let read = if source.starts_with(PNG_SIGNATURE) {
            png_file(&source, false).map(|file| {
                let parts = PartsOf::Png {
                    alpha: file.header.has_alpha() || file.keyed().is_some(),
                    deep: file.pass_through && file.header.bits == 16,
                };
                (file.header.width, file.header.height, parts)
            })
        } else if source.starts_with(JPEG_SIGNATURE) {
            read_jpeg(&source).map(|file| (file.width, file.height, PartsOf::Jpeg))
        } else {
            Err(Problem::other_format())
        };
        let (width, height, parts) = read.map_err(|problem| problem.error(None))?;
        Ok(Self {
            digest: digest(&source),
            source,
            width,
            height,
            parts,
        })
    }

    /// The width of the image in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The height of the image in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// A part of the image, as [`Image::from_bytes_with_parts`] cuts it, but cut only when a
    /// document that draws it is written: a PDF holds no other pixel of the file. All parts of a
    /// file that a document draws are cut in one reading, within the document's
    /// [allowance](crate::Document::set_image_allowance). One that cannot be cut then is a grey
    /// pixel in its place, which
    /// [`write_naming_uncut`](crate::Document::write_naming_uncut) and the like name. `None` if
    /// the part is empty or reaches past the image.
    ///
    /// ```
    /// use officewright_pdf::{Document, ImageFile, ImagePart, PageSize, Pt};
    ///
    /// // A PNG of a red pixel and a green one beside it.
    /// let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x01\x08\x02\0\0\0{@\xe8\xdd\
    ///     \0\0\0\x0fIDATx\xdac\xf8\xcf\xc0\xc0\xf0\x9f\x01\0\x07\xff\x01\xff\xb8\x045\xe0\
    ///     \0\0\0\0IEND\xaeB`\x82";
    /// let file = ImageFile::from_bytes(&png[..])?;
    /// assert!(file.part(ImagePart::new(2, 0, 1, 1)).is_none());
    /// let red = file.part(ImagePart::new(0, 0, 1, 1)).expect("a part inside the image");
    ///
    /// let mut doc = Document::new();
    /// doc.add_page(PageSize::A4)?
    ///     .draw_image(&red, Pt(72.0), Pt(600.0), Pt(144.0), Pt(144.0))?;
    /// let mut pdf = Vec::new();
    /// assert_eq!(doc.write_naming_uncut(&mut pdf)?, []);
    /// # Ok::<(), officewright_pdf::Error>(())
    /// ```
    pub fn part(&self, part: ImagePart) -> Option<Image> {
        if !part.is_inside(self.width, self.height) {
            return None;
        }
        let (objects, deep) = match self.parts {
            // A form clips what the JPEG file of a part holds before the part, if anything.
            PartsOf::Jpeg => (1 + usize::from((part.x(), part.y()) != (0, 0)), false),
            PartsOf::Png { alpha, deep } => (1 + usize::from(alpha), deep),
        };
        Some(Image {
            inner: Arc::new(Inner {
                source: Arc::clone(&self.source),
                digest: self.digest,
                part: Some(part),
                width: part.width(),
                height: part.height(),
                encoding: Encoding::ToCut {
                    objects,
                    deep,
                    pixels: u64::from(self.width) * u64::from(self.height),
                },
            }),
        })
    }
}

/// The dictionary entries of an image XObject of this size.
fn size_entries(width: u32, height: u32) -> String {
    format!(" /Type /XObject /Subtype /Image /Width {width} /Height {height}")
}

/// The dictionary entries of a JPEG file's image XObject, with those of its `size`.
fn jpeg_entries(size: &str, components: u8, adobe: bool) -> String {
    let space = match components {
        1 => ColorSpace::Gray,
        3 => ColorSpace::Rgb,
        _ => ColorSpace::Cmyk,
    };
    // Adobe's applications write CMYK JPEG files inverted, and mark them with the APP14
    // segment.
    let decode = if adobe && components == 4 {
        " /Decode [1 0 1 0 1 0 1 0]"
    } else {
        ""
    };
    format!(
        " /Filter /DCTDecode{size} /ColorSpace {} /BitsPerComponent 8{decode}",
        space.entry()
    )
}

/// What is wrong with an image, before the error names its file.
#[derive(Debug)]
enum Problem {
    Malformed(String),
    Unsupported(String),
    TooLarge,
    /// The decoded image needs more than is left of its [`ImageAllowance`].
    AllowanceUsedUp,
}

impl Problem {
    /// The problem of a file in another format.
    fn other_format() -> Self {
        unsupported("it is neither a JPEG nor a PNG file")
    }

    fn error(self, path: Option<PathBuf>) -> Error {
        match self {
            Self::Malformed(reason) => Error::MalformedImage { path, reason },
            Self::Unsupported(reason) => Error::UnsupportedImage { path, reason },
            Self::TooLarge => Error::ImageTooLarge { path },
            Self::AllowanceUsedUp => Error::DecodedImagesTooLarge { path },
        }
    }
}

fn malformed(reason: impl Into<String>) -> Problem {
    Problem::Malformed(reason.into())
}

fn unsupported(reason: impl Into<String>) -> Problem {
    Problem::Unsupported(reason.into())
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

/// What [`read_jpeg`] reads of a JPEG file.
struct JpegFile {
    width: u32,
    height: u32,
    components: u8,
    adobe: bool,
    /// What a decoder needs of the file.
    data: FileData,
    /// Where the image ends in the file: at the marker after its only scan, at the end of image, or
    /// with the file.
    end: usize,
}

/// The end of image of a JPEG file.
const END_OF_IMAGE: &[u8] = b"\xFF\xD9";

/// Reads the size and components of a JPEG file from its frame header (ITU T.81, B.2),
/// and whether it has Adobe's `APP14` segment. The frame header and every scan header
/// before the end of image are checked by the rules of T.81 that libjpeg enforces when it
/// reads them, so that a file whose headers a viewer cannot read is refused, as is a
/// restart interval segment of any length but 4 ([`restart_interval`]); after the first
/// scan, so are a second frame header or start of image, the marker of a frame that cannot
/// go into a PDF, and such a restart interval, all of which libjpeg refuses too
/// ([`keep_later_scans`]).
///
/// What a decoder needs is kept for the PDF, as it is in the file: the start of image, the
/// tables, the frame header, the restart intervals, each scan with its coded data
/// ([`keep_scan`]) and the end of image, and what a file says of its colours in application
/// data ([`FileData::keep_segment`]). All else may tell what the picture does not show, such as
/// the place where it was taken, its author or a thumbnail of what it was before it was
/// cropped, and is left out: other application data (EXIF, XMP, thumbnails, Photoshop's
/// data), comments, bytes and fill between the segments, and what follows the end of image. So
/// is an ICC profile: a PDF gives a JPEG image its colour space in the image dictionary
/// (ISO 32000-1, 8.9.5, Table 89), and its DCTDecode filter skips all application data but
/// Adobe's segment (7.4.8, Table 13, by Adobe Technical Note #5116, sections 3 and 18), as
/// poppler and MuPDF do.
///
/// A sequential file whose first scan codes every component has no other scan, and libjpeg
/// draws it from that scan whatever follows, as poppler shows: nothing after it is read. A
/// file that ends early ends the reading too, and refuses nothing after its first scan.
///
/// Not checked: libjpeg's own limits, which T.81 does not set (widths and heights over
/// 65500, sampling factors that do not divide the largest of the frame, more than 10
/// components, of which no PDF takes more than 4); whether the tables the headers name
/// are defined; and the coded data. A marker libjpeg does not know is refused wherever it is
/// ([`refuse_unknown_marker`]), but where libjpeg skips it: in the coded data of a scan
/// while a restart marker is still to come ([`at_restart`]).
fn read_jpeg(data: &[u8]) -> std::result::Result<JpegFile, Problem> {
    let mut kept = FileData::new();
    kept.add(data, 0..JPEG_SIGNATURE.len());
    let mut at = JPEG_SIGNATURE.len();
    let mut frame = None;
    let mut adobe = false;
    // The restart interval in effect for the next scan, in MCUs (B.2.4.4); 0 for none.
    let mut interval = 0;
    let (frame, more_scans, restarts) = loop {
        let Some(marker) = next_marker(data, at) else {
            return Err(malformed("the JPEG file ends before its first scan"));
        };
        let code = marker.code;
        at = marker.after;
        match code {
            // Markers without a segment: TEM and the restart markers.
            0x01 | 0xD0..=0xD7 => continue,
            0xD8 | 0xD9 => return Err(malformed("the JPEG file has no scan")),
            _ => refuse_unknown_marker(code, at - 2)?,
        }
        // A scan comes after its frame header (B.2.1).
        let scan_frame = if code == 0xDA {
            let frame = frame.take();
            Some(frame.ok_or_else(|| malformed("the JPEG file has no frame header"))?)
        } else {
            None
        };
        let length = usize::from(u16_at(data, at).ok_or_else(|| {
            malformed(format!(
                "the JPEG file ends in the length of its FF{code:02X} segment at byte {at}"
            ))
        })?);
        let end = at + length.max(2);
        let segment = data
            .get(at + 2..end)
            .ok_or_else(|| malformed(format!("the JPEG segment at byte {at} is truncated")))?;
        kept.keep_segment(data, code, at - 2..end);
        // The scan header is the last before the coded data: every header has been read.
        if let Some(frame) = scan_frame {
            check_scan(segment, length, &frame)?;
            // libjpeg decides at the first scan whether more can follow: in a progressive
            // frame, or in a sequential one whose first scan codes only some components.
            let count = usize::from(segment.first().copied().unwrap_or(0));
            let more_scans = frame.progressive || count < frame.components.len();
            let restarts = scan_restarts(&frame, segment, interval);
            at = end;
            break (frame, more_scans, restarts);
        }
        match code {
            // Baseline, extended sequential and progressive Huffman coding, one frame
            // header in a file (B.2.1).
            0xC0..=0xC2 if frame.is_some() => {
                return Err(malformed(format!(
                    "the JPEG file has a second frame header, at byte {}",
                    at - 2
                )));
            }
            0xC0..=0xC2 => frame = Some(read_frame(segment, code == 0xC2)?),
            0xEE => adobe |= segment.starts_with(b"Adobe"),
            0xDD => interval = restart_interval(segment, length, at - 2)?,
            _ => refuse_other_frame(code)?,
        }
        at = end;
    };
    let components = frame.components.len();
    if frame.precision != 8 {
        return Err(unsupported(format!(
            "{}-bit JPEG cannot go into a PDF, only 8-bit",
            frame.precision
        )));
    }
    if frame.height == 0 {
        return Err(unsupported(
            "the JPEG file gives its height after its first scan (a DNL marker)",
        ));
    }
    if frame.width == 0 {
        return Err(malformed("the JPEG frame header gives a width of 0"));
    }
    let Some(components @ (1 | 3 | 4)) = u8::try_from(components).ok() else {
        return Err(unsupported(format!(
            "a JPEG file with {components} components cannot go into a PDF"
        )));
    };
    let mut end = keep_scan(data, at, restarts, &mut kept);
    if let (Some(after), true) = (end, more_scans) {
        end = keep_later_scans(data, after, &frame, interval, &mut kept)?;
    }
    if end.is_some() {
        kept.add_piece(data, Piece::Instead(END_OF_IMAGE));
    }
    kept.shrink_to_fit();
    Ok(JpegFile {
        width: u32::from(frame.width),
        height: u32::from(frame.height),
        components,
        adobe,
        data: kept,
        end: end.unwrap_or(data.len()),
    })
}

impl FileData {
    /// Keeps the segment of the JPEG file `file` that has the marker `code` and is at `place`,
    /// marker and length included, if a decoder needs it ([`is_read`]), or what the file says of
    /// its colours in application data ([`jpeg::colours`]), without a thumbnail. Every decoder of a
    /// PDF skips the others.
    fn keep_segment(&mut self, file: &[u8], code: u8, place: Range<usize>) {
        if is_read(
            code,
            file.get(place.start + 2..place.end).unwrap_or_default(),
        ) {
            self.add(file, place);
            return;
        }
        let body = place.start + 4;
        let segment = file.get(body..place.end).unwrap_or_default();
        let Some(colours) = jpeg::colours(code, segment) else {
            return;
        };
        let (head, tail) = jpeg::around_colours(code);
        if segment.get(colours.len()..) == Some(tail) {
            self.add(file, place);
            return;
        }
        self.add_piece(file, Piece::Instead(head));
        self.add(file, body..body + colours.len());
        self.add_piece(file, Piece::Instead(tail));
    }
}

/// Whether a decoder reads the segment of a JPEG file with the marker `code`, `segment` with its
/// length: a table, a frame or scan header, or a restart interval. It skips a height that is given
/// once more (DNL). A segment for arithmetic coding (DAC), which such files do not have, does not
/// change the picture, but libjpeg fails on a wrong one, as `djpeg` shows. A right one has pairs of
/// bytes, a place below 32 and a value; at the first 16 places the value has two bounds of four
/// bits, the lower in its low bits, that must not be above the upper (B.2.4.3).
fn is_read(code: u8, segment: &[u8]) -> bool {
    match code {
        0xC0..=0xC2 | 0xC4 | 0xDA | 0xDB | 0xDD => true,
        0xCC => {
            let whole = u16_at(segment, 0).map(usize::from) == Some(segment.len());
            let mut values = segment.get(2..).unwrap_or_default().chunks(2);
            !whole
                || !values.all(|value| match *value {
                    [0..16, bounds] => bounds & 0x0F <= bounds >> 4,
                    [16..32, _] => true,
                    _ => false,
                })
        }
        _ => false,
    }
}

/// Keeps the coded data of a scan that starts at `coded` and has `restarts` restart markers
/// ([`scan_restarts`]) as it is in the file, and returns where it ends; `None` if the file ends in
/// it. Stuffed zeros, the markers that libjpeg skips where it expects a restart marker
/// ([`at_restart`]), and all restart markers are part of the coded data, those too that the scan
/// does not expect, where libjpeg stops.
fn keep_scan(data: &[u8], coded: usize, restarts: u64, kept: &mut FileData) -> Option<usize> {
    let mut restarts = Restarts::new(restarts);
    let mut at = coded;
    let end = loop {
        let Some(marker) = next_marker(data, at) else {
            break None;
        };
        match at_restart(data, marker, &mut restarts) {
            Resume::Data(after)
            | Resume::Marker(Marker {
                code: 0xD0..=0xD7,
                after,
                ..
            }) => at = after,
            Resume::Marker(marker) => break Some(marker.start),
            Resume::End => break None,
        }
    };
    kept.add(data, coded..end.unwrap_or(data.len()));
    end
}

/// How many restart markers libjpeg expects in the coded data of the scan whose header is
/// `segment`, after its length, in `frame` with a restart interval of `interval` MCUs: one
/// after every `interval` MCUs but the last, none without an interval (B.2.4.4, E.1.4). An
/// MCU is one block of the component of a scan of one component, and the blocks of every
/// component, in their sampling factors, of a scan of several (A.2).
fn scan_restarts(frame: &Frame, segment: &[u8], interval: u16) -> u64 {
    if interval == 0 {
        return 0;
    }
    let largest = |factor: fn(&(u8, u8, u8)) -> u8| {
        u64::from(
            frame
                .components
                .iter()
                .map(factor)
                .max()
                .unwrap_or(1)
                .max(1),
        )
    };
    let (h_max, v_max) = (largest(|c| c.1), largest(|c| c.2));
    let (width, height) = (u64::from(frame.width), u64::from(frame.height));
    let mcus = match segment {
        [1, id, ..] => {
            let Some(&(_, h, v)) = frame.components.iter().find(|c| c.0 == *id) else {
                return 0;
            };
            let columns = (width * u64::from(h)).div_ceil(h_max).div_ceil(8);
            let rows = (height * u64::from(v)).div_ceil(v_max).div_ceil(8);
            columns * rows
        }
        _ => width.div_ceil(8 * h_max) * height.div_ceil(8 * v_max),
    };
    mcus.div_ceil(u64::from(interval)).saturating_sub(1)
}

/// The restart markers libjpeg still expects in the coded data of a scan, and the number,
/// 0 to 7, of the next of them (B.2.4.4, E.1.4).
#[derive(Clone, Copy, Debug)]
struct Restarts {
    left: u64,
    next: u8,
}

impl Restarts {
    /// A scan's `left` restart markers, numbered from 0.
    fn new(left: u64) -> Self {
        Self { left, next: 0 }
    }

    /// One restart marker done: the next is expected.
    fn take(&mut self) {
        self.left = self.left.saturating_sub(1);
        self.next = (self.next + 1) % 8;
    }
}

/// Where the walk of a scan's coded data goes on after a marker met in it.
enum Resume {
    /// In the coded data, at this byte.
    Data(usize),
    /// No restart marker is to come, or this one ends the scan: the walk takes this marker as it
    /// takes any marker between segments.
    Marker(Marker),
    /// The file has no other marker.
    End,
}

/// A marker of a JPEG file: 0xFF and its code (T.81, B.1.1.2).
#[derive(Clone, Copy)]
struct Marker {
    code: u8,
    /// Where its run of 0xFF starts: more of them may pad it.
    start: usize,
    /// The byte after its code.
    after: usize,
}

/// The next marker of `data` from byte `at`, as libjpeg looks for it: past any bytes
/// before it, stuffed zeros among them, and the 0xFF bytes that pad it. `None` at the end of
/// `data`.
fn next_marker(data: &[u8], mut at: usize) -> Option<Marker> {
    loop {
        let start = at + data.get(at..)?.iter().position(|&byte| byte == 0xFF)?;
        let fill = data.get(start..)?.iter().position(|&byte| byte != 0xFF)?;
        let after = start + fill + 1;
        match data.get(after - 1)? {
            // 0xFF 0x00 is not a marker but a stray 0xFF byte, or one of coded data.
            0x00 => at = after,
            &code => return Some(Marker { code, start, after }),
        }
    }
}

/// What libjpeg does with a marker it meets in a scan's coded data while `restarts` are
/// still to come.
/// libjpeg takes any marker in coded data at the next restart point, where it expects
/// restart marker `restarts.next`, as `qpdf --check` shows on generated files:
///
/// - that restart marker is taken, and the coded data goes on after it;
/// - a restart marker one or two numbers further on is left unread, as if the expected
///   one were missing: the restart point passes, and the marker is met again at the next;
/// - a restart marker one or two numbers back is skipped, as is any marker of 0x01 to
///   0xBF, one libjpeg does not know among them: it warns and looks on for the next marker;
/// - any other restart marker is taken for the one expected;
/// - any other marker ends the scan: it is left unread at every restart point still to
///   come, and then read as any marker between segments is.
///
/// So a marker of 0x02 to 0xBF is skipped in the coded data while a restart marker is
/// still to come, and refused after the scan's last one.
fn at_restart(data: &[u8], mut marker: Marker, restarts: &mut Restarts) -> Resume {
    loop {
        if restarts.left == 0 {
            return Resume::Marker(marker);
        }
        match marker.code {
            code @ 0xD0..=0xD7 => match (code - 0xD0 + 8 - restarts.next) % 8 {
                0 | 3..=5 => {
                    restarts.take();
                    return Resume::Data(marker.after);
                }
                1 | 2 => {
                    restarts.take();
                    continue;
                }
                _ => {}
            },
            0x01..=0xBF => {}
            _ => return Resume::Marker(marker),
        }
        // Skipped: libjpeg looks on for the next marker.
        let Some(next) = next_marker(data, marker.after) else {
            return Resume::End;
        };
        marker = next;
    }
}

/// The restart interval a DRI segment at byte `at` gives, `segment` being the `length`
/// bytes after its marker but the length itself. Fails for any length but 4, which
/// libjpeg refuses wherever the segment is ("Bogus marker length"), as `qpdf --check`
/// shows, so such a file draws nothing in a viewer that decodes with it (B.2.4.4).
fn restart_interval(segment: &[u8], length: usize, at: usize) -> std::result::Result<u16, Problem> {
    if length != 4 {
        return Err(malformed(format!(
            "the JPEG file has a DRI segment of length {length} at byte {at}, where libjpeg \
             takes only 4"
        )));
    }
    Ok(u16_at(segment, 0).unwrap_or(0))
}

/// Fails for a marker at byte `at` that libjpeg does not know, wherever it is in the file:
/// those T.81 reserves (0x02 to 0xBF, B.1.1.3) and JPG and JPGn (0xC8, 0xF0 to 0xFD), kept
/// for extensions. libjpeg stops at them ("Unsupported marker type", or "Unsupported JPEG
/// process: SOF type 0xc8"), so such a file draws nothing in a viewer that decodes with it.
fn refuse_unknown_marker(code: u8, at: usize) -> std::result::Result<(), Problem> {
    match code {
        0x02..=0xBF | 0xC8 | 0xF0..=0xFD => Err(malformed(format!(
            "the JPEG file has marker FF{code:02X} at byte {at}, which T.81 reserves"
        ))),
        _ => Ok(()),
    }
}

/// Fails for a marker of a frame that cannot go into a PDF: lossless, differential and
/// arithmetic-coded frames, and the DHP and EXP markers of hierarchical files (B.3,
/// Annex J). DHT, JPG and DAC are not frame headers.
fn refuse_other_frame(code: u8) -> std::result::Result<(), Problem> {
    match code {
        0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xDE | 0xDF => Err(unsupported(
            "lossless, hierarchical and arithmetic-coded JPEG cannot go into a PDF",
        )),
        _ => Ok(()),
    }
}

/// Keeps the scans after the first, whose coded data ends at byte `at`, and the segments among
/// them ([`FileData::keep_segment`]), up to the end of image, after which libjpeg reads
/// nothing. Returns where that is; `None` if the file ends without one. `interval` is the
/// restart interval in effect.
///
/// The scan headers are checked against their `frame`, as libjpeg does when it reaches them, and
/// refused is what libjpeg refuses there too: a second frame header or start of image, the
/// marker of a frame that cannot go into a PDF ([`refuse_other_frame`]), a restart interval
/// segment of any length but 4 ([`restart_interval`]), and a marker that libjpeg does not know
/// ([`refuse_unknown_marker`]). Nothing is refused where the file ends early.
///
/// libjpeg expects more scans after the first only in a progressive frame, or in a sequential one
/// whose first scan codes only some of its components; otherwise it stops at the next
/// scan header with "Didn't expect more than one scan". That rule matched libjpeg-turbo,
/// through `qpdf --check`, on all of 642 generated sequential files (`SOF0` and `SOF1`, 1,
/// 3 and 4 components, every first and second scan, and a third).
fn keep_later_scans(
    data: &[u8],
    mut at: usize,
    frame: &Frame,
    mut interval: u16,
    kept: &mut FileData,
) -> std::result::Result<Option<usize>, Problem> {
    while let Some(Marker { code, start, after }) = next_marker(data, at) {
        at = after;
        match code {
            // Markers without a segment: TEM and the restart markers, which a scan does not
            // expect any more.
            0x01 | 0xD0..=0xD7 => continue,
            0xD9 => return Ok(Some(start)),
            0xD8 => {
                return Err(malformed(format!(
                    "the JPEG file has a second start of image, at byte {}",
                    at - 2
                )));
            }
            0xC0..=0xC2 => {
                return Err(malformed(format!(
                    "the JPEG file has a second frame header, at byte {}",
                    at - 2
                )));
            }
            _ => refuse_unknown_marker(code, at - 2)?,
        }
        refuse_other_frame(code)?;
        let length = u16_at(data, at).map(usize::from);
        let segment = length.and_then(|length| data.get(at + 2..at + length.max(2)));
        let (Some(length), Some(segment)) = (length, segment) else {
            // The file ends in it. libjpeg may fail on what there is of a table, and MuPDF then
            // draws less of the picture.
            let rest = data.get(at..).unwrap_or_default();
            if is_read(code, rest) {
                kept.add(data, at - 2..data.len());
            }
            return Ok(None);
        };
        let end = at + length.max(2);
        if code == 0xDD {
            interval = restart_interval(segment, length, at - 2)?;
        }
        if code == 0xDA {
            check_scan(segment, length, frame)?;
        }
        kept.keep_segment(data, code, at - 2..end);
        at = end;
        if code == 0xDA {
            let restarts = scan_restarts(frame, segment, interval);
            match keep_scan(data, at, restarts, kept) {
                Some(end) => at = end,
                None => return Ok(None),
            }
        }
    }
    Ok(None)
}

/// A JPEG frame header (ITU T.81, B.2.2).
struct Frame {
    precision: u8,
    height: u16,
    width: u16,
    /// Each component's identifier and horizontal and vertical sampling factors.
    components: Vec<(u8, u8, u8)>,
    /// Whether the frame is progressive (`SOF2`), whose scans each code some of the
    /// coefficients, to some bit (G.1.1.1).
    progressive: bool,
}

/// Reads a JPEG frame header, `segment` after its length, of a `progressive` frame or
/// not, and checks the rules of T.81 (B.2.2) that libjpeg enforces when it reads one:
/// 1 to 255 components of three bytes each, so that the header is `8 + 3 × components`
/// bytes long, with sampling factors of 1 to 4 and a quantization table of 0 to 3.
fn read_frame(segment: &[u8], progressive: bool) -> std::result::Result<Frame, Problem> {
    let Some((&[precision, h1, h0, w1, w0, count], specifications)) =
        segment.split_first_chunk::<6>()
    else {
        return Err(malformed("the JPEG frame header is truncated"));
    };
    if count == 0 {
        return Err(malformed("the JPEG frame header gives 0 components"));
    }
    let expected = 3 * usize::from(count);
    if specifications.len() != expected {
        return Err(malformed(format!(
            "the JPEG frame header is {} bytes long, not {} for {}",
            8 + specifications.len(),
            8 + expected,
            counted(count, "component")
        )));
    }
    let mut components = Vec::with_capacity(usize::from(count));
    for specification in specifications.chunks_exact(3) {
        let &[id, sampling, table] = specification else {
            continue;
        };
        let (horizontal, vertical) = (sampling >> 4, sampling & 0x0F);
        if !(1..=4).contains(&horizontal) || !(1..=4).contains(&vertical) {
            return Err(malformed(format!(
                "the JPEG frame header gives component {id} the sampling factors \
                 {horizontal} and {vertical}, not 1 to 4"
            )));
        }
        if table > 3 {
            return Err(malformed(format!(
                "the JPEG frame header gives component {id} quantization table {table}, \
                 not 0 to 3"
            )));
        }
        components.push((id, horizontal, vertical));
    }
    Ok(Frame {
        precision,
        height: u16::from_be_bytes([h1, h0]),
        width: u16::from_be_bytes([w1, w0]),
        components,
        progressive,
    })
}

/// Checks a JPEG scan header of `length` bytes, `segment` after the length, against its
/// `frame` by the rules of T.81 (B.2.3, G.1.1.1) that libjpeg enforces: 1 to 4
/// components, so that the header is `6 + 2 × components` bytes long, each a different
/// component of the frame, and in an interleaved scan at most 10 blocks in each minimum
/// coded unit. In a progressive frame the scan codes either the DC coefficients alone
/// (Ss = Se = 0) or AC coefficients of one component (1 <= Ss <= Se <= 63), refines by
/// one bit (Al = Ah - 1) unless it is the first scan of those coefficients (Ah = 0), and
/// has a point transform Al of at most 13. These rules matched libjpeg-turbo, through
/// `qpdf --check`, on all of 27,840 generated scans; it decodes a sequential frame's scan
/// whatever these four fields hold, with a warning, so they are not checked there.
///
/// Which component an identifier names follows libjpeg, which is looser than T.81. T.81
/// wants the frame's identifiers distinct and the scan in the frame's order; libjpeg
/// also decodes frames that repeat an identifier and some scans out of order, and takes
/// for the scan's component k (from 0) the frame's first component at position k or
/// later with its identifier. That rule matched libjpeg-turbo, through
/// `qpdf --check`, on all of 1394 generated scans.
fn check_scan(segment: &[u8], length: usize, frame: &Frame) -> std::result::Result<(), Problem> {
    let count = segment.first().copied().unwrap_or(0);
    if !(1..=4).contains(&count) {
        return Err(malformed(format!(
            "the JPEG scan header gives {count} components, not 1 to 4"
        )));
    }
    let expected = 6 + 2 * usize::from(count);
    if length != expected {
        return Err(malformed(format!(
            "the JPEG scan header is {length} bytes long, not {expected} for {}",
            counted(count, "component")
        )));
    }
    let ids: Vec<u8> = segment
        .get(1..)
        .unwrap_or_default()
        .chunks_exact(2)
        .filter_map(<[u8]>::first)
        .take(count.into())
        .copied()
        .collect();
    // The positions in the frame of the components named so far.
    let mut taken = Vec::with_capacity(ids.len());
    let mut blocks = 0;
    for (named, &id) in ids.iter().enumerate() {
        let found = frame
            .components
            .iter()
            .enumerate()
            .skip(named)
            .find(|(_, component)| component.0 == id)
            .filter(|(at, _)| !taken.contains(at));
        let Some((at, &(_, horizontal, vertical))) = found else {
            let in_frame = frame.components.iter().filter(|c| c.0 == id).count();
            let before = ids
                .get(..named)
                .unwrap_or_default()
                .iter()
                .filter(|&&x| x == id);
            let reason = if in_frame == 0 {
                ", which the frame header does not have"
            } else if before.count() >= in_frame {
                " more often than the frame header has it"
            } else {
                " out of the frame header's order"
            };
            return Err(malformed(format!(
                "the JPEG scan header names component {id}{reason}"
            )));
        };
        taken.push(at);
        blocks += u32::from(horizontal) * u32::from(vertical);
    }
    if count > 1 && blocks > 10 {
        return Err(malformed(format!(
            "the JPEG scan interleaves {blocks} blocks in each minimum coded unit, not at \
             most 10"
        )));
    }
    if !frame.progressive {
        return Ok(());
    }
    let Some(&[start, end, approximation]) = segment
        .get(1 + 2 * usize::from(count)..)
        .and_then(<[u8]>::first_chunk::<3>)
    else {
        return Err(malformed("the JPEG scan header is truncated"));
    };
    let (high, low) = (approximation >> 4, approximation & 0x0F);
    if !(start == 0 && end == 0 || (1..=end).contains(&start) && end <= 63) {
        return Err(malformed(format!(
            "the progressive JPEG scan header gives Ss {start} and Se {end}, not 0 and 0 \
             for the DC coefficients or 1 <= Ss <= Se <= 63 for AC coefficients"
        )));
    }
    if start > 0 && count > 1 {
        return Err(malformed(format!(
            "the progressive JPEG scan header names {} in a scan of AC coefficients, not 1",
            counted(count, "component")
        )));
    }
    if high != 0 && low + 1 != high {
        return Err(malformed(format!(
            "the progressive JPEG scan header gives Ah {high} and Al {low}, not \
             Al = Ah - 1 for a refinement"
        )));
    }
    if low > 13 {
        return Err(malformed(format!(
            "the progressive JPEG scan header gives Al {low}, not 0 to 13"
        )));
    }
    Ok(())
}

/// `count` and `noun`, in the plural unless `count` is 1: "1 component", "3 components".
fn counted(count: u8, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// The header of a PNG file (PNG specification, 11.2.2).
#[derive(Clone, Copy, Debug)]
struct Header {
    width: u32,
    height: u32,
    bits: u8,
    color_type: u8,
    interlaced: bool,
}

impl Header {
    /// The samples per pixel.
    fn channels(self) -> u64 {
        match self.color_type {
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 1,
        }
    }

    /// Whether the image has an alpha channel.
    fn has_alpha(self) -> bool {
        matches!(self.color_type, 4 | 6)
    }

    /// The work of taking the image apart, in pixels of about the same time: a pixel of the
    /// slowest kinds takes four times as long as one of the others. That is measured: 4 to 13
    /// ns with at most 8 bits a sample and without interlacing, and up to 29 ns for 16 bits,
    /// interlaced. Interlaced grey is as fast as grey that is not.
    fn work(self) -> u64 {
        let pixels = u64::from(self.width) * u64::from(self.height);
        let interlaced = self.interlaced && self.color_type != 0;
        let times = (1 + u64::from(interlaced)) * (1 + u64::from(self.bits == 16));
        pixels.saturating_mul(times)
    }

    /// The bytes of a row of `width` pixels, without its filter byte.
    fn row_bytes(self, width: u64) -> u64 {
        (width * self.channels() * u64::from(self.bits)).div_ceil(8)
    }

    /// The width and height of each image the data holds: the whole image, or the seven
    /// passes of Adam7 interlacing (PNG specification, 8.2), each with where its first
    /// pixel is and how far apart its pixels are.
    fn passes(self) -> Vec<Pass> {
        let (width, height) = (u64::from(self.width), u64::from(self.height));
        if !self.interlaced {
            return vec![Pass {
                x: 0,
                y: 0,
                dx: 1,
                dy: 1,
                width,
                height,
            }];
        }
        [
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ]
        .into_iter()
        .map(|(x, y, dx, dy)| Pass {
            x,
            y,
            dx,
            dy,
            width: width.saturating_sub(x).div_ceil(dx),
            height: height.saturating_sub(y).div_ceil(dy),
        })
        .collect()
    }

    /// The size of the decompressed data: every row of every pass with its filter byte. A
    /// pass with no pixels has no rows. `None` if it does not fit in 64 bits, as for a
    /// 16-bit colour image of 2^31 - 1 by 2^31 - 1 pixels.
    fn data_size(self) -> Option<u64> {
        self.passes()
            .iter()
            .filter(|pass| pass.width > 0)
            .try_fold(0u64, |size, pass| {
                let row = self.row_bytes(pass.width).checked_add(1)?;
                size.checked_add(pass.height.checked_mul(row)?)
            })
    }
}

#[derive(Clone, Copy, Debug)]
struct Pass {
    x: u64,
    y: u64,
    dx: u64,
    dy: u64,
    width: u64,
    height: u64,
}

/// The encoding of decoded `pixels`, once their number is checked.
fn encode(
    pixels: Pixels,
    allowance: &mut ImageAllowance,
) -> std::result::Result<Encoding, Problem> {
    let Pixels {
        width,
        height,
        samples,
        channels,
        alpha,
        source_len,
    } = pixels;
    let count = u64::from(width) * u64::from(height);
    if count == 0 {
        return Err(malformed(format!("it is {width} × {height} pixels large")));
    }
    let bytes = |channels: u8| count.saturating_mul(u64::from(channels));
    if bytes(channels + u8::from(alpha.is_some())) > MAX_PNG_DATA {
        return Err(Problem::TooLarge);
    }
    let given = [
        ("samples", Some(samples.len()), bytes(channels)),
        ("alphas", alpha.as_ref().map(Vec::len), bytes(1)),
    ];
    for (what, given, needed) in given {
        if given.is_some_and(|given| u64::try_from(given) != Ok(needed)) {
            return Err(malformed(format!(
                "it has {} {what} instead of {needed} for {width} × {height} pixels",
                given.unwrap_or_default()
            )));
        }
    }
    let source = source_len.unwrap_or_else(|| samples.len() + alpha.as_ref().map_or(0, Vec::len));
    allowance.work(count, source)?;
    let alpha = alpha.filter(|alpha| alpha.iter().any(|&alpha| alpha != 255));
    let samples = allowance.keep(samples, source, 0)?;
    let alpha = match alpha {
        Some(alpha) => Some(Plane::new(
            allowance.keep(alpha, source, samples.room())?,
            1,
        )),
        None => None,
    };
    Ok(Encoding::Decoded {
        samples: Plane::new(samples, usize::from(channels)),
        space: if channels == 1 {
            ColorSpace::Gray
        } else {
            ColorSpace::Rgb
        },
        alpha,
    })
}

/// What a PNG file holds, its image still compressed.
struct PngFile {
    header: Header,
    /// The bytes of the rows of its image, decompressed.
    size: usize,
    /// The colours of a palette image, as the file has them.
    palette: Option<Vec<u8>>,
    /// The transparent colour, or the alpha of the palette's entries.
    transparency: Option<Vec<u8>>,
    space: ColorSpace,
    /// Whether the colours go into the PDF as they are.
    pass_through: bool,
    /// The colour key that expresses a palette's transparency, if one does.
    key: Option<Option<(u8, u8)>>,
    compressed: FileData,
}

impl PngFile {
    /// The transparency, if no colour key expresses it.
    fn keyed(&self) -> Option<&[u8]> {
        self.transparency.as_deref().filter(|_| self.key.is_none())
    }

    /// Whether the pixels are taken apart.
    fn taken_apart(&self) -> bool {
        !self.pass_through || self.keyed().is_some()
    }
}

/// Reads the chunks of a PNG file (PNG specification, third edition): its header, palette,
/// transparency and compressed data, checking the CRC of every critical chunk, unless they are
/// `checked` already.
fn png_file(data: &[u8], checked: bool) -> std::result::Result<PngFile, Problem> {
    let mut at = PNG_SIGNATURE.len();
    let mut header = None;
    let mut palette = None;
    let mut transparency = None;
    let mut compressed = FileData::new();
    loop {
        let length = u32_at(data, at).ok_or_else(|| malformed("the PNG file has no IEND chunk"))?;
        // A chunk's length is at most 2^31 - 1 (5.3).
        let length = usize::try_from(length)
            .ok()
            .filter(|&length| length < 1 << 31)
            .ok_or_else(|| malformed(format!("the PNG chunk at byte {at} is too long")))?;
        let kind = data
            .get(at + 4..at + 8)
            .ok_or_else(|| malformed("the PNG file has no IEND chunk"))?;
        let end = at.saturating_add(8).saturating_add(length);
        let (Some(body), Some(crc)) = (data.get(at + 8..end), u32_at(data, end)) else {
            return Err(malformed(format!(
                "the PNG chunk at byte {at} is truncated"
            )));
        };
        let critical = kind.first().is_some_and(u8::is_ascii_uppercase);
        let damaged =
            !(checked && critical) && crc32(data.get(at + 4..end).unwrap_or_default()) != crc;
        if damaged && critical {
            return Err(malformed(format!(
                "the PNG chunk {} at byte {at} has a wrong CRC",
                String::from_utf8_lossy(kind)
            )));
        }
        at = end.saturating_add(4);
        // An ancillary chunk with a wrong CRC is left out, as libpng leaves it out.
        if damaged {
            continue;
        }
        if header.is_none() && kind != b"IHDR" {
            return Err(malformed("the PNG file does not start with an IHDR chunk"));
        }
        match kind {
            b"IHDR" => header = Some(png_header(body)?),
            b"PLTE" => palette = Some(body.to_vec()),
            b"tRNS" => transparency = Some(body.to_vec()),
            b"IDAT" => compressed.add(data, end - body.len()..end),
            b"IEND" => break,
            // A critical chunk this reader does not know (bit 5 of the first byte clear).
            [first, ..] if first.is_ascii_uppercase() => {
                return Err(unsupported(format!(
                    "the PNG file has a critical chunk {} this reader does not know",
                    String::from_utf8_lossy(kind)
                )));
            }
            _ => {}
        }
    }
    let Some(header) = header else {
        return Err(malformed("the PNG file has no IHDR chunk"));
    };
    let size = header
        .data_size()
        .filter(|&size| size <= MAX_PNG_DATA)
        .and_then(|size| usize::try_from(size).ok())
        .ok_or(Problem::TooLarge)?;

    let palette = match (header.color_type, palette) {
        (3, None) => return Err(malformed("the PNG palette image has no PLTE chunk")),
        (3, Some(palette))
            if palette.is_empty() || palette.len() % 3 != 0 || palette.len() > 768 =>
        {
            return Err(malformed(format!(
                "the PNG palette has {} bytes, not 3 for each of 1 to 256 entries",
                palette.len()
            )));
        }
        (3, Some(palette)) => Some(palette),
        // A palette suggested for a true colour image, or a forbidden one; neither
        // changes the image.
        _ => None,
    };
    // Transparency is part of the pixels for images with an alpha channel, and a tRNS
    // chunk there is not allowed (11.3.2.1); it is ignored, as decoders do. So is a tRNS
    // chunk of the wrong size for a greyscale or true colour image, and a palette's is
    // cut to the palette's entries.
    let transparency = match (header.color_type, transparency, &palette) {
        (0, Some(key), _) if key.len() == 2 => Some(key),
        (2, Some(key), _) if key.len() == 6 => Some(key),
        (3, Some(mut alpha), Some(palette)) => {
            // Only the entries that exist and that the bit depth can address.
            alpha.truncate((palette.len() / 3).min(1 << header.bits));
            Some(alpha)
        }
        _ => None,
    };

    let space = match (header.color_type, &palette) {
        (0 | 4, _) => ColorSpace::Gray,
        (3, Some(palette)) => {
            // As many entries as the bit depth addresses, so every index has a colour;
            // indices beyond the file's palette are black.
            let mut padded = palette.clone();
            padded.resize(3usize << header.bits, 0);
            ColorSpace::Indexed(padded)
        }
        _ => ColorSpace::Rgb,
    };
    // The colours are passed through unless the image is interlaced or has an alpha channel.
    let pass_through = !header.interlaced && matches!(header.color_type, 0 | 2 | 3);
    // The colour key that expresses a palette's transparency, if one does.
    let key = match &transparency {
        Some(alpha) if pass_through && header.color_type == 3 => palette_mask(alpha),
        _ => None,
    };
    let file = PngFile {
        header,
        size,
        palette,
        transparency,
        space,
        pass_through,
        key,
        compressed,
    };
    if file.taken_apart() {
        // Each pixel is taken apart, which takes far longer than its share of the data where
        // that is a bit: its colours and its alpha count as a byte for each sample, even
        // where the colours are passed through.
        let pixels = u64::from(header.width) * u64::from(header.height);
        let color = if matches!(header.color_type, 0 | 4) {
            1
        } else {
            3
        };
        let alpha = u64::from(header.has_alpha() || file.transparency.is_some());
        if pixels.saturating_mul(color + alpha) > MAX_PNG_DATA {
            return Err(Problem::TooLarge);
        }
    }
    Ok(file)
}

/// Reads a PNG file ([`png_file`]), checking that its data decompresses to the size the header
/// gives. The parts `parts` names for its width and height are cut out of its rows.
fn read_png<'t>(
    data: &[u8],
    turn: Turn<'t>,
    allowance: &mut ImageAllowance,
    parts: impl FnOnce(u32, u32) -> Vec<ImagePart>,
) -> std::result::Result<ReadImage<'t>, Problem> {
    let file = png_file(data, turn.checked)?;
    let taken_apart = file.taken_apart();
    let PngFile {
        header,
        size,
        palette,
        transparency,
        space,
        pass_through,
        key,
        compressed,
    } = file;
    // The bytes that the image takes in the file.
    let length = compressed.len();
    let keyed = transparency.as_deref().filter(|_| key.is_none());
    // An alpha of one bit is enough unless a palette has entries between.
    let alpha_bits = match keyed {
        Some(alpha) if header.color_type == 3 && alpha.iter().any(|a| !matches!(a, 0 | 255)) => 8,
        _ => 1,
    };
    let (width, height) = (header.width, header.height);
    let mut cuts = Cuts::new(parts(width, height), width, height, turn);
    // What the parts take is taken off their own allowance.
    if taken_apart && cuts.whole() {
        allowance.work(header.work(), length)?;
    }
    let samples_of = |channels: u8, bits: u8, filtered: bool| PixelRows {
        width,
        bits_per_pixel: usize::from(channels) * usize::from(bits),
        filtered,
    };
    // The colours of the parts are cut out of rows with the bits of the file, or of 8.
    let samples = if pass_through {
        samples_of(space.components(), header.bits, true)
    } else {
        let channels = if matches!(header.color_type, 0 | 4) {
            1
        } else {
            3
        };
        samples_of(channels, 8, !header.interlaced)
    };
    let with_alpha = header.has_alpha() || keyed.is_some();
    let alpha = with_alpha.then(|| {
        let bits = if header.has_alpha() { 8 } else { alpha_bits };
        samples_of(1, bits, header.has_alpha() && !header.interlaced)
    });
    let planes = [Some(samples), alpha];
    let pixels = u64::from(width) * u64::from(height);
    // The colours that are passed through are cut out of the rows of the file.
    let apart = [(!pass_through).then_some(samples), alpha];
    let apart = apart.into_iter().flatten().map(|rows| rows.all(height));
    let reading = Reading {
        file: data.len(),
        rows: size,
        memory: apart.fold(size, usize::saturating_add),
        height,
        pixels: if taken_apart { header.work() } else { 0 },
    };
    cuts.read_png(reading, planes, pixels, &mut allowance.parts);
    let read = |format, whole, cuts| ReadImage {
        width,
        height,
        format,
        whole,
        cuts,
    };
    if !cuts.whole() && !cuts.wanted() {
        return Ok(read(Format::Decoded { space }, None, cuts));
    }
    let (room, memory) = (allowance.parts.room, cuts.memory(&allowance.parts));
    if !header.interlaced && !cuts.whole() && cuts.go_by_rows(planes, reading, room, memory) {
        let by_rows = cuts.by_rows(planes, reading, &mut allowance.parts);
        let keyed = keyed.map(|transparency| Keyed {
            palette: palette.as_deref(),
            transparency,
            bits: alpha_bits,
        });
        let blocks = &mut allowance.blocks;
        cut_by_rows(header, (data, &compressed), size, keyed, blocks, by_rows)?;
        let format = if pass_through {
            Format::Png {
                space,
                bits: header.bits,
                mask: key.flatten(),
                alpha_bits,
            }
        } else {
            Format::Decoded { space }
        };
        return Ok(read(format, None, cuts));
    }
    if reading.memory > memory && !allowance.parts.anyway {
        cuts.refuse();
        return Ok(read(Format::Decoded { space }, None, cuts));
    }
    let (rows, blocks) = inflate((data, &compressed), size, allowance);
    cuts.read_blocks(blocks, &mut allowance.parts);
    let (rows, end) = rows?;
    check_filters(header, &rows)?;
    if pass_through {
        cuts.cut_samples(samples, &rows, &mut allowance.parts);
        let data = match end {
            _ if !cuts.whole() => None,
            // What follows the stream is not of the image.
            Some(end) => {
                let mut data = compressed;
                data.truncate(end);
                data.shrink_to_fit();
                Some(PngData::File(data))
            }
            // Nor is what follows the rows in the stream, which would go into the PDF with them.
            None => {
                if !taken_apart {
                    allowance.work(header.work(), length)?;
                }
                Some(PngData::Compressed(allowance.compress(&rows, length)?))
            }
        };
        let alpha = keyed
            .and_then(|keyed| keyed_alpha(header, rows, palette.as_deref(), keyed, alpha_bits));
        if let Some(alpha) = &alpha {
            let rows = samples_of(1, alpha_bits, false);
            cuts.cut_alpha(rows, alpha, &mut allowance.parts);
        }
        let (bits, mask) = (header.bits, key.flatten());
        let whole = if let Some(data) = data {
            let taken = match &data {
                PngData::File(_) => 0,
                PngData::Compressed(rows) => rows.room(),
            };
            let alpha = match alpha {
                Some(alpha) => Some(Plane {
                    bits: alpha_bits,
                    ..Plane::new(allowance.keep(alpha, length, taken)?, 1)
                }),
                None => None,
            };
            Some(Encoding::Png {
                data,
                space: space.clone(),
                bits,
                mask,
                alpha,
            })
        } else {
            None
        };
        let format = Format::Png {
            space,
            bits,
            mask,
            alpha_bits,
        };
        return Ok(read(format, whole, cuts));
    }
    if !header.interlaced {
        let whole = split(header, rows, &space, length, allowance, &mut cuts)?;
        return Ok(read(Format::Decoded { space }, whole, cuts));
    }
    let (colors, alpha) = decode(header, &rows, palette.as_deref(), transparency.as_deref());
    // Compressing takes room of its own, so what is read is given back first.
    drop(rows);
    let space = match space {
        ColorSpace::Indexed(_) => ColorSpace::Rgb,
        space => space,
    };
    cuts.cut_samples(samples, &colors, &mut allowance.parts);
    let alpha = alpha.filter(|alpha| alpha.iter().any(|&a| a != 255));
    if let Some(alpha) = &alpha {
        cuts.cut_alpha(samples_of(1, 8, false), alpha, &mut allowance.parts);
    }
    let whole = if cuts.whole() {
        let samples = allowance.keep(colors, length, 0)?;
        let alpha = match alpha {
            Some(alpha) => Some(allowance.keep(alpha, length, samples.room())?),
            None => None,
        };
        Some(Encoding::Decoded {
            samples: Plane::new(samples, usize::from(space.components())),
            space: space.clone(),
            alpha: alpha.map(|alpha| Plane::new(alpha, 1)),
        })
    } else {
        None
    };
    Ok(read(Format::Decoded { space }, whole, cuts))
}

/// What gives the pixels of a file without an alpha channel their alpha, of `bits` bits.
#[derive(Clone, Copy)]
struct Keyed<'a> {
    palette: Option<&'a [u8]>,
    transparency: &'a [u8],
    bits: u8,
}

/// Cuts the parts of `by_rows` out of the PNG image without interlacing whose `size` bytes of rows
/// the stream `compressed` of a file holds, row by row as it is decompressed. The alpha is that of
/// the file, or what `keyed` gives. The whole stream is read, and `blocks` counted, as [`inflate`]
/// does.
fn cut_by_rows(
    header: Header,
    compressed: (&[u8], &FileData),
    size: usize,
    keyed: Option<Keyed>,
    blocks: &mut usize,
    mut by_rows: ByRows,
) -> std::result::Result<(), Problem> {
    let width = usize::try_from(header.width).unwrap_or(usize::MAX);
    let length = usize::try_from(header.row_bytes(header.width.into())).unwrap_or(usize::MAX);
    let channels = usize::try_from(header.channels()).unwrap_or(1);
    let pixel = (channels * usize::from(header.bits)).div_ceil(8);
    let mut damage = None;
    let mut at = 0;
    let (mut unfiltered, mut previous) = (Vec::new(), Vec::new());
    if keyed.is_some() {
        (unfiltered, previous) = (vec![0; length], vec![0; length]);
    }
    let mut alpha_row = Vec::new();
    let mut cut_row = |row: &[u8], blocks: usize| {
        #[cfg(test)]
        ROWS_CUT.with(|rows| rows.set(rows.get() + 1));
        let Some((&filter, bytes)) = row.split_first() else {
            return;
        };
        if filter > 4 {
            damage.get_or_insert_with(|| unknown_filter(at, filter));
        }
        at += row.len();
        if header.has_alpha() {
            let rows = Rows {
                data: row,
                width,
                channels,
                bytes: usize::from(header.bits / 8),
            };
            let samples = rows.plane(0..channels - 1);
            by_rows.row(&samples, Some(&rows.plane(channels - 1..channels)), blocks);
        } else if let Some(Keyed {
            palette,
            transparency,
            bits,
        }) = keyed
        {
            unfiltered.copy_from_slice(bytes);
            unfilter(filter, &mut unfiltered, &previous, pixel);
            alpha_row.clear();
            alpha_of_row(
                header,
                &unfiltered,
                palette,
                transparency,
                bits,
                &mut alpha_row,
            );
            by_rows.row(row, Some(&alpha_row), blocks);
            std::mem::swap(&mut unfiltered, &mut previous);
        } else {
            by_rows.row(row, None, blocks);
        }
    };
    // The beginning of a row whose end is not decompressed yet.
    let mut begun: Vec<u8> = Vec::new();
    let mut ring = vec![0; RING];
    let (read, result) = decompress_each(
        compressed,
        size,
        blocks,
        &mut ring,
        true,
        |mut piece, blocks| {
            while !piece.is_empty() {
                let missing = 1 + length - begun.len();
                let Some((end, rest)) = piece.split_at_checked(missing) else {
                    begun.extend_from_slice(piece);
                    return;
                };
                if begun.is_empty() {
                    cut_row(end, blocks);
                } else {
                    begun.extend_from_slice(end);
                    cut_row(&begun, blocks);
                    begun.clear();
                }
                piece = rest;
            }
        },
    );
    let result = result.and(damage.map_or(Ok(()), Err));
    match &result {
        Ok(()) => by_rows.finish(read),
        Err(_) => by_rows.give_up(read),
    }
    result
}

/// The parts of the JPEG file `data` that `parts` names.
fn read_jpeg_parts<'t>(
    data: &[u8],
    turn: Turn<'t>,
    allowance: &mut ImageAllowance,
    parts: impl FnOnce(u32, u32) -> Vec<ImagePart>,
) -> std::result::Result<ReadImage<'t>, Problem> {
    let JpegFile {
        width,
        height,
        components,
        adobe,
        data: kept,
        end,
    } = read_jpeg(data)?;
    let mut cuts = Cuts::new(parts(width, height), width, height, turn);
    // What follows the image in the file is no part of its picture.
    let file = data.get(..end).unwrap_or(data);
    cuts.cut_jpeg(file, &mut allowance.parts);
    Ok(ReadImage {
        width,
        height,
        format: Format::Jpeg { components, adobe },
        whole: cuts.whole().then_some(Encoding::Jpeg {
            components,
            adobe,
            data: kept,
        }),
        cuts,
    })
}

/// The alpha of each pixel, of `bits` bits, that the `transparency` of a file without an
/// alpha channel and without interlacing gives its checked `rows`; `None` if every pixel is
/// opaque. It is written over the rows, where it is no longer than they are.
fn keyed_alpha(
    header: Header,
    mut rows: Vec<u8>,
    palette: Option<&[u8]>,
    transparency: &[u8],
    bits: u8,
) -> Option<Vec<u8>> {
    let width = usize::try_from(header.width).unwrap_or(usize::MAX);
    let length = usize::try_from(header.row_bytes(header.width.into())).unwrap_or(usize::MAX);
    let pixel = usize::try_from(header.channels()).unwrap_or(1) * usize::from(header.bits);
    let height = usize::try_from(header.height).unwrap_or(usize::MAX);
    let row_bytes = width.saturating_mul(bits.into()).div_ceil(8);
    let size = row_bytes.saturating_mul(height);
    let mut apart = (row_bytes > 1 + length).then(|| vec![0; size]);
    let (mut row, mut previous) = (vec![0; length], vec![0; length]);
    let mut samples = Vec::with_capacity(row_bytes);
    let mut opaque = true;
    for y in 0..height {
        let filtered = rows.get(y * (1 + length)..)?.get(..1 + length)?;
        let (&filter, bytes) = filtered.split_first()?;
        row.copy_from_slice(bytes);
        unfilter(filter, &mut row, &previous, pixel.div_ceil(8));
        samples.clear();
        opaque &= alpha_of_row(header, &row, palette, transparency, bits, &mut samples);
        std::mem::swap(&mut row, &mut previous);
        // The rows before the next begin where those of the alpha end, or after that.
        let out = apart.as_mut().unwrap_or(&mut rows);
        let out = out.get_mut(y * row_bytes..)?.get_mut(..row_bytes)?;
        out.copy_from_slice(&samples);
    }
    let mut alpha = apart.unwrap_or(rows);
    alpha.truncate(size);
    alpha.shrink_to_fit();
    (!opaque).then_some(alpha)
}

/// Adds the alpha of each pixel of `row`, whose filter is undone, to `samples`, as
/// [`keyed_alpha`] gives it, and says whether every pixel is opaque.
fn alpha_of_row(
    header: Header,
    row: &[u8],
    palette: Option<&[u8]>,
    transparency: &[u8],
    bits: u8,
    samples: &mut Vec<u8>,
) -> bool {
    let width = usize::try_from(header.width).unwrap_or(usize::MAX);
    let alpha = (0..width).map(|i| pixel_at(header, row, i, palette, Some(transparency)).1);
    let (mut byte, mut opaque) = (0, true);
    for (i, alpha) in alpha.enumerate() {
        opaque &= alpha == 255;
        if bits == 8 {
            samples.push(alpha);
            continue;
        }
        byte |= u8::from(alpha == 255) << (7 - i % 8);
        if i % 8 == 7 || i + 1 == width {
            samples.push(std::mem::take(&mut byte));
        }
    }
    opaque
}

/// The colours and the alpha of the checked rows `data` of an image that has both and is not
/// interlaced, each filtered as it is ([`Rows::plane`]); its file has them in `compressed`
/// bytes. The parts of `cuts` are cut out of both; `None` if the whole image is not among
/// them.
fn split(
    header: Header,
    data: Vec<u8>,
    space: &ColorSpace,
    compressed: usize,
    allowance: &mut ImageAllowance,
    cuts: &mut Cuts,
) -> std::result::Result<Option<Encoding>, Problem> {
    let plane_of = |channels: usize| PixelRows {
        width: header.width,
        bits_per_pixel: 8 * channels,
        filtered: true,
    };
    let width = usize::try_from(header.width).unwrap_or(usize::MAX);
    let channels = usize::from(space.components());
    let rows = Rows {
        data: &data,
        width,
        channels: channels + 1,
        bytes: usize::from(header.bits / 8),
    };
    let alpha = rows.plane(channels..channels + 1);
    let mut opaque = true;
    unfiltered_rows(&alpha, width, 1, |row| {
        opaque = row.iter().all(|&a| a == 255);
        opaque
    });
    let alpha = (!opaque).then_some(alpha);
    if let Some(alpha) = &alpha {
        cuts.cut_alpha(plane_of(1), alpha, &mut allowance.parts);
    }
    // The parts need no more of it, and the colours take room of their own.
    let alpha = match alpha.filter(|_| cuts.whole()) {
        Some(alpha) => Some(Plane::filtered(
            alpha,
            (width, 1),
            allowance,
            (compressed, 0),
        )?),
        None => None,
    };
    let taken = alpha.as_ref().map_or(0, |alpha| alpha.data.room());
    let samples = rows.plane(0..channels);
    // Compressing takes room of its own, so what is read is given back first.
    drop(data);
    cuts.cut_samples(plane_of(channels), &samples, &mut allowance.parts);
    if !cuts.whole() {
        return Ok(None);
    }
    Ok(Some(Encoding::Decoded {
        samples: Plane::filtered(samples, (width, channels), allowance, (compressed, taken))?,
        space: space.clone(),
        alpha,
    }))
}

/// The header's fields, checked (PNG specification, 11.2.2).
fn png_header(body: &[u8]) -> std::result::Result<Header, Problem> {
    let (Some(width), Some(height), Some(&[bits, color_type, compression, filter, interlace])) = (
        u32_at(body, 0),
        u32_at(body, 4),
        body.get(8..13)
            .and_then(|rest| <&[u8; 5]>::try_from(rest).ok()),
    ) else {
        return Err(malformed("the PNG IHDR chunk is not 13 bytes long"));
    };
    if body.len() != 13 {
        return Err(malformed("the PNG IHDR chunk is not 13 bytes long"));
    }
    let limit = 1 << 31;
    if width == 0 || height == 0 || width >= limit || height >= limit {
        return Err(malformed(format!(
            "the PNG image is {width} x {height} pixels; each side must be 1 to 2^31 - 1"
        )));
    }
    let allowed: &[u8] = match color_type {
        0 => &[1, 2, 4, 8, 16],
        3 => &[1, 2, 4, 8],
        2 | 4 | 6 => &[8, 16],
        _ => {
            return Err(malformed(format!(
                "the PNG colour type {color_type} does not exist"
            )));
        }
    };
    if !allowed.contains(&bits) {
        return Err(malformed(format!(
            "the PNG bit depth {bits} is not allowed for colour type {color_type}"
        )));
    }
    if compression != 0 || filter != 0 {
        return Err(unsupported(format!(
            "the PNG compression method {compression} or filter method {filter} is not the \
             standard one, 0"
        )));
    }
    if interlace > 1 {
        return Err(malformed(format!(
            "the PNG interlace method {interlace} does not exist"
        )));
    }
    Ok(Header {
        width,
        height,
        bits,
        color_type,
        interlaced: interlace == 1,
    })
}

/// The colour-key mask of palette transparency, if PDF can express it: the fully
/// transparent entries form one range of indices and every other entry is opaque
/// (ISO 32000-1, 8.9.6.4). `Some(None)` if every entry is opaque.
fn palette_mask(alpha: &[u8]) -> Option<Option<(u8, u8)>> {
    if alpha.iter().any(|&a| a != 0 && a != 255) {
        return None;
    }
    let first = alpha.iter().position(|&a| a == 0);
    let last = alpha.iter().rposition(|&a| a == 0);
    match (first, last) {
        (Some(first), Some(last)) => {
            let range = alpha.get(first..=last).unwrap_or_default();
            if range.iter().all(|&a| a == 0) {
                Some(Some((u8::try_from(first).ok()?, u8::try_from(last).ok()?)))
            } else {
                None
            }
        }
        _ => Some(None),
    }
}

#[cfg(test)]
thread_local! {
    /// How many times the data of a PNG file was decompressed on this thread.
    static INFLATED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };

    /// How many rows of PNG files were cut one by one as they were decompressed on this thread.
    static ROWS_CUT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The bytes of a stream decompressed at a time where they are not kept: a power of two, and no
/// less than the 32 KiB that a stream refers back to.
const RING: usize = 1 << 16;

/// Decompresses the zlib stream `compressed` of a file and checks that it holds at least `size`
/// bytes; data after them is ignored, as decoders ignore it. Its blocks are counted, and those
/// that are more than its length lets expect are taken off `allowance`. Returns the data, with
/// where the stream ends ([`decompress_each`]), and how many blocks were read, those of damaged
/// data included.
fn inflate(
    compressed: (&[u8], &FileData),
    size: usize,
    allowance: &mut ImageAllowance,
) -> (std::result::Result<Inflated, Problem>, usize) {
    // A byte more shows whether the stream goes on after them.
    let mut data = vec![0; size.saturating_add(1)];
    let left = &mut allowance.blocks;
    let (blocks, result) = decompress_each(compressed, size, left, &mut data, false, |_, _| ());
    data.truncate(size);
    (result.map(|end| (data, end)), blocks)
}

/// The rows of a PNG image, and where the stream ends that holds them and nothing else.
type Inflated = (Vec<u8>, Option<usize>);

/// Decompresses `compressed` as [`inflate`] does, with `left` of the blocks that the allowance
/// has, into `out`: all of it and a byte more, or if `out` is a `ring`, over what is there each
/// time it is full. Calls `each` with each piece of the first `size` bytes, and the blocks before
/// its end. Returns how many blocks were read, whether or not they are damaged, and where the
/// stream ends in `compressed`; `None` if it goes on after the first `size` bytes, of which no
/// more than fits is decompressed.
fn decompress_each(
    (file, compressed): (&[u8], &FileData),
    size: usize,
    left: &mut usize,
    out: &mut [u8],
    ring: bool,
    mut each: impl FnMut(&[u8], usize),
) -> (usize, std::result::Result<Option<usize>, Problem>) {
    #[cfg(test)]
    INFLATED.with(|times| times.set(times.get() + 1));
    let mut flags = TINFL_FLAG_PARSE_ZLIB_HEADER | TINFL_FLAG_STOP_ON_BLOCK_BOUNDARY;
    if !ring {
        flags |= TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    }
    let expected = compressed.len() / ImageAllowance::BYTES_PER_BLOCK;
    let most = expected.saturating_add(*left);
    let mut blocks = 0;
    let mut decompressor = Box::<DecompressorOxide>::default();
    let (mut written, mut at) = (0_usize, 0);
    let mut pieces = compressed.pieces(file).peekable();
    let mut rest = pieces.next().unwrap_or_default();
    let result = loop {
        let last = pieces.peek().is_none();
        let more = if last { 0 } else { TINFL_FLAG_HAS_MORE_INPUT };
        let (status, from, to) = decompress(&mut decompressor, rest, out, at, flags | more);
        rest = rest.get(from..).unwrap_or_default();
        let piece = to.min(size.saturating_sub(written));
        each(out.get(at..at + piece).unwrap_or_default(), blocks);
        written = written.saturating_add(to);
        at += to;
        match status {
            // The stream holds more than `size` bytes, whatever comes after them.
            _ if written > size => break Ok(None),
            TINFLStatus::BlockBoundary => {
                if blocks == most {
                    break Err(Problem::AllowanceUsedUp);
                }
                blocks += 1;
            }
            TINFLStatus::HasMoreOutput if ring => at = 0,
            // The stream goes on in the next piece, if only with its end.
            TINFLStatus::HasMoreOutput | TINFLStatus::NeedsMoreInput
                if rest.is_empty() && !last =>
            {
                rest = pieces.next().unwrap_or_default();
            }
            TINFLStatus::Done if written == size => {
                let after = pieces.map(<[u8]>::len).sum::<usize>() + rest.len();
                break Ok(Some(compressed.len().saturating_sub(after)));
            }
            TINFLStatus::Done => {
                break Err(malformed(format!(
                    "the PNG image data decompresses to {written} bytes, not {size}"
                )));
            }
            status => {
                let output = Vec::new();
                let error = DecompressError { status, output };
                break Err(malformed(format!("the PNG image data is damaged: {error}")));
            }
        }
    };
    *left -= blocks.saturating_sub(expected).min(*left);
    (blocks, result)
}

/// The error for a row, at byte `at` of the image's rows, that has no filter type there is.
fn unknown_filter(at: usize, filter: u8) -> Problem {
    malformed(format!(
        "the PNG row at byte {at} of the image data has filter type {filter}"
    ))
}

/// Fails unless every row of every pass starts with one of the five filter types.
fn check_filters(header: Header, rows: &[u8]) -> std::result::Result<(), Problem> {
    let mut at = 0;
    for pass in header.passes().iter().filter(|pass| pass.width > 0) {
        let length = usize::try_from(1 + header.row_bytes(pass.width)).unwrap_or(usize::MAX);
        for _ in 0..pass.height {
            match rows.get(at) {
                Some(0..=4) => at += length,
                Some(&filter) => return Err(unknown_filter(at, filter)),
                None => return Err(malformed("the PNG image data is truncated")),
            }
        }
    }
    Ok(())
}

/// Decodes the filtered `rows` of a checked image into 8-bit greyscale or RGB samples and
/// an alpha value per pixel, `None` for an image that cannot be transparent.
fn decode(
    header: Header,
    rows: &[u8],
    palette: Option<&[u8]>,
    transparency: Option<&[u8]>,
) -> (Vec<u8>, Option<Vec<u8>>) {
    let color = match header.color_type {
        0 | 4 => 1,
        _ => 3,
    };
    let has_alpha = matches!(header.color_type, 4 | 6) || transparency.is_some();
    let pixels =
        usize::try_from(u64::from(header.width) * u64::from(header.height)).unwrap_or(usize::MAX);
    let mut samples = vec![0; pixels.saturating_mul(color)];
    let mut alpha = vec![255; if has_alpha { pixels } else { 0 }];
    let channels = usize::try_from(header.channels()).unwrap_or(1);
    let bytes_per_pixel = (channels * usize::from(header.bits)).div_ceil(8);
    let width = usize::try_from(header.width).unwrap_or(usize::MAX);

    let mut at = 0;
    for pass in header.passes().iter().filter(|pass| pass.width > 0) {
        let length = usize::try_from(header.row_bytes(pass.width)).unwrap_or(usize::MAX);
        let mut previous = vec![0; length];
        let mut row = vec![0; length];
        for j in 0..pass.height {
            let filter = rows.get(at).copied().unwrap_or(0);
            row.copy_from_slice(rows.get(at + 1..at + 1 + length).unwrap_or(&previous));
            at += 1 + length;
            unfilter(filter, &mut row, &previous, bytes_per_pixel);
            let y = usize::try_from(pass.y + j * pass.dy).unwrap_or(usize::MAX);
            for i in 0..pass.width {
                let x = usize::try_from(pass.x + i * pass.dx).unwrap_or(usize::MAX);
                let pixel = y.saturating_mul(width).saturating_add(x);
                let i = usize::try_from(i).unwrap_or(usize::MAX);
                let (rgb, a) = pixel_at(header, &row, i, palette, transparency);
                if let Some(out) = samples.get_mut(pixel * color..(pixel + 1) * color) {
                    out.copy_from_slice(rgb.get(..color).unwrap_or_default());
                }
                if let Some(out) = alpha.get_mut(pixel) {
                    *out = a;
                }
            }
            std::mem::swap(&mut previous, &mut row);
        }
    }
    (samples, has_alpha.then_some(alpha))
}

/// Undoes a row's filter (PNG specification, 7.3 and 9), given the row above it. A row is whole
/// pixels, or bytes of pixels of less than a byte.
pub(crate) fn unfilter(filter: u8, row: &mut [u8], previous: &[u8], bytes_per_pixel: usize) {
    // A PNG pixel takes one of these numbers of bytes: each has loops of its own.
    match bytes_per_pixel {
        1 => unfilter_pixels::<1>(filter, row, previous),
        2 => unfilter_pixels::<2>(filter, row, previous),
        3 => unfilter_pixels::<3>(filter, row, previous),
        4 => unfilter_pixels::<4>(filter, row, previous),
        6 => unfilter_pixels::<6>(filter, row, previous),
        _ => unfilter_pixels::<8>(filter, row, previous),
    }
}

/// [`unfilter`] for pixels of `N` bytes.
fn unfilter_pixels<const N: usize>(filter: u8, row: &mut [u8], previous: &[u8]) {
    let (mut left, mut up_left) = ([0; N], [0; N]);
    let pixels = row.chunks_exact_mut(N).zip(previous.chunks_exact(N));
    match filter {
        1 => {
            for (pixel, _) in pixels {
                for (byte, left) in pixel.iter_mut().zip(&mut left) {
                    *left = byte.wrapping_add(*left);
                    *byte = *left;
                }
            }
        }
        2 => {
            for (byte, &up) in row.iter_mut().zip(previous) {
                *byte = byte.wrapping_add(up);
            }
        }
        3 => {
            for (pixel, up) in pixels {
                for ((byte, left), &up) in pixel.iter_mut().zip(&mut left).zip(up) {
                    *left = byte.wrapping_add(average(*left, up));
                    *byte = *left;
                }
            }
        }
        4 => {
            for (pixel, up) in pixels {
                let before = left.iter_mut().zip(&mut up_left);
                for ((byte, (left, up_left)), &up) in pixel.iter_mut().zip(before).zip(up) {
                    *left = byte.wrapping_add(paeth(*left, up, *up_left));
                    *byte = *left;
                    *up_left = up;
                }
            }
        }
        _ => {}
    }
}

/// What the filter type 3 predicts (PNG specification, 9.2).
pub(crate) fn average(left: u8, up: u8) -> u8 {
    ((u16::from(left) + u16::from(up)) / 2) as u8
}

/// The Paeth predictor (PNG specification, 9.4) of the bytes to the left, above and above to
/// the left. It gives what the distances of the specification do: the larger of `a` and `b` if
/// `c` is so low that `a + b - c` is nearest to that, the smaller if it is so high, else `c`.
/// Without a branch, since on the rows of a photo no branch here can be foreseen.
pub(crate) fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (low, high) = (a.min(b), a.max(b));
    let turn = 3 * i16::from(c) - i16::from(a) - i16::from(b);
    // All bits, or none.
    let mask = |all: bool| u8::from(all).wrapping_neg();
    let (is_high, is_low) = (mask(turn <= i16::from(low)), mask(i16::from(high) <= turn));
    (high & is_high) | (!is_high & ((low & is_low) | (c & !is_low)))
}

/// The colour, as up to three 8-bit samples, and the alpha of pixel `i` of an unfiltered
/// row.
fn pixel_at(
    header: Header,
    row: &[u8],
    i: usize,
    palette: Option<&[u8]>,
    transparency: Option<&[u8]>,
) -> ([u8; 3], u8) {
    let bits = usize::from(header.bits);
    let channels = usize::try_from(header.channels()).unwrap_or(1);
    // Sample `c` at the image's bit depth.
    let sample = |c: usize| -> u16 {
        let index = i * channels + c;
        match bits {
            16 => u16_at(row, 2 * index).unwrap_or(0),
            8 => row.get(index).copied().map_or(0, u16::from),
            _ => {
                let bit = index * bits;
                let byte = row.get(bit / 8).copied().unwrap_or(0);
                let shift = 8 - bits - bit % 8;
                u16::from(byte >> shift) & ((1 << bits) - 1)
            }
        }
    };
    // A sample scaled to 8 bits: the high byte of a 16-bit one, a smaller one stretched
    // so that its largest value is 255.
    let eight = |value: u16| -> u8 {
        match bits {
            16 => (value >> 8) as u8,
            8 => value as u8,
            _ => (u32::from(value) * 255 / ((1 << bits) - 1)) as u8,
        }
    };
    // A colour is transparent if its samples equal those of the tRNS chunk, compared at
    // the image's bit depth (11.3.2.1).
    let keyed = |values: &[u16]| -> u8 {
        let is_key = transparency.is_some_and(|key| {
            let mut samples = values.iter().enumerate();
            samples.all(|(c, &value)| u16_at(key, 2 * c) == Some(value))
        });
        if is_key { 0 } else { 255 }
    };
    match header.color_type {
        0 => {
            let gray = sample(0);
            ([eight(gray), 0, 0], keyed(&[gray]))
        }
        2 => {
            let rgb = [sample(0), sample(1), sample(2)];
            ([eight(rgb[0]), eight(rgb[1]), eight(rgb[2])], keyed(&rgb))
        }
        3 => {
            let index = usize::from(sample(0));
            let entry = palette
                .and_then(|palette| palette.get(3 * index..3 * index + 3))
                .unwrap_or(&[0, 0, 0]);
            let alpha = transparency
                .and_then(|alpha| alpha.get(index))
                .copied()
                .unwrap_or(255);
            (
                [
                    entry.first().copied().unwrap_or(0),
                    entry.get(1).copied().unwrap_or(0),
                    entry.get(2).copied().unwrap_or(0),
                ],
                alpha,
            )
        }
        4 => ([eight(sample(0)), 0, 0], eight(sample(1))),
        _ => (
            [eight(sample(0)), eight(sample(1)), eight(sample(2))],
            eight(sample(3)),
        ),
    }
}

/// The CRC-32 of PNG chunks (PNG specification, annex D).
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// The operators that draw an image resource `/Im<resource>` where `matrix` takes the unit
/// square, which an image fills in its own space.
pub(crate) fn draw_operators(resource: usize, matrix: [f64; 6]) -> String {
    let matrix = matrix.map(number).join(" ");
    format!("q\n{matrix} cm\n/Im{resource} Do\nQ\n")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io;

    use miniz_oxide::deflate::compress_to_vec_zlib;
    use miniz_oxide::inflate::decompress_to_vec_zlib;

    use super::*;
    use crate::UncutPart;
    use crate::document::LOOKED_AT;

    /// A PNG file made from pixels, to test the reader with: every colour type, bit depth,
    /// filter and interlacing.
    #[derive(Clone)]
    pub(crate) struct Png {
        width: u32,
        height: u32,
        color_type: u8,
        bits: u8,
        pub(crate) interlaced: bool,
        /// The samples of each pixel, row by row, at the bit depth.
        pixels: Vec<Vec<u16>>,
        palette: Option<Vec<u8>>,
        transparency: Option<Vec<u8>>,
        /// The filter type of the rows; 5 cycles through all five.
        filter: u8,
    }

    impl Png {
        /// An image of pseudo-random samples.
        pub(crate) fn new(width: u32, height: u32, color_type: u8, bits: u8) -> Self {
            let channels = match color_type {
                2 => 3,
                4 => 2,
                6 => 4,
                _ => 1,
            };
            let mut seed: u32 = width * 31 + height * 7 + u32::from(color_type) + u32::from(bits);
            let mut next = || {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 8) as u16
            };
            let max = if bits == 16 {
                u16::MAX
            } else {
                (1 << bits) - 1
            };
            let pixels = (0..width * height)
                .map(|_| (0..channels).map(|_| next() & max).collect())
                .collect();
            Self {
                width,
                height,
                color_type,
                bits,
                interlaced: false,
                pixels,
                palette: (color_type == 3)
                    .then(|| (0..=255).flat_map(|i| [i, 255 - i, i / 2]).collect()),
                transparency: None,
                filter: 5,
            }
        }

        fn row(&self, pixels: &[Vec<u16>]) -> Vec<u8> {
            let bits = usize::from(self.bits);
            let samples: Vec<u16> = pixels.iter().flatten().copied().collect();
            let mut row = vec![0u8; (samples.len() * bits).div_ceil(8)];
            for (index, &value) in samples.iter().enumerate() {
                match bits {
                    16 => row[2 * index..2 * index + 2].copy_from_slice(&value.to_be_bytes()),
                    8 => row[index] = value as u8,
                    _ => {
                        let bit = index * bits;
                        row[bit / 8] |= (value as u8) << (8 - bits - bit % 8);
                    }
                }
            }
            row
        }

        /// The filtered rows of the image or of each Adam7 pass, written here from the
        /// PNG specification rather than with the reader's code.
        fn rows(&self) -> Vec<u8> {
            let bpp = (self.pixels[0].len() * usize::from(self.bits)).div_ceil(8);
            // Where each pass starts and how far apart its pixels are (8.2).
            let passes: &[(u32, u32, u32, u32)] = if self.interlaced {
                &[
                    (0, 0, 8, 8),
                    (4, 0, 8, 8),
                    (0, 4, 4, 8),
                    (2, 0, 4, 4),
                    (0, 2, 2, 4),
                    (1, 0, 2, 2),
                    (0, 1, 1, 2),
                ]
            } else {
                &[(0, 0, 1, 1)]
            };
            let mut out = Vec::new();
            let mut count = 0u8;
            for &(x0, y0, dx, dy) in passes {
                let xs: Vec<u32> = (x0..self.width).step_by(dx as usize).collect();
                if xs.is_empty() {
                    continue;
                }
                let mut previous: Vec<u8> = Vec::new();
                for y in (y0..self.height).step_by(dy as usize) {
                    let pixels: Vec<Vec<u16>> = xs
                        .iter()
                        .map(|&x| self.pixels[(y * self.width + x) as usize].clone())
                        .collect();
                    let raw = self.row(&pixels);
                    let filter = if self.filter == 5 {
                        count % 5
                    } else {
                        self.filter
                    };
                    count = count.wrapping_add(1);
                    out.push(filter);
                    for i in 0..raw.len() {
                        let left = if i >= bpp { raw[i - bpp] } else { 0 };
                        let up = previous.get(i).copied().unwrap_or(0);
                        let up_left = if i >= bpp {
                            previous.get(i - bpp).copied().unwrap_or(0)
                        } else {
                            0
                        };
                        let predictor = match filter {
                            1 => left,
                            2 => up,
                            3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                            4 => {
                                // The Paeth predictor as the specification gives it (9.4).
                                let (a, b, c) =
                                    (i16::from(left), i16::from(up), i16::from(up_left));
                                let p = a + b - c;
                                let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                                if pa <= pb && pa <= pc {
                                    left
                                } else if pb <= pc {
                                    up
                                } else {
                                    up_left
                                }
                            }
                            _ => 0,
                        };
                        out.push(raw[i].wrapping_sub(predictor));
                    }
                    previous = raw;
                }
            }
            out
        }

        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(body);
            let crc = crc32(&[&kind[..], body].concat());
            out.extend_from_slice(&crc.to_be_bytes());
        }

        fn header(&self) -> Vec<u8> {
            let mut body = Vec::new();
            body.extend_from_slice(&self.width.to_be_bytes());
            body.extend_from_slice(&self.height.to_be_bytes());
            body.extend_from_slice(&[self.bits, self.color_type, 0, 0, u8::from(self.interlaced)]);
            body
        }

        fn encode_with(&self, data: &[u8]) -> Vec<u8> {
            // Two IDAT chunks, which the reader joins.
            self.encode_split(data, data.len().div_ceil(2))
        }

        /// The file with the zlib stream `data` in IDAT chunks of `length` bytes.
        fn encode_split(&self, data: &[u8], length: usize) -> Vec<u8> {
            let mut out = PNG_SIGNATURE.to_vec();
            Self::chunk(&mut out, b"IHDR", &self.header());
            if let Some(palette) = &self.palette {
                Self::chunk(&mut out, b"PLTE", palette);
            }
            if let Some(transparency) = &self.transparency {
                Self::chunk(&mut out, b"tRNS", transparency);
            }
            for (number, data) in data.chunks(length).enumerate() {
                if number == 1 {
                    Self::chunk(&mut out, b"tEXt", b"Comment\0between data chunks");
                }
                Self::chunk(&mut out, b"IDAT", data);
            }
            Self::chunk(&mut out, b"IEND", b"");
            out
        }

        pub(crate) fn encode(&self) -> Vec<u8> {
            self.encode_with(&compress_to_vec_zlib(&self.rows(), 6))
        }

        /// The 8-bit samples and alpha the image decodes to, by the PNG specification.
        fn expected(&self) -> (Vec<u8>, Vec<u8>) {
            let eight = |v: u16| match self.bits {
                16 => (v >> 8) as u8,
                8 => v as u8,
                b => (u32::from(v) * 255 / ((1 << b) - 1)) as u8,
            };
            let mut samples = Vec::new();
            let mut alpha = Vec::new();
            for pixel in &self.pixels {
                match self.color_type {
                    3 => {
                        let i = usize::from(pixel[0]);
                        let palette = self.palette.as_deref().unwrap();
                        samples.extend(palette.get(3 * i..3 * i + 3).unwrap_or(&[0, 0, 0]));
                        let t = self.transparency.as_deref().unwrap_or(&[]);
                        alpha.push(t.get(i).copied().unwrap_or(255));
                    }
                    0 | 2 => {
                        samples.extend(pixel.iter().map(|&v| eight(v)));
                        let key: Option<Vec<u16>> = self.transparency.as_ref().map(|t| {
                            t.chunks(2)
                                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                                .collect()
                        });
                        alpha.push(if key.as_ref() == Some(pixel) { 0 } else { 255 });
                    }
                    _ => {
                        let (color, a) = pixel.split_at(pixel.len() - 1);
                        samples.extend(color.iter().map(|&v| eight(v)));
                        alpha.push(eight(a[0]));
                    }
                }
            }
            (samples, alpha)
        }
    }

    /// The colours of an image as samples of 8 bits, with their colour space, and its alpha,
    /// however they are kept.
    fn decoded(image: &Image) -> (Vec<u8>, ColorSpace, Option<Vec<u8>>) {
        let width = image.inner.width as usize;
        let (samples, space, alpha) = match &image.inner.encoding {
            Encoding::Decoded {
                samples,
                space,
                alpha,
            } => (
                samples.samples(width).unwrap().into_owned(),
                space.clone(),
                alpha,
            ),
            Encoding::Png {
                data,
                space,
                bits,
                mask: None,
                alpha,
            } => {
                let header = Header {
                    width: image.inner.width,
                    height: image.inner.height,
                    bits: *bits,
                    color_type: match space {
                        ColorSpace::Gray => 0,
                        ColorSpace::Indexed(_) => 3,
                        _ => 2,
                    },
                    interlaced: false,
                };
                let rows = decompress_to_vec_zlib(&image.inner.png_data(data)).unwrap();
                let (palette, space) = match space {
                    ColorSpace::Indexed(palette) => (Some(&palette[..]), ColorSpace::Rgb),
                    space => (None, space.clone()),
                };
                (decode(header, &rows, palette, None).0, space, alpha)
            }
            other => panic!("not decoded: {other:?}"),
        };
        let alpha = alpha.as_ref().map(|alpha| {
            let samples = alpha.samples(width).unwrap();
            if alpha.bits == 8 {
                return samples.into_owned();
            }
            let rows = samples.chunks(width.div_ceil(8));
            rows.flat_map(|row| {
                // The bits after the last pixel of a row are zero.
                let after = 0x7F_u8 >> ((width - 1) % 8);
                assert_eq!(row[row.len() - 1] & after, 0);
                (0..width).map(|i| {
                    if row[i / 8] << (i % 8) & 0x80 == 0 {
                        0
                    } else {
                        255
                    }
                })
            })
            .collect()
        });
        (samples, space, alpha)
    }

    const KINDS: [(u8, &[u8]); 5] = [
        (0, &[1, 2, 4, 8, 16]),
        (2, &[8, 16]),
        (3, &[1, 2, 4, 8]),
        (4, &[8, 16]),
        (6, &[8, 16]),
    ];

    const SIZES: [(u32, u32); 6] = [(1, 1), (3, 5), (8, 8), (9, 9), (17, 3), (2, 33)];

    #[test]
    fn passes_plain_png_files_through() {
        for (color_type, depths) in KINDS.iter().filter(|(t, _)| matches!(t, 0 | 2 | 3)) {
            for &bits in *depths {
                for (width, height) in SIZES {
                    let png = Png::new(width, height, *color_type, bits);
                    let image = Image::from_bytes(png.encode()).unwrap();
                    assert_eq!((image.width(), image.height()), (width, height));
                    let Encoding::Png {
                        data,
                        space,
                        bits: written,
                        mask,
                        alpha: None,
                    } = &image.inner.encoding
                    else {
                        panic!("type {color_type} at {bits} bits was not passed through");
                    };
                    assert_eq!(
                        image.inner.png_data(data),
                        compress_to_vec_zlib(&png.rows(), 6)
                    );
                    assert_eq!((*written, *mask), (bits, None));
                    assert_eq!(image.needs_pdf_15(), bits == 16);
                    match space {
                        ColorSpace::Indexed(palette) => {
                            // Every index the bit depth can address has a colour.
                            assert_eq!(palette.len(), 3 << bits);
                            assert_eq!(&palette[..], &png.palette.as_ref().unwrap()[..3 << bits]);
                        }
                        space => {
                            assert_eq!(
                                *space,
                                if *color_type == 0 {
                                    ColorSpace::Gray
                                } else {
                                    ColorSpace::Rgb
                                }
                            );
                        }
                    }
                }
            }
        }
    }

    impl Png {
        /// The image of the part from column `x` and row `y` on.
        fn cut(&self, x: u32, y: u32, width: u32, height: u32) -> Self {
            let pixels = (y..y + height)
                .flat_map(|row| (x..x + width).map(move |column| row * self.width + column))
                .map(|pixel| self.pixels[pixel as usize].clone())
                .collect();
            Self {
                width,
                height,
                pixels,
                ..self.clone()
            }
        }
    }

    /// The parts the tests cut out of an image: each side and corner, one pixel, and a
    /// part away from all sides, as far as the image has room for them.
    fn parts(width: u32, height: u32) -> Vec<[u32; 4]> {
        let (w, h) = (width, height);
        let mut parts = vec![[0, 0, 1, 1], [w - 1, h - 1, 1, 1], [w / 2, h / 2, 1, 1]];
        if w > 1 {
            parts.extend([[1, 0, w - 1, h], [0, 0, w - 1, h]]);
        }
        if h > 1 {
            parts.extend([[0, 1, w, h - 1], [0, 0, w, h - 1]]);
        }
        if w > 2 && h > 2 {
            parts.push([1, 1, w - 2, h - 2]);
        }
        parts
    }

    /// The image of `png`, and `parts` of it: column, row, width and height of each.
    fn with_parts(
        png: &Png,
        parts: &[[u32; 4]],
        allowance: &mut ImageAllowance,
    ) -> (Image, Vec<std::result::Result<Image, Uncut>>) {
        let read = Image::from_bytes_with_parts(png.encode(), allowance, |width, height| {
            assert_eq!((width, height), (png.width, png.height));
            let parts = [[0, 0, width, height]].into_iter().chain(parts.to_vec());
            parts
                .map(|[x, y, w, h]| ImagePart::new(x, y, w, h))
                .collect()
        });
        let mut parts = read.unwrap();
        (parts.remove(0).unwrap(), parts)
    }

    /// The part of `png` with column, row, width and height `part`.
    fn part_of(png: &Png, part: [u32; 4]) -> std::result::Result<Image, Uncut> {
        let (_, mut parts) = with_parts(png, &[part], &mut ImageAllowance::default());
        parts.remove(0)
    }

    #[test]
    fn the_parts_of_every_kind_of_png_show_its_pixels() {
        for (color_type, depths) in KINDS {
            let plain = matches!(color_type, 0 | 2 | 3);
            let ways = [(false, false), (true, false), (false, true), (true, true)];
            for (&bits, (interlaced, keyed)) in
                depths.iter().flat_map(|bits| ways.map(|way| (bits, way)))
            {
                if keyed && !plain {
                    continue;
                }
                for (width, height) in SIZES {
                    let mut png = Png {
                        interlaced,
                        ..Png::new(width, height, color_type, bits)
                    };
                    if keyed {
                        png.transparency = Some(match color_type {
                            // An entry between, 128, takes an alpha of 8 bits; without it one is
                            // enough, since no range has all that are transparent.
                            3 => vec![0, if matches!(bits, 1 | 8) { 128 } else { 255 }, 0, 255, 0],
                            _ => png.pixels[0].iter().flat_map(|v| v.to_be_bytes()).collect(),
                        });
                    }
                    let parts = parts(width, height);
                    let before = INFLATED.with(std::cell::Cell::get);
                    let (image, cut) = with_parts(&png, &parts, &mut ImageAllowance::default());
                    assert_eq!(INFLATED.with(std::cell::Cell::get) - before, 1);
                    assert_eq!(image, Image::from_bytes(png.encode()).unwrap());
                    assert_eq!(cut.len(), parts.len());
                    for ([x, y, w, h], part) in parts.into_iter().zip(cut) {
                        let what = format!(
                            "{color_type} {bits} {interlaced} {keyed} {width}x{height} {x} {y} {w} {h}"
                        );
                        let part = part.expect(&what);
                        assert_eq!((part.width(), part.height()), (w, h), "{what}");
                        if (w, h) == (width, height) {
                            assert_eq!(part, image, "{what}");
                            continue;
                        }
                        let cut = png.cut(x, y, w, h);
                        let (samples, _, alpha) = decoded(&part);
                        let (color, opacity) = cut.expected();
                        assert_eq!(samples, color, "{what}");
                        let opaque = opacity.iter().all(|&a| a == 255);
                        assert_eq!(alpha, (!opaque).then_some(opacity), "{what}");
                        assert_eq!(part.object_count(), if opaque { 1 } else { 2 });
                        // Written without compression too, and drawn from the same samples.
                        let written = part.object_bytes(5, Compression::None);
                        assert_eq!(written.len(), part.object_count(), "{what}");
                    }
                }
            }
        }
    }

    /// The bodies of the objects of a PDF by their numbers from 1 on, each of which its
    /// cross-reference table finds.
    fn objects_of(pdf: &[u8]) -> Vec<Vec<u8>> {
        let find = |from: usize, what: &[u8]| {
            let mut windows = pdf[from..].windows(what.len());
            windows.position(|bytes| bytes == what).map(|at| from + at)
        };
        let tail = String::from_utf8_lossy(&pdf[pdf.len() - 30..]).into_owned();
        let (_, xref) = tail.split_once("startxref\n").unwrap();
        let xref: usize = xref.lines().next().unwrap().parse().unwrap();
        let table = &pdf[xref..];
        assert!(table.starts_with(b"xref\n0 "));
        let entries = table.split(|&byte| byte == b'\n').skip(3);
        let offsets = entries.map_while(|entry| {
            let entry = std::str::from_utf8(entry).ok()?;
            entry.strip_suffix(" 00000 n\r")?.parse::<usize>().ok()
        });
        let object = |(id, offset): (usize, usize)| {
            let start = format!("{id} 0 obj\n");
            assert!(pdf[offset..].starts_with(start.as_bytes()), "object {id}");
            // A stream may hold what ends an object, so its length says where it ends.
            let from = offset + start.len();
            let after = pdf[from..]
                .strip_prefix(b"<< /Length ")
                .map_or(from, |rest| {
                    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit());
                    let length = digits.fold(0, |n, digit| 10 * n + usize::from(digit - b'0'));
                    find(from, b"stream\n").unwrap() + b"stream\n".len() + length
                });
            pdf[from..find(after, b"\nendobj\n").unwrap()].to_vec()
        };
        (1..).zip(offsets).map(object).collect()
    }

    /// The dictionary, without the numbers of the objects it names, and the decompressed data of
    /// each image and form of a PDF, in the order of their numbers. Those it names are there.
    fn drawn_of(pdf: &[u8]) -> Vec<(String, Vec<u8>)> {
        let objects = objects_of(pdf);
        let images = objects.iter().filter_map(|object| {
            let at = object.windows(8).position(|bytes| bytes == b"\nstream\n")?;
            let dictionary = std::str::from_utf8(&object[..at]).unwrap();
            if !dictionary.contains("/Type /XObject") {
                return None;
            }
            let mut words: Vec<&str> = dictionary.split(' ').collect();
            for word in 0..words.len().saturating_sub(2) {
                if words[word + 1] == "0" && words[word + 2] == "R" {
                    let named: usize = words[word].parse().unwrap();
                    assert!(objects[named - 1].starts_with(b"<< /Length "), "{named}");
                    words[word] = "n";
                }
            }
            let data = &object[at + 8..object.len() - b"\nendstream".len()];
            let data = match dictionary.contains("/FlateDecode") {
                true => decompress_to_vec_zlib(data).unwrap(),
                false => data.to_vec(),
            };
            Some((words.join(" "), data))
        });
        images.collect()
    }

    /// The parts `parts` of `file` to be cut as a document is written.
    fn parts_to_cut(file: &[u8], parts: &[[u32; 4]]) -> Vec<Image> {
        let file = ImageFile::from_bytes(file).unwrap();
        let parts = parts.iter();
        parts
            .map(|&[x, y, w, h]| file.part(ImagePart::new(x, y, w, h)).unwrap())
            .collect()
    }

    /// Checks that a PDF of `parts` of `file` cut as it is written holds what one of the parts
    /// cut before it is written holds.
    fn check_parts_to_cut(file: &[u8], parts: &[[u32; 4]], what: &str) {
        let before = INFLATED.with(std::cell::Cell::get);
        let later = parts_to_cut(file, parts);
        assert_eq!(INFLATED.with(std::cell::Cell::get), before, "{what}");
        let later = pdf_with(&later.iter().collect::<Vec<_>>());
        let read = INFLATED.with(std::cell::Cell::get) - before;
        assert!(read <= 1, "{what}: decompressed {read} times");
        let cut: Vec<Image> = jpeg_parts(file, parts, &mut ImageAllowance::default())
            .into_iter()
            .map(|part| part.expect(what))
            .collect();
        let cut = pdf_with(&cut.iter().collect::<Vec<_>>());
        assert_eq!(later[..9], cut[..9], "{what}: the version");
        assert_eq!(drawn_of(&later), drawn_of(&cut), "{what}");
    }

    #[test]
    fn parts_cut_as_a_document_is_written_are_those_cut_before() {
        for (color_type, depths) in KINDS {
            for (&bits, interlaced) in depths.iter().flat_map(|bits| [(bits, false), (bits, true)])
            {
                for keyed in [false, true] {
                    let mut png = Png {
                        interlaced,
                        ..Png::new(17, 9, color_type, bits)
                    };
                    // Pixels that are transparent, in the first row only.
                    let hidden = png.pixels[0].clone();
                    if keyed {
                        png.transparency = Some(match color_type {
                            3 => vec![0, 255, 128],
                            _ => hidden.iter().flat_map(|v| v.to_be_bytes()).collect(),
                        });
                    }
                    if matches!(color_type, 4 | 6) {
                        for (i, pixel) in png.pixels.iter_mut().enumerate() {
                            *pixel.last_mut().unwrap() =
                                if i < 17 { 1 } else { u16::MAX >> (16 - bits) };
                        }
                    }
                    let what = format!("{color_type} {bits} {interlaced} {keyed}");
                    let parts = [[0, 0, 16, 9], [1, 1, 16, 8], [3, 4, 1, 1], [0, 8, 17, 1]];
                    check_parts_to_cut(&png.encode(), &parts, &what);
                }
            }
        }
        for sizes in [&[(1, 1)][..], &COLOUR] {
            let file = crate::jpeg::tests::file((70, 50), sizes, 70, 0);
            // From a corner of an MCU, from that of a block, and from neither.
            let parts = [
                [0, 0, 69, 50],
                [16, 16, 50, 30],
                [8, 0, 60, 50],
                [3, 5, 40, 40],
            ];
            check_parts_to_cut(&file, &parts, &format!("{sizes:?}"));
        }
        // A part of the image's size is the whole of it.
        let png = Png::new(9, 9, 6, 8).encode();
        check_parts_to_cut(&png, &[[0, 0, 9, 9], [0, 0, 8, 9]], "whole");
        // An ancillary chunk with a wrong CRC is left out then too.
        let mut png = Png::new(9, 9, 3, 8);
        png.transparency = Some(vec![0, 128]);
        let mut png = png.encode();
        let chunk = png.windows(4).position(|w| w == b"tRNS").unwrap();
        png[chunk + 6] ^= 1;
        check_parts_to_cut(&png, &[[1, 0, 8, 9]], "damaged tRNS");
    }

    #[test]
    fn the_parts_of_each_file_are_cut_in_one_reading_each_time_a_document_is_written() {
        // The parts of two files, by turns, and a whole image between them.
        let (one, other) = (Png::new(40, 30, 2, 8), Png::new(30, 40, 6, 8));
        let whole = Image::from_bytes(Png::new(5, 5, 2, 8).encode()).unwrap();
        let of_one = parts_to_cut(&one.encode(), &[[1, 0, 39, 30], [0, 1, 40, 29]]);
        let of_other = parts_to_cut(&other.encode(), &[[1, 0, 29, 40], [0, 1, 30, 39]]);
        let images = [&of_one[0], &of_other[0], &whole, &of_one[1], &of_other[1]];
        let mut doc = document_with(&images);
        // Exactly the work of one writing of the document.
        let mut all = ImageAllowance::default().with_cutting(u64::MAX, usize::MAX);
        with_parts(&one, &[[1, 0, 39, 30], [0, 1, 40, 29]], &mut all);
        with_parts(&other, &[[1, 0, 29, 40], [0, 1, 30, 39]], &mut all);
        let needed = u64::MAX - all.parts.work;
        doc.set_image_allowance(ImageAllowance::default().with_cutting(needed, 1 << 20));
        let before = INFLATED.with(std::cell::Cell::get);
        let mut written = Vec::new();
        assert_eq!(doc.write_naming_uncut(&mut written).unwrap(), []);
        assert_eq!(INFLATED.with(std::cell::Cell::get) - before, 2);
        assert_eq!(doc.to_bytes().unwrap(), written);
        assert_eq!(INFLATED.with(std::cell::Cell::get) - before, 4);
        let sizes: Vec<String> = drawn_of(&written)
            .into_iter()
            .filter(|(entries, _)| !entries.contains("/DeviceGray /BitsPerComponent 8 >>"))
            .map(|(entries, _)| {
                let (_, size) = entries.split_once("/Width ").unwrap();
                size.split(" /ColorSpace").next().unwrap().to_owned()
            })
            .collect();
        assert_eq!(
            sizes,
            [
                "39 /Height 30",
                "29 /Height 40",
                "5 /Height 5",
                "40 /Height 29",
                "30 /Height 39"
            ]
        );
        // Half of it is not enough for all.
        doc.set_image_allowance(ImageAllowance::default().with_cutting(needed / 2, 1 << 20));
        let uncut = doc.write_naming_uncut(io::sink()).unwrap();
        assert!((1..4).contains(&uncut.len()), "{uncut:?}");
    }

    /// Files of 40 by 30 pixels of every way that parts are cut: from the rows as they are,
    /// those with an alpha from the palette, rows taken apart with an alpha, interlaced ones,
    /// and blocks.
    fn files_of_every_way() -> Vec<(&'static str, Vec<u8>)> {
        let half_opaque = |interlaced: bool| {
            let mut png = Png {
                interlaced,
                ..Png::new(40, 30, 6, 8)
            };
            for (i, pixel) in png.pixels.iter_mut().enumerate() {
                pixel[3] = if i % 3 == 0 { 255 } else { 9 };
            }
            png.encode()
        };
        let mut palette = Png::new(40, 30, 3, 8);
        palette.transparency = Some(vec![0, 128, 255, 7]);
        vec![
            ("colours", Png::new(40, 30, 2, 8).encode()),
            ("palette", palette.encode()),
            ("alpha", half_opaque(false)),
            ("interlaced", half_opaque(true)),
            ("jpeg", crate::jpeg::tests::file((40, 30), &COLOUR, 40, 0)),
        ]
    }

    /// How often files were read for their rows or their blocks.
    fn readings() -> usize {
        let inflated = usize::try_from(INFLATED.with(std::cell::Cell::get)).unwrap();
        inflated + crate::jpeg::READ.with(std::cell::Cell::get)
    }

    #[test]
    fn parts_cut_in_several_readings_are_those_of_one() {
        let parts: Vec<[u32; 4]> = (1..=6).map(|x| [x, x / 2, 40 - x, 20]).collect();
        for (what, file) in files_of_every_way() {
            let images = parts_to_cut(&file, &parts);
            let write = |held: usize| {
                let mut doc = document_with(&images.iter().collect::<Vec<_>>());
                doc.set_image_allowance(ImageAllowance::default().with_held(held));
                let before = readings();
                let mut pdf = Vec::new();
                assert_eq!(doc.write_naming_uncut(&mut pdf).unwrap(), [], "{what}");
                (drawn_of(&pdf), readings() - before)
            };
            let (at_once, times) = write(ALL_HELD);
            assert_eq!(times, 1, "{what}");
            // Each part alone, since one takes all that is held.
            assert_eq!(write(1), (at_once.clone(), 6), "{what}");
            assert_eq!(write(0), (at_once.clone(), 6), "{what}");
            let (some, times) = write(3000);
            assert!((2..=6).contains(&times), "{what}: {times}");
            assert_eq!(some, at_once, "{what}");
        }
    }

    /// Checks that a document of `parts` of `file` is the same PDF in memory as it is written
    /// elsewhere, with the same parts that are not cut, and returns how many those are.
    fn check_in_memory(file: &[u8], parts: &[[u32; 4]], held: usize, what: &str) -> usize {
        let images = parts_to_cut(file, parts);
        let mut doc = document_with(&images.iter().collect::<Vec<_>>());
        doc.set_image_allowance(ImageAllowance::default().with_held(held));
        let mut written = Vec::new();
        let uncut = doc.write_naming_uncut(&mut written).unwrap();
        let (pdf, uncut_in_memory) = doc.into_bytes_naming_uncut().unwrap();
        assert_eq!(uncut_in_memory, uncut, "{what} {held}");
        assert!(pdf == written, "{what} {held}: {} parts", parts.len());
        uncut.len()
    }

    #[test]
    fn a_document_in_memory_is_the_one_written_elsewhere() {
        // Parts of less than a block of the PDF in memory, and of several: rows of noise.
        let kinds = [(0, 8), (2, 8), (3, 8), (4, 8), (6, 8), (2, 16), (0, 1)];
        for (width, height) in [(40, 30), (300, 250)] {
            let part = |n: u32| [n % 7, n % 5, width - n % 11 - 7, height - n % 3 - 5];
            let few: Vec<[u32; 4]> = (1..=3).map(part).collect();
            // More than are cut side by side.
            let many: Vec<[u32; 4]> = (1..=70).map(part).collect();
            let of_kind = |(color_type, bits): (u8, u8)| {
                [(false, false), (true, false), (false, true)].map(|(keyed, interlaced)| {
                    let mut png = Png {
                        interlaced,
                        ..Png::new(width, height, color_type, bits)
                    };
                    if keyed && color_type == 3 {
                        png.transparency = Some(vec![0, 255, 128]);
                    } else if keyed && matches!(color_type, 0 | 2) {
                        let key = png.pixels[1].iter().flat_map(|v| v.to_be_bytes());
                        png.transparency = Some(key.collect());
                    }
                    let what = format!("{color_type} {bits} {keyed} {interlaced}");
                    (what, png.encode())
                })
            };
            let jpeg = |sizes: &[(u32, u32)]| {
                let file = crate::jpeg::tests::file((width, height), sizes, width, 0);
                (format!("{sizes:?}"), file)
            };
            let samplings = [&[(1, 1)][..], &[(1, 1); 3], &COLOUR, &[(1, 1); 4]];
            let jpegs = samplings.into_iter().map(jpeg);
            for (what, file) in kinds.into_iter().flat_map(of_kind).chain(jpegs) {
                for held in [1, 100_000, ALL_HELD] {
                    assert_eq!(check_in_memory(&file, &few[..1], held, &what), 0);
                    assert_eq!(check_in_memory(&file, &few, held, &what), 0);
                }
                if width == 40 {
                    for held in [1000, ALL_HELD] {
                        assert_eq!(check_in_memory(&file, &many, held, &what), 0);
                    }
                }
            }
        }
    }

    #[test]
    fn parts_written_to_a_pdf_in_memory_do_not_wait_for_another_reading() {
        // Five parts of several blocks each, of which one or two are held elsewhere.
        let jpeg = crate::jpeg::tests::file((900, 800), &[(1, 1); 3], 900, 0);
        for (what, file, [width, height]) in [
            ("alpha", Png::new(300, 250, 6, 8).encode(), [290, 250]),
            ("jpeg", jpeg, [890, 800]),
        ] {
            let parts: Vec<[u32; 4]> = (1..=5).map(|x| [x, 0, width, height]).collect();
            let images = parts_to_cut(&file, &parts);
            let mut doc = document_with(&images.iter().collect::<Vec<_>>());
            doc.set_image_allowance(ImageAllowance::default().with_held(500_000));
            let before = readings();
            let written = doc.to_bytes().unwrap();
            let elsewhere = readings() - before;
            assert!(elsewhere > 1, "{what}");
            let (pdf, _) = doc.into_bytes_naming_uncut().unwrap();
            assert_eq!(readings() - before - elsewhere, 1, "{what}");
            assert!(pdf == written, "{what}: {}", pdf.len());
        }
    }

    #[test]
    fn parts_that_are_not_cut_stand_between_the_others_in_a_document_in_memory() {
        // The parts of a damaged file below the damage, between those above it.
        let mut jpeg = crate::jpeg::tests::file((400, 400), &COLOUR, 400, 0);
        jpeg.truncate(jpeg.len() * 2 / 3);
        let above = |x: u32| [x, 2, 390, 200];
        let below = |x: u32| [x, 100, 300, 300];
        let parts = [below(1), above(2), below(3), above(4), above(5), below(6)];
        assert_eq!(check_in_memory(&jpeg, &parts, ALL_HELD, "damaged"), 3);
        // Those there is no room for.
        let png = Png::new(300, 300, 2, 8).encode();
        let parts = [[0, 0, 200, 300], [1, 0, 299, 300], [0, 3, 200, 200]];
        let images = parts_to_cut(&png, &parts);
        let mut doc = document_with(&images.iter().collect::<Vec<_>>());
        let room = 200 * 3 * 550;
        doc.set_image_allowance(ImageAllowance::default().with_cutting(u64::MAX, room));
        let mut written = Vec::new();
        let uncut = doc.write_naming_uncut(&mut written).unwrap();
        let uncut_parts: Vec<u32> = uncut.iter().map(|part| part.part.x()).collect();
        assert_eq!(uncut_parts, [1]);
        assert!(doc.into_bytes_naming_uncut().unwrap() == (written, uncut));
    }

    fn holds(bytes: &[u8], what: &[u8]) -> bool {
        bytes.windows(what.len()).any(|window| window == what)
    }

    /// The operators of the forms of a PDF, each with the box, the matrix and the object it
    /// draws.
    fn forms_of(pdf: &[u8]) -> Vec<String> {
        let objects = objects_of(pdf).into_iter();
        let objects = objects.map(|object| String::from_utf8_lossy(&object).into_owned());
        let forms = objects.filter(|object| object.contains("/Subtype /Form"));
        let forms = forms.map(|form| {
            let (_, form) = form.split_once("/BBox ").unwrap();
            form.trim_end().to_owned()
        });
        forms.collect()
    }

    #[test]
    fn parts_that_are_not_cut_are_drawn_from_the_whole_image_if_it_is_in_the_document() {
        let png = Png::new(300, 200, 2, 8).encode();
        let jpeg = crate::jpeg::tests::file((300, 200), &COLOUR, 300, 0);
        for file in [png, jpeg] {
            let file: Arc<[u8]> = file.into();
            let whole = Image::from_bytes(Arc::clone(&file)).unwrap();
            let of = ImageFile::from_bytes(Arc::clone(&file)).unwrap();
            let part = of.part(ImagePart::new(20, 30, 200, 150)).unwrap();
            // The same data in other memory is another file.
            let copy = Image::from_bytes(file.to_vec()).unwrap();
            let other = Image::from_bytes(Png::new(9, 9, 0, 8).encode()).unwrap();
            let clipped = |image: usize| {
                format!(
                    "[0 0 200 150] /Matrix [0.005 0 0 0.006666667 0 0] /Resources << /XObject << \
                     /Im0 {image} 0 R >> >> >>\nstream\nq\n300 0 0 200 -20 -20 cm\n/Im0 Do\nQ\n\n\
                     endstream"
                )
            };
            for (images, drawn_from) in [
                (vec![&part, &whole], true),
                (vec![&other, &whole, &part], true),
                (vec![&part], false),
                (vec![&part, &other], false),
            ] {
                let mut doc = document_with(&images);
                doc.set_image_allowance(ImageAllowance::default().with_cutting(0, 0));
                let mut written = Vec::new();
                let uncut = doc.write_naming_uncut(&mut written).unwrap();
                assert!(doc.into_bytes_naming_uncut().unwrap() == (written.clone(), uncut.clone()));
                assert_eq!(uncut.is_empty(), drawn_from);
                let forms = forms_of(&written);
                assert_eq!(forms.len(), usize::from(drawn_from));
                let grey = format!("{} /ColorSpace /DeviceGray", size_entries(1, 1));
                let grey = holds(&written, grey.as_bytes());
                assert_eq!(grey, !drawn_from);
                // The form draws the object that holds the whole image.
                if let Some(form) = forms.first() {
                    let size = size_entries(300, 200);
                    let mut objects = (1..).zip(objects_of(&written));
                    let (id, _) = objects
                        .find(|(_, object)| holds(object, size.as_bytes()))
                        .unwrap();
                    assert_eq!(*form, clipped(id));
                }
            }
            assert!(copy.whole_file().is_some());
            assert_ne!(copy.whole_file(), whole.whole_file());
            // A part cut before the document is written is not the whole image.
            let mut parts = Image::from_bytes_with_parts(
                Arc::clone(&file),
                &mut ImageAllowance::default(),
                |_, _| vec![ImagePart::new(0, 0, 100, 100)],
            )
            .unwrap();
            let cut = parts.remove(0).unwrap();
            let mut doc = document_with(&[&part, &cut]);
            doc.set_image_allowance(ImageAllowance::default().with_cutting(0, 0));
            assert_eq!(doc.write_naming_uncut(Vec::new()).unwrap().len(), 1);
        }
    }

    #[test]
    fn the_room_for_parts_depends_on_the_files_that_are_in_the_document_whole() {
        // Noise, of which a part takes nearly as much as the file.
        let files = [1, 2].map(|seed| Arc::<[u8]>::from(noisy_png(seed).encode()));
        let part = |file: &Arc<[u8]>| {
            let file = ImageFile::from_bytes(Arc::clone(file)).unwrap();
            file.part(ImagePart::new(1, 0, 99, 100)).unwrap()
        };
        // The first file is in the document whole or not, and a part of each is.
        let left_out = |whole: bool| {
            let parts = [part(&files[0]), part(&files[1])];
            let whole = whole.then(|| Image::from_bytes(Arc::clone(&files[0])).unwrap());
            let images: Vec<&Image> = parts.iter().chain(&whole).collect();
            let mut doc = document_with(&images);
            let none = ImageAllowance::default().with_cutting(0, 0);
            doc.set_image_allowance(none.with_cutting_by_byte(1 << 20, 2));
            let mut pdf = Vec::new();
            let uncut = doc.write_naming_uncut(&mut pdf).unwrap();
            assert!(uncut.is_empty());
            forms_of(&pdf).len()
        };
        assert_eq!(left_out(false), 0);
        // The other file still does.
        assert_eq!(left_out(true), 1);

        // What the files and the PDF take together leaves less room for the parts.
        let cut = |whole: bool, together: usize| {
            let mut images = vec![part(&files[0])];
            if whole {
                images.push(Image::from_bytes(Arc::clone(&files[1])).unwrap());
            }
            let mut doc = document_with(&images.iter().collect::<Vec<_>>());
            let mut allowance = ImageAllowance::default().with_cutting(1 << 40, 1 << 40);
            allowance.parts.together = [together; 2];
            doc.set_image_allowance(allowance);
            // The PDF is not in memory where it is written to.
            assert!(doc.write_naming_uncut(Vec::new()).unwrap().is_empty());
            doc.into_bytes_naming_uncut().unwrap().1.is_empty()
        };
        let [in_part, whole] = [files[0].len(), files[1].len()];
        // The file that is cut counts once, and the one that is whole twice.
        assert!(cut(false, 3 * in_part) && !cut(false, 2 * in_part));
        assert!(cut(true, 3 * in_part + 2 * whole));
        assert!(!cut(true, in_part + 2 * whole));
    }

    /// A PNG image of noise with 100 by 100 pixels.
    fn noisy_png(seed: u32) -> Png {
        let mut png = Png::new(100, 100, 2, 8);
        for (i, pixels) in (0_u32..).zip(&mut png.pixels) {
            let noise = |at: u32| (at ^ seed).wrapping_mul(2_654_435_761).to_be_bytes()[0];
            let channels = (0..3).map(|channel| noise(3 * i + channel).into());
            *pixels = channels.collect();
        }
        png
    }

    #[test]
    fn a_part_is_drawn_from_the_whole_image_without_what_its_file_hides() {
        // The document of the whole image of `file` and a part of it that is not cut.
        let drawn = |file: &[u8], part_first: bool| {
            let file: Arc<[u8]> = file.into();
            let whole = Image::from_bytes(Arc::clone(&file)).unwrap();
            let of = ImageFile::from_bytes(Arc::clone(&file)).unwrap();
            let part = of.part(ImagePart::new(2, 3, 11, 7)).unwrap();
            let mut images = [&whole, &part];
            if part_first {
                images.reverse();
            }
            let mut doc = document_with(&images);
            doc.set_image_allowance(ImageAllowance::default().with_cutting(0, 0));
            let (pdf, uncut) = doc.into_bytes_naming_uncut().unwrap();
            assert!(uncut.is_empty());
            assert_eq!(forms_of(&pdf).len(), 1);
            assert!(!holds(&pdf, HIDDEN));
            pdf
        };
        for part_first in [false, true] {
            for file in plain_jpeg_files() {
                let exif = jpeg_segment(0xE1, &[b"Exif\0\0MM\0\x2A", HIDDEN]);
                let hiding = [&file[..2], &exif, &file[2..], HIDDEN].concat();
                assert!(drawn(&hiding, part_first) == drawn(&file, part_first));
            }
            for png in plain_png_images() {
                let stream = compress_to_vec_zlib(&png.rows(), 6);
                let hiding = png.encode_with(&[&stream, HIDDEN].concat());
                let plain = drawn(&png.encode_with(&stream), part_first);
                assert!(drawn(&hiding, part_first) == plain);
                // Rows below the image: the form draws the object with the rows of the image.
                let more = compress_to_vec_zlib(&[&png.rows(), &HIDDEN.repeat(9)[..]].concat(), 6);
                let pdf = drawn(&png.encode_with(&more), part_first);
                let form = forms_of(&pdf).remove(0);
                let (_, id) = form.split_once("/Im0 ").unwrap();
                let id: usize = id.split(' ').next().unwrap().parse().unwrap();
                let object = &objects_of(&pdf)[id - 1];
                let start = object.windows(8).position(|w| w == b"\nstream\n").unwrap() + 8;
                let rows = decompress_to_vec_zlib(&object[start..]).unwrap();
                assert!(rows == png.rows());
            }
        }
    }

    #[test]
    fn the_room_for_parts_counts_what_whole_images_take_of_files_that_hide_more() {
        let cut: Arc<[u8]> = noisy_png(1).encode().into();
        let whole = noisy_png(2);
        let stream = compress_to_vec_zlib(&whole.rows(), 6);
        // Whether four parts of one file, which take as much as four of it, are cut in memory
        // beside the whole image of another, if the files and the PDF may take `together` in
        // halves of a file.
        let is_cut = |file: &[u8], together: usize| {
            let of = ImageFile::from_bytes(Arc::clone(&cut)).unwrap();
            let parts = [
                [1, 0, 99, 100],
                [0, 1, 100, 99],
                [2, 0, 98, 100],
                [0, 2, 100, 98],
            ];
            let parts = parts.map(|[x, y, w, h]| of.part(ImagePart::new(x, y, w, h)).unwrap());
            let whole = Image::from_bytes(file).unwrap();
            let images: Vec<&Image> = parts.iter().chain([&whole]).collect();
            let mut doc = document_with(&images);
            let mut allowance = ImageAllowance::default().with_cutting(1 << 40, 1 << 40);
            allowance.parts.together = [together * cut.len() / 2; 2];
            doc.set_image_allowance(allowance);
            doc.into_bytes_naming_uncut().unwrap().1.is_empty()
        };
        // Both files are in memory, and the whole image is in the PDF.
        let plain = whole.encode_with(&stream);
        assert!(is_cut(&plain, 22) && !is_cut(&plain, 20));
        // Bytes after the stream, as many as in two files, are in memory only.
        let after = whole.encode_with(&[&stream[..], &vec![7; 2 * cut.len()]].concat());
        assert!(is_cut(&after, 26) && !is_cut(&after, 24));
        // Rows that are compressed again are in memory beside the file, and in the PDF.
        let below = [&whole.rows()[..], &[0; 301]].concat();
        let below = whole.encode_with(&compress_to_vec_zlib(&below, 6));
        assert!(is_cut(&below, 28) && !is_cut(&below, 26));
    }

    #[test]
    fn the_files_that_parts_are_cut_out_of_are_written_before_the_others_the_largest_first() {
        let part = |size: u32, [x, y, w, h]: [u32; 4]| {
            let file = ImageFile::from_bytes(Png::new(size, size, 2, 8).encode()).unwrap();
            file.part(ImagePart::new(x, y, w, h)).unwrap()
        };
        // A large part of a small image, two of images of one size, and a small one of a large.
        let images = [
            Image::from_bytes(Png::new(101, 101, 2, 8).encode()).unwrap(),
            part(40, [0, 0, 39, 40]),
            part(30, [0, 0, 29, 30]),
            part(40, [1, 0, 38, 40]),
            part(90, [0, 0, 7, 9]),
        ];
        let doc = document_with(&images.iter().collect::<Vec<_>>());
        let place = |pdf: &[u8], width: u32| {
            let width = format!("/Width {width} ").into_bytes();
            pdf.windows(width.len()).position(|at| at == width).unwrap()
        };
        for pdf in [
            doc.to_bytes().unwrap(),
            doc.into_bytes_naming_uncut().unwrap().0,
        ] {
            let places = [7, 39, 38, 29, 101].map(|width| place(&pdf, width));
            assert!(places.is_sorted(), "{places:?}");
        }
    }

    #[test]
    fn rows_that_memory_beside_the_pdf_is_short_for_are_read_one_by_one_or_not_at_all() {
        // One colour takes far less in the file than its rows do.
        let flat = |color_type: u8, interlaced: bool| {
            let mut png = Png::new(200, 100, color_type, 8);
            png.pixels.iter_mut().flatten().for_each(|value| *value = 9);
            png.interlaced = interlaced;
            png.encode()
        };
        let write = |file: &[u8], together: usize| {
            let part = ImageFile::from_bytes(file).unwrap();
            let part = part.part(ImagePart::new(1, 1, 150, 90)).unwrap();
            let mut doc = document_with(&[&part]);
            let mut allowance = ImageAllowance::default();
            allowance.parts.together = [together; 2];
            doc.set_image_allowance(allowance);
            assert_eq!(doc.write_naming_uncut(Vec::new()).unwrap(), []);
            doc.into_bytes_naming_uncut().unwrap()
        };
        // An alpha is taken apart from the colours: all of them are in memory twice.
        for (color_type, bytes) in [(4, 2 * 200 * 100), (6, 4 * 200 * 100)] {
            let file = flat(color_type, false);
            let (pdf, uncut) = write(&file, usize::MAX);
            assert_eq!(uncut, []);
            // There is room for the part, and not for the rows.
            let short = file.len() + bytes;
            assert!(write(&file, short) == (pdf, vec![]), "{color_type}");

            let file = flat(color_type, true);
            let (pdf, uncut) = write(&file, usize::MAX);
            assert_eq!(uncut, []);
            // The PDF before the image, which is the first that is written, and a filter type
            // for each row of each pass.
            let before = pdf.windows(9).position(|at| at == b"/Subtype ");
            let start = before.and_then(|at| pdf[..at].windows(6).rposition(|at| at == b"0 obj\n"));
            let start = start.unwrap() - 2;
            let passes = [13, 13, 12, 25, 25, 50, 50].iter().sum::<usize>();
            let enough = file.len() + start + 2 * bytes + passes;
            assert!(write(&file, enough) == (pdf, vec![]), "{color_type}");
            let (_, uncut) = write(&file, enough - 1);
            let why = uncut.iter().map(|uncut| uncut.why).collect::<Vec<_>>();
            assert_eq!(why, [Uncut::Allowance], "{color_type}");
        }
    }

    /// A PNG image of noise, `side` pixels wide and high.
    fn png_of_noise(side: u32, interlaced: bool) -> Vec<u8> {
        let mut png = Png::new(side, side, 2, 8);
        let mut state = side;
        png.pixels.iter_mut().flatten().for_each(|value| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *value = u16::from((state >> 16) as u8);
        });
        png.interlaced = interlaced;
        png.encode()
    }

    /// How many of `images` are not cut in a document in memory whose files, PDF and reading
    /// may take `together`, the PDF as much as the files all the same, and how many are drawn
    /// out of a whole image. The files are large together if they take more than `large` bytes.
    fn uncut_in_memory(images: &[Image], together: usize, large: usize) -> (usize, usize) {
        let mut doc = document_with(&images.iter().collect::<Vec<_>>());
        let mut allowance = ImageAllowance::default();
        allowance.parts.together = [together; 2];
        allowance.parts.large = large;
        doc.set_image_allowance(allowance);
        let (pdf, uncut) = doc.into_bytes_naming_uncut().unwrap();
        assert!(uncut.iter().all(|uncut| uncut.why == Uncut::Allowance));
        (uncut.len(), forms_of(&pdf).len())
    }

    #[test]
    fn one_part_of_a_file_is_not_given_up_for_memory_in_a_large_document() {
        // The rows of an interlaced PNG image are in memory twice, and the blocks of a JPEG image
        // take more than its file.
        let jpeg = crate::jpeg::tests::file((320, 240), &COLOUR, 320, 0);
        let part = |[w, h]: [u32; 2]| [16, 16, w, h];
        for (file, part) in [
            (png_of_noise(90, true), part([64, 64])),
            (jpeg, part([304, 224])),
        ] {
            let file = Arc::<[u8]>::from(file);
            let write = |parts: &[[u32; 4]], whole: bool, large: usize| {
                let to_cut = ImageFile::from_bytes(Arc::clone(&file)).unwrap();
                let parts = parts.iter().map(|&[x, y, w, h]| ImagePart::new(x, y, w, h));
                let mut images: Vec<Image> = parts.map(|p| to_cut.part(p).unwrap()).collect();
                images.extend(whole.then(|| Image::from_bytes(Arc::clone(&file)).unwrap()));
                uncut_in_memory(&images, 0, large)
            };
            let all = file.len();
            assert_eq!(write(&[part], false, all - 1), (0, 0));
            // Files that are not large together, and one with several parts, have the limit.
            assert_eq!(write(&[part], false, all), (1, 0));
            assert_eq!(
                write(&[part, [0, 0, part[2], part[3]]], false, all - 1),
                (2, 0)
            );
            // A part of an image that is there whole too is drawn out of that.
            assert_eq!(write(&[part], true, all - 1), (0, 1));
        }
    }

    #[test]
    fn what_one_part_leaves_of_the_room_of_its_file_is_for_no_other_file() {
        // The larger file is cut first. Two parts of the other take twice as much as it does.
        let [large, small] = [120, 90].map(|side| png_of_noise(side, false));
        let mut images = parts_to_cut(&large, &[[0, 0, 10, 10]]);
        images.extend(parts_to_cut(&small, &[[0, 0, 89, 90], [1, 0, 89, 90]]));
        assert_eq!(uncut_in_memory(&images, 0, 0), (1, 0));

        // What is left beside the larger file is for the parts of the other alone: these two
        // take 1.3 times as much as it does.
        let mut images = parts_to_cut(&large, &[[0, 0, 10, 10]]);
        images.extend(parts_to_cut(&small, &[[0, 0, 60, 90], [1, 0, 60, 90]]));
        let beside =
            |hundredths: usize| 2 * (large.len() + small.len()) + small.len() * hundredths / 100;
        assert_eq!(uncut_in_memory(&images, beside(45), 0), (0, 0));
        assert_eq!(uncut_in_memory(&images, beside(20), 0), (1, 0));
    }

    #[test]
    fn a_picture_of_few_colours_is_cut_whatever_the_others_take() {
        // Its part takes more than twice its file, since the colours and the alpha of its
        // palette are taken apart.
        let mut flat = Png::new(300, 200, 3, 8);
        flat.palette = Some(vec![200, 30, 30, 30, 200, 30, 30, 30, 200, 90, 90, 90]);
        flat.transparency = Some(vec![255, 0, 128, 64]);
        for (at, pixel) in flat.pixels.iter_mut().enumerate() {
            let (x, y) = (at % 300, at / 300);
            *pixel = vec![((x / 7) * (y / 5) % 4) as u16];
        }
        let flat = flat.encode();
        let of_flat = [1, 1, 290, 190];
        let noise = png_of_noise(150, false);
        let twice = [[0, 0, 149, 150], [1, 0, 149, 150], [0, 1, 150, 149]];
        for (in_memory, large) in [(true, 0), (false, 0), (true, 1 << 20), (false, 1 << 20)] {
            let uncut = |images: &[Image], aside: [usize; 2]| {
                let mut doc = document_with(&images.iter().collect::<Vec<_>>());
                let mut allowance = ImageAllowance::default();
                (allowance.parts.large, allowance.parts.together) = (large, [0; 2]);
                (allowance.parts.room, allowance.parts.aside) = (0, aside);
                doc.set_image_allowance(allowance);
                let uncut = if in_memory {
                    doc.into_bytes_naming_uncut().unwrap().1
                } else {
                    doc.write_naming_uncut(Vec::new()).unwrap()
                };
                let uncut = uncut.iter().map(|uncut| {
                    assert_eq!(uncut.why, Uncut::Allowance);
                    uncut.part.width()
                });
                uncut.collect::<Vec<_>>()
            };
            let aside = CutAllowance::default().aside;
            let alone = parts_to_cut(&flat, &[of_flat]);
            assert_eq!(uncut(&alone, [1; 2]), [290], "{in_memory} {large}");
            assert_eq!(uncut(&alone, aside), [], "{in_memory} {large}");
            // Several parts of the larger picture, which is cut first, take all there is for
            // the others.
            let mut images = parts_to_cut(&flat, &[of_flat]);
            images.extend(parts_to_cut(&noise, &twice));
            let of_noise = uncut(&images, aside);
            assert!(!of_noise.is_empty(), "{in_memory} {large}");
            assert!(!of_noise.contains(&290), "{in_memory} {large}");
        }
    }

    #[test]
    fn data_that_is_not_compressed_is_in_memory_as_it_is_written_elsewhere() {
        let png = Png::new(300, 200, 6, 8).encode();
        let images = parts_to_cut(&png, &[[1, 0, 299, 200], [0, 1, 300, 199]]);
        let mut doc = document_with(&images.iter().collect::<Vec<_>>());
        doc.set_compression(Compression::None);
        let written = doc.to_bytes().unwrap();
        let (pdf, uncut) = doc.into_bytes_naming_uncut().unwrap();
        assert!(pdf == written && uncut.is_empty());
    }

    #[test]
    fn data_in_chunks_is_decompressed_as_if_it_were_in_one() {
        // Blocks that are stored, and of fixed and other codes.
        let mut state = 7_u32;
        let rows: Vec<u8> = (0..30_000_u32)
            .map(|at| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let noise = (state >> 16) as u8;
                [noise, noise & 3, 0][at as usize / 2000 % 3]
            })
            .collect();
        let read = |data: &[u8], chunk: usize, ring: usize| {
            let places = (0..data.len()).step_by(chunk);
            let places = places.map(|at| Piece::InFile(at..data.len().min(at + chunk)));
            let pieces = FileData::InFile {
                pieces: places.collect(),
                length: data.len(),
            };
            let mut read = Vec::new();
            let mut out = vec![0; if ring > 0 { ring } else { rows.len() + 1 }];
            let (blocks, result) = decompress_each(
                (data, &pieces),
                rows.len(),
                &mut { ImageAllowance::BLOCKS },
                &mut out,
                ring > 0,
                |piece, _| read.extend_from_slice(piece),
            );
            (
                read,
                blocks,
                result.map_err(|problem| format!("{problem:?}")),
            )
        };
        for level in [0, 1, 6] {
            let whole = compress_to_vec_zlib(&rows, level);
            let mut damaged = whole.clone();
            damaged[whole.len() / 2] ^= 0x55;
            let mut longer = whole.clone();
            longer.extend([7; 100]);
            let short = &whole[..whole.len() - 3];
            for (data, ring) in [&whole[..], &damaged, &longer, short]
                .into_iter()
                .flat_map(|data| [(data, 0), (data, 1 << 15)])
            {
                let at_once = read(data, data.len(), ring);
                for chunk in (1..80).chain([1000]) {
                    let in_chunks = read(data, chunk, ring);
                    assert!(in_chunks == at_once, "{level} {chunk} {ring}");
                }
            }
            assert_eq!(read(&whole, 64, 0).0, rows, "{level}");
        }
    }

    #[test]
    fn the_readings_of_a_file_look_at_each_of_its_parts_only_some_times() {
        // An alpha, of which a reading cuts a few parts, and none, of which it cuts all.
        for (color_type, fewest) in [(6, 50), (2, 1)] {
            let png = Png::new(20, 20, color_type, 8);
            let file = png.encode();
            let parts: Vec<[u32; 4]> = (0..3000)
                .map(|n| [n % 10, n / 10 % 10, 10 - n / 100 % 10, 10 - n / 1000])
                .collect();
            let images = parts_to_cut(&file, &parts);
            let doc = |work: u64| {
                let mut doc = document_with(&images.iter().collect::<Vec<_>>());
                doc.set_image_allowance(ImageAllowance::default().with_cutting(work, usize::MAX));
                let (before, looked_at) = (readings(), LOOKED_AT.with(std::cell::Cell::get));
                let uncut = doc.write_naming_uncut(io::sink()).unwrap().len();
                let looked_at = LOOKED_AT.with(std::cell::Cell::get) - looked_at;
                (uncut, readings() - before, looked_at)
            };
            let (uncut, read, looked_at) = doc(u64::MAX);
            assert_eq!(uncut, 0);
            assert!(
                read >= fewest && looked_at <= 3000 + 64 * read,
                "{read} {looked_at}"
            );
            // Those there is no work for are refused without a reading each.
            let mut some = ImageAllowance::default().with_cutting(u64::MAX, usize::MAX);
            jpeg_parts(&file, &parts[..20], &mut some);
            let (uncut, read, looked_at) = doc(u64::MAX - some.parts.work);
            assert!(uncut >= 2980 && read <= 20, "{uncut} {read}");
            assert!(looked_at <= 3000 + 1024 + 64 * read, "{looked_at}");
        }
    }

    /// What a PDF of `images`, parts of one file, holds, and the parts that are not cut, when
    /// `held` bytes of them are in memory at a time.
    fn drawn_holding(images: &[Image], held: usize) -> (Vec<(String, Vec<u8>)>, Vec<UncutPart>) {
        let mut doc = document_with(&images.iter().collect::<Vec<_>>());
        doc.set_image_allowance(ImageAllowance::default().with_held(held));
        let mut pdf = Vec::new();
        let uncut = doc.write_naming_uncut(&mut pdf).unwrap();
        (drawn_of(&pdf), uncut)
    }

    /// Held at a time, it leaves no part waiting and has the rows of the image in memory.
    const ALL_HELD: usize = usize::MAX - 1;

    #[test]
    fn parts_cut_row_by_row_are_those_cut_out_of_rows_in_memory() {
        // Rows of some bytes, and of more than are decompressed at a time.
        let long = [
            (0, 8, 150_000),
            (3, 8, 70_000),
            (2, 8, 30_000),
            (6, 16, 9000),
            (4, 8, 40_000),
        ];
        let short = KINDS
            .iter()
            .flat_map(|(kind, depths)| depths.iter().map(|&bits| (*kind, bits, 37)));
        for (color_type, bits, width) in short.chain(long) {
            for keyed in [false, true] {
                let height = if width == 37 { 23 } else { 3 };
                let mut png = Png {
                    filter: 5,
                    ..Png::new(width, height, color_type, bits)
                };
                match color_type {
                    3 if keyed => png.transparency = Some(vec![0, 255, 128]),
                    0 | 2 if keyed => {
                        let key = png.pixels[1].iter().flat_map(|v| v.to_be_bytes());
                        png.transparency = Some(key.collect());
                    }
                    // Opaque from the second row on.
                    4 | 6 if keyed => {
                        let row = width as usize;
                        for pixel in png.pixels.iter_mut().skip(row) {
                            *pixel.last_mut().unwrap() = u16::MAX >> (16 - bits);
                        }
                    }
                    _ => {}
                }
                let stream = compress_to_vec_zlib(&png.rows(), 6);
                let file = png.encode_split(&stream, 100);
                let (w, h) = (width, height);
                let parts = [
                    [1, 0, w - 1, h],
                    [0, 1, w, h - 1],
                    [5, 1, w - 9, 1],
                    [w - 1, h - 1, 1, 1],
                    [w / 2, 0, w / 2, 2],
                ];
                let images = parts_to_cut(&file, &parts);
                let from_memory = drawn_holding(&images, ALL_HELD);
                assert_eq!(from_memory.1, []);
                let what = format!("{color_type} {bits} {width} {keyed}");
                // One part a reading, and some side by side.
                let row = png.rows().len() / h as usize;
                for held in [1, 6 * row, png.rows().len() - 1] {
                    assert!(drawn_holding(&images, held) == from_memory, "{what} {held}");
                }
            }
        }
    }

    #[test]
    fn parts_of_a_picture_of_very_many_rows_are_cut_out_of_rows_in_memory() {
        for (height, one_by_one) in [(48 << 10, 48 << 10), ((48 << 10) + 1, 0)] {
            let mut keyed = Png::new(1, height, 0, 8);
            keyed.transparency = Some(vec![0, 1]);
            for png in [Png::new(1, height, 6, 8), keyed] {
                let images = parts_to_cut(&png.encode(), &[[0, 1, 1, height - 1]]);
                let from_memory = drawn_holding(&images, ALL_HELD);
                let before = ROWS_CUT.with(std::cell::Cell::get);
                assert!(drawn_holding(&images, 1) == from_memory, "{height}");
                let rows = ROWS_CUT.with(std::cell::Cell::get) - before;
                assert_eq!(rows, one_by_one, "{height}");
            }
        }
    }

    #[test]
    fn what_a_file_is_refused_for_is_the_same_row_by_row() {
        for (color_type, keyed) in [(0, false), (2, true), (3, true), (6, false)] {
            let mut png = Png::new(200, 90, color_type, 8);
            if keyed {
                png.transparency = Some(if color_type == 3 {
                    vec![0, 128]
                } else {
                    vec![0, 1, 0, 2, 0, 3]
                });
            }
            let rows = png.rows();
            let row = rows.len() / 90;
            let zlib = |rows: &[u8]| compress_to_vec_zlib(rows, 6);
            let good = zlib(&rows);
            let with = |change: &dyn Fn(&mut Vec<u8>)| {
                let mut stream = good.clone();
                change(&mut stream);
                stream
            };
            let filter_at = |place: usize| {
                let mut rows = rows.clone();
                rows[place] = 5;
                zlib(&rows)
            };
            let longer = [&rows[..], &[9; 100_000]].concat();
            let past_the_end = zlib(&longer);
            let mut damaged_past_the_end = past_the_end.clone();
            damaged_past_the_end.truncate(past_the_end.len() - 8);
            let end = good.len();
            for (what, stream, refused) in [
                ("good", good.clone(), false),
                ("half", with(&|s| s.truncate(end / 2)), true),
                ("a row less", zlib(&rows[row..]), true),
                ("a byte less", zlib(&rows[1..]), true),
                ("no checksum", with(&|s| s.truncate(end - 4)), true),
                ("a wrong checksum", with(&|s| s[end - 1] ^= 1), true),
                ("a changed byte", with(&|s| s[end / 2] ^= 0x10), true),
                ("a filter in the first row", filter_at(0), true),
                ("a filter in the last row", filter_at(89 * row), true),
                ("data past the end", past_the_end, false),
                ("damage past the end", damaged_past_the_end, false),
                ("nothing", Vec::new(), true),
                ("many blocks", padded(&good, 100_000), true),
            ] {
                let file = png.encode_split(&stream, 1000);
                // The parts end before the last row: what is after them is read too.
                let images = parts_to_cut(&file, &[[1, 0, 150, 60], [20, 30, 180, 20]]);
                let from_memory = drawn_holding(&images, ALL_HELD);
                assert_eq!(!from_memory.1.is_empty(), refused, "{color_type} {what}");
                for held in [1, rows.len() - 1] {
                    let by_rows = drawn_holding(&images, held);
                    assert!(by_rows == from_memory, "{color_type} {what} {held}");
                }
            }
        }
    }

    #[test]
    fn the_first_parts_of_a_file_are_cut_when_the_allowance_ends() {
        // Parts of one size, far more than there is work for.
        let parts: Vec<[u32; 4]> = (0..110).map(|n| [1 + n % 10, n / 10, 30, 20]).collect();
        for (what, file) in files_of_every_way() {
            let images = parts_to_cut(&file, &parts);
            let mut doc = document_with(&images.iter().collect::<Vec<_>>());
            let cut = |doc: &crate::Document| {
                let uncut = doc.write_naming_uncut(io::sink()).unwrap();
                assert!(uncut.iter().all(|part| part.why == Uncut::Allowance));
                let first = parts.len() - uncut.len();
                // It is those at the end that are not cut.
                let after: Vec<ImagePart> = uncut.iter().map(|part| part.part).collect();
                let last = parts[first..].iter();
                let last = last.map(|&[x, y, w, h]| ImagePart::new(x, y, w, h));
                assert_eq!(after, last.collect::<Vec<_>>(), "{what}");
                first
            };
            // The work of 30 parts, read once and each alone.
            let mut all = ImageAllowance::default().with_cutting(u64::MAX, usize::MAX);
            jpeg_parts(&file, &parts[..30], &mut all);
            let work = u64::MAX - all.parts.work;
            doc.set_image_allowance(ImageAllowance::default().with_cutting(work, usize::MAX));
            let first = cut(&doc);
            assert!((20..=30).contains(&first), "{what}: {first}");
            // Reading the file again for every part takes work too.
            let mut allowance = ImageAllowance::default().with_cutting(work, usize::MAX);
            allowance.parts.held = 1;
            doc.set_image_allowance(allowance);
            let alone = cut(&doc);
            assert!((1..first).contains(&alone), "{what}: {alone} of {first}");
            // And the file adds to the allowance once, not for each reading.
            let by_byte = work / u64::try_from(file.len()).unwrap() + 1;
            let mut allowance = ImageAllowance::default().with_cutting(0, usize::MAX);
            allowance = allowance.with_cutting_by_byte(by_byte, 0);
            allowance.parts.held = 1;
            doc.set_image_allowance(allowance);
            let from_file = cut(&doc);
            assert!(
                (alone..=alone + 1).contains(&from_file),
                "{what}: {from_file}"
            );
        }
    }

    #[test]
    fn work_for_one_part_with_an_alpha_cuts_one_part() {
        // An alpha channel, and an alpha of a transparent colour; the work of an alpha is about
        // that of the colours.
        let mut keyed = Png::new(2, 3000, 0, 8);
        keyed.transparency = Some(vec![0, 1]);
        for png in [Png::new(2, 3000, 6, 8), keyed] {
            let parts = [[0, 1, 2, 2999], [0, 2, 2, 2998], [0, 3, 2, 2997]];
            let mut all = ImageAllowance::default().with_cutting(u64::MAX, usize::MAX);
            jpeg_parts(&png.encode(), &parts[..1], &mut all);
            let one = u64::MAX - all.parts.work;
            let images = parts_to_cut(&png.encode(), &parts);
            let mut doc = document_with(&images.iter().collect::<Vec<_>>());
            for work in [one + one / 10, one + one / 2] {
                doc.set_image_allowance(ImageAllowance::default().with_cutting(work, usize::MAX));
                let uncut = doc.write_naming_uncut(io::sink()).unwrap();
                let uncut: Vec<u32> = uncut.iter().map(|part| part.part.y()).collect();
                assert_eq!(uncut, [2, 3]);
            }
        }
    }

    #[test]
    fn a_part_that_waits_takes_no_room() {
        // Exactly the room of all parts, though the alphas of some are cut twice.
        let parts: Vec<[u32; 4]> = (1..=4).map(|x| [x, 0, 40 - x, 30]).collect();
        for (what, file) in files_of_every_way() {
            let mut all = ImageAllowance::default().with_cutting(u64::MAX, usize::MAX);
            jpeg_parts(&file, &parts, &mut all);
            let room = usize::MAX - all.parts.room;
            let images = parts_to_cut(&file, &parts);
            let mut doc = document_with(&images.iter().collect::<Vec<_>>());
            for held in [1, 300, 1000, 2000, 3000] {
                let mut allowance = ImageAllowance::default().with_cutting(u64::MAX, room);
                allowance.parts.held = held;
                doc.set_image_allowance(allowance);
                let uncut = doc.write_naming_uncut(io::sink()).unwrap();
                assert_eq!(uncut, [], "{what} {held}");
            }
        }
    }

    #[test]
    fn a_part_that_cannot_be_cut_is_a_grey_pixel_that_the_writer_names() {
        let png = Png::new(20, 10, 6, 8);
        let stream = compress_to_vec_zlib(&png.rows(), 6);
        let parts = [[1, 0, 19, 10], [0, 1, 20, 9]];
        let mut damaged = stream.clone();
        damaged.truncate(stream.len() / 2);
        let mut unknown_filter = png.rows();
        unknown_filter[0] = 9;
        let unknown_filter = compress_to_vec_zlib(&unknown_filter, 6);
        let mut jpeg = crate::jpeg::tests::file((40, 20), &COLOUR, 40, 0);
        jpeg.truncate(jpeg.len() / 2);
        let any = ImageAllowance::default;
        let no_blocks = ImageAllowance {
            blocks: 10,
            ..any()
        };
        for (file, allowance, why) in [
            (png.encode_with(&damaged), any(), Uncut::Png),
            (png.encode_with(&unknown_filter), any(), Uncut::Png),
            (jpeg, any(), Uncut::Jpeg),
            (
                png.encode_with(&padded(&stream, 1000)),
                no_blocks,
                Uncut::Allowance,
            ),
            (
                png.encode(),
                any().with_cutting(100, 1 << 20),
                Uncut::Allowance,
            ),
            (
                png.encode(),
                any().with_cutting(1 << 40, 100),
                Uncut::Allowance,
            ),
        ] {
            let images = parts_to_cut(&file, &parts);
            let mut doc = document_with(&[&images[0], &images[1]]);
            doc.set_image_allowance(allowance);
            let mut pdf = Vec::new();
            let uncut = doc.write_naming_uncut(&mut pdf).unwrap();
            let expected = parts.map(|[x, y, w, h]| UncutPart {
                part: ImagePart::new(x, y, w, h),
                why,
            });
            assert_eq!(uncut, expected);
            let pixel = "<< /Length 1 /Type /XObject /Subtype /Image /Width 1 /Height 1 \
                         /ColorSpace /DeviceGray /BitsPerComponent 8 >>";
            assert_eq!(drawn_of(&pdf), vec![(pixel.to_owned(), vec![0xC0]); 2]);
            // The number that a soft mask or a form would have had is nothing.
            let objects = objects_of(&pdf);
            assert_eq!(
                objects.iter().filter(|object| **object == b"null").count(),
                2
            );
            assert_eq!(
                doc.into_bytes_naming_uncut().unwrap(),
                (pdf, expected.to_vec())
            );
        }
        // A part of an image without an alpha needs no number that may be left over.
        let grey = parts_to_cut(&Png::new(20, 10, 0, 8).encode(), &parts);
        assert!(grey.iter().all(|part| part.object_count() == 1));
    }

    #[test]
    fn a_pdf_of_parts_cut_as_it_is_written_holds_no_pixel_beside_them() {
        // Pictures whose left half is to be hidden: 7 in the pixels shown and 0xEE in the rest.
        let photos = (0..150_u32).map(|n| {
            let (width, height) = (20 + 2 * (n % 10), 10 + n / 10);
            if n % 2 == 1 {
                // What is hidden is in the right half here, and differs from file to file.
                let file = crate::jpeg::tests::file((70, 20 + n / 10), &COLOUR, 32, n.into());
                return parts_to_cut(&file, &[[0, 0, 32, 20 + n / 10]]).remove(0);
            }
            let mut png = Png::new(width, height, [2, 6][n as usize / 2 % 2], 8);
            for (i, pixel) in (0..).zip(&mut png.pixels) {
                let shown = i % width >= width / 2;
                pixel.fill(if shown { 7 } else { 0xEE });
            }
            parts_to_cut(&png.encode(), &[[width / 2, 0, width / 2, height]]).remove(0)
        });
        let photos: Vec<Image> = photos.collect();
        let doc = document_with(&photos.iter().collect::<Vec<_>>());
        let mut pdf = Vec::new();
        assert_eq!(doc.write_naming_uncut(&mut pdf).unwrap(), []);
        let drawn = drawn_of(&pdf);
        // 38 of the 75 PNG files have an alpha, and so a soft mask.
        let (jpegs, pngs): (Vec<_>, Vec<_>) = drawn
            .iter()
            .partition(|(entries, _)| entries.contains("/DCTDecode"));
        assert_eq!((jpegs.len(), pngs.len()), (75, 75 + 37));
        for (entries, rows) in pngs {
            assert!(!rows.contains(&0xEE), "{entries}");
            assert!(rows.contains(&7), "{entries}");
        }
        // The files of the same height show the same, whatever they hide.
        let shown: std::collections::HashSet<&Vec<u8>> =
            jpegs.iter().map(|(_, data)| data).collect();
        assert_eq!(shown.len(), 15);
    }

    #[test]
    fn the_rows_of_a_part_keep_their_filters_and_no_bit_beside_the_part() {
        for (color_type, depths) in KINDS.iter().filter(|(t, _)| matches!(t, 0 | 2 | 3)) {
            for (&bits, filter) in depths.iter().flat_map(|b| (0..=5).map(move |f| (b, f))) {
                for (width, height) in SIZES {
                    let png = Png {
                        filter,
                        ..Png::new(width, height, *color_type, bits)
                    };
                    let parts = parts(width, height);
                    let (image, cut) = with_parts(&png, &parts, &mut ImageAllowance::default());
                    for ([x, y, w, h], part) in parts.into_iter().zip(cut) {
                        if (w, h) == (width, height) {
                            continue;
                        }
                        let what = format!(
                            "{color_type} {bits} {filter} {width}x{height} {x} {y} {w} {h}"
                        );
                        let part = part.expect(&what);
                        let (
                            Encoding::Png {
                                data,
                                space,
                                bits: written,
                                mask,
                                alpha,
                            },
                            Encoding::Png { space: whole, .. },
                        ) = (&part.inner.encoding, &image.inner.encoding)
                        else {
                            panic!("{what}: not passed through");
                        };
                        assert_eq!((space, *written, *mask), (whole, bits, None), "{what}");
                        assert!(alpha.is_none(), "{what}");
                        let cut = png.cut(x, y, w, h);
                        let bpp = (cut.pixels[0].len() * usize::from(bits)).div_ceil(8);
                        let rows = decompress_to_vec_zlib(&part.inner.png_data(data)).unwrap();
                        let expected: Vec<Vec<u8>> = cut
                            .pixels
                            .chunks(w as usize)
                            .map(|row| cut.row(row))
                            .collect();
                        let mut previous = vec![0; expected[0].len()];
                        let mut read = Vec::new();
                        for (i, row) in rows.chunks(1 + previous.len()).enumerate() {
                            let kind = if filter == 5 {
                                (y as usize + i) % 5
                            } else {
                                filter.into()
                            };
                            assert_eq!(usize::from(row[0]), kind, "{what}");
                            let mut row = row[1..].to_vec();
                            unfilter(kind as u8, &mut row, &previous, bpp);
                            previous.clone_from(&row);
                            read.push(row);
                        }
                        assert_eq!(read, expected, "{what}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_part_keeps_the_colour_key_and_drops_the_soft_mask_of_what_is_opaque() {
        // Entry 1 of the palette is transparent.
        let mut png = Png::new(4, 4, 3, 2);
        png.transparency = Some(vec![255, 0]);
        let part = part_of(&png, [1, 1, 2, 2]).unwrap();
        assert!(matches!(
            part.inner.encoding,
            Encoding::Png {
                mask: Some((1, 1)),
                ..
            }
        ));
        // Only the last pixel is transparent.
        let mut png = Png::new(2, 1, 6, 8);
        png.pixels = vec![vec![1, 2, 3, 255], vec![4, 5, 6, 0]];
        let alpha = |png: &Png, part| decoded(&part_of(png, part).unwrap()).2;
        assert_eq!(alpha(&png, [0, 0, 1, 1]), None);
        assert_eq!(alpha(&png, [1, 0, 1, 1]), Some(vec![0]));
        // Only the first rows of the part are opaque.
        for interlaced in [false, true] {
            let mut png = Png {
                interlaced,
                ..Png::new(40, 40, 6, 8)
            };
            png.pixels = (0..1600)
                .map(|pixel| vec![1, 2, 3, if pixel < 800 { 255 } else { 9 }])
                .collect();
            assert_eq!(
                alpha(&png, [0, 10, 40, 20]),
                Some([[255; 400], [9; 400]].concat())
            );
            // Or its first columns.
            for (i, pixel) in png.pixels.iter_mut().enumerate() {
                pixel[3] = if i % 40 < 39 { 255 } else { 9 };
            }
            assert_eq!(alpha(&png, [3, 0, 36, 40]), None);
            assert_eq!(
                alpha(&png, [3, 39, 37, 1]),
                Some([&[255; 36][..], &[9]].concat())
            );
        }
    }

    #[test]
    fn tells_parts_of_one_file_apart() {
        let png = Png::new(9, 7, 0, 1);
        let image = Image::from_bytes(png.encode()).unwrap();
        let part = part_of(&png, [3, 2, 5, 4]).unwrap();
        assert_ne!(part, image);
        let again = part_of(&png, [3, 2, 5, 4]).unwrap();
        assert_eq!(part, again);
        // Each is looked up by its hash.
        assert_eq!(digest(&part), digest(&again));
        assert_ne!(digest(&part), digest(&image));
        let file = |width| Image::from_bytes(Png::new(width, 7, 0, 1).encode()).unwrap();
        assert_eq!(digest(&image), digest(file(9)));
        assert_ne!(digest(&image), digest(file(8)));
        // The same part of another file is told apart by the file.
        let elsewhere = part_of(&Png::new(8, 7, 0, 1), [3, 2, 5, 4]).unwrap();
        assert_ne!(digest(&part), digest(&elsewhere));
        for other in [[2, 2, 5, 4], [3, 1, 5, 4], [3, 2, 4, 4], [3, 2, 5, 3]] {
            let other = part_of(&png, other).unwrap();
            assert_ne!(part, other);
            assert_ne!(digest(&part), digest(&other));
        }
        // Reaching past the image, or empty.
        for part in [
            [9, 0, 1, 1],
            [0, 7, 1, 1],
            [5, 0, 5, 1],
            [0, 4, 1, 4],
            [0, 0, 0, 1],
            [0, 0, 1, 0],
            [u32::MAX, 0, 1, 1],
            [0, u32::MAX, 1, 1],
        ] {
            assert_eq!(part_of(&png, part), Err(Uncut::Outside), "{part:?}");
        }
    }

    /// The parts of the JPEG file `data`, column, row, width and height of each.
    fn jpeg_parts(
        data: &[u8],
        parts: &[[u32; 4]],
        allowance: &mut ImageAllowance,
    ) -> Vec<std::result::Result<Image, Uncut>> {
        Image::from_bytes_with_parts(data, allowance, |_, _| {
            let parts = parts.iter();
            parts
                .map(|&[x, y, w, h]| ImagePart::new(x, y, w, h))
                .collect()
        })
        .unwrap()
    }

    /// The part of the JPEG file `data` with column, row, width and height `part`.
    fn jpeg_part(data: &[u8], part: [u32; 4]) -> Image {
        let mut parts = jpeg_parts(data, &[part], &mut ImageAllowance::default());
        parts.remove(0).unwrap()
    }

    #[test]
    fn cuts_only_the_whole_out_of_a_damaged_jpeg_file() {
        // Its Huffman table is cut off.
        let data = jpeg(0xC0, 8, 4, 6, 3, false);
        let image = Image::from_bytes(&data[..]).unwrap();
        let mut allowance = ImageAllowance::default();
        let parts = [[0, 0, 1, 1], [0, 0, 4, 6], [0, 0, 4, 7]];
        assert_eq!(
            jpeg_parts(&data, &parts, &mut allowance),
            [Err(Uncut::Jpeg), Ok(image), Err(Uncut::Outside)]
        );
    }

    /// Blocks of a component in an MCU, as most colour photos have them.
    const COLOUR: [(u32, u32); 3] = [(2, 2), (1, 1), (1, 1)];

    #[test]
    fn a_part_of_a_jpeg_file_is_drawn_from_its_own_corner() {
        let file = crate::jpeg::tests::file((70, 50), &COLOUR, 70, 0);
        let objects = |part: &Image| -> Vec<String> {
            let objects = part.object_bytes(8, Compression::Flate);
            assert_eq!(objects.len(), part.object_count());
            let text = |object: &Vec<u8>| String::from_utf8_lossy(object).into_owned();
            objects.iter().map(text).collect()
        };
        let entries = |width: u32, height: u32| {
            format!(
                " /Filter /DCTDecode /Type /XObject /Subtype /Image /Width {width} /Height \
                 {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 >>\nstream\n"
            )
        };
        let mut allowance = ImageAllowance::default();
        let parts = [[32, 16, 25, 20], [37, 23, 25, 20], [37, 23, 25, 19]];
        let parts = jpeg_parts(&file, &parts, &mut allowance);
        let [Ok(at_mcu), Ok(within), Ok(other)] = &parts[..] else {
            panic!("{parts:?}")
        };
        // From an MCU on, the JPEG file's image is the part.
        assert_eq!((at_mcu.width(), at_mcu.height()), (25, 20));
        let [drawn] = &objects(at_mcu)[..] else {
            panic!("one object")
        };
        assert!(drawn.contains(&entries(25, 20)), "{drawn}");
        // Within an MCU, it begins 5 columns and 7 rows before.
        assert_eq!((within.width(), within.height()), (25, 20));
        let [form, drawn] = &objects(within)[..] else {
            panic!("two objects")
        };
        assert!(drawn.contains(&entries(30, 27)), "{drawn}");
        assert_eq!(
            form,
            "<< /Length 30 /Type /XObject /Subtype /Form /BBox [0 0 25 20] /Matrix [0.04 0 0 \
             0.05 0 0] /Resources << /XObject << /Im0 9 0 R >> >> >>\nstream\nq\n30 0 0 27 -5 0 \
             cm\n/Im0 Do\nQ\n\nendstream"
        );
        assert_eq!(*within, jpeg_part(&file, [37, 23, 25, 20]));
        assert_ne!(within, other);
        // Within an MCU from the left or from the top alone, as most crops are.
        for (part, size, drawn_at) in [
            ([37, 16, 25, 20], (30, 20), "\n30 0 0 20 -5 0 cm\n"),
            ([32, 23, 25, 20], (25, 27), "\n25 0 0 27 0 0 cm\n"),
        ] {
            let part = jpeg_part(&file, part);
            let [form, drawn] = &objects(&part)[..] else {
                panic!("two objects")
            };
            assert!(drawn.contains(&entries(size.0, size.1)), "{drawn}");
            assert!(form.contains(drawn_at), "{form}");
        }
    }

    #[test]
    fn a_part_of_a_jpeg_file_keeps_its_colour_space_and_inverted_inks() {
        for (count, space) in [(1, "DeviceGray"), (4, "DeviceCMYK")] {
            let mut file = crate::jpeg::tests::file((40, 20), &vec![(1, 1); count], 40, 0);
            file.splice(2..2, *b"\xFF\xEE\0\x0EAdobe\0\x64\0\0\0\0\0");
            let part = jpeg_part(&file, [8, 8, 9, 9]);
            let object = part.object_bytes(1, Compression::Flate).concat();
            let object = String::from_utf8_lossy(&object);
            assert!(
                object.contains(&format!("/ColorSpace /{space} ")),
                "{object}"
            );
            assert_eq!(object.contains("/Decode [1 0 1 0 1 0 1 0]"), count == 4);
            assert!(object.contains("Adobe\0"));
        }
    }

    #[test]
    fn a_pdf_of_a_part_of_a_jpeg_file_does_not_depend_on_what_is_beyond_it() {
        for sizes in [&[(1, 1)][..], &COLOUR] {
            let pdf = |beyond: u64, width: u32| {
                let file = crate::jpeg::tests::file((70, 50), sizes, 48, beyond);
                let mut doc = crate::Document::new();
                doc.add_page(crate::PageSize::A4)
                    .unwrap()
                    .draw_image(
                        &jpeg_part(&file, [3, 5, width, 40]),
                        crate::Pt(0.0),
                        crate::Pt(0.0),
                        crate::Pt(90.0),
                        crate::Pt(80.0),
                    )
                    .unwrap();
                doc.to_bytes().unwrap()
            };
            assert!(pdf(1, 45) == pdf(2, 45));
            // One column more, and it does.
            assert!(pdf(1, 46) != pdf(2, 46));
        }
    }

    #[test]
    fn a_part_is_cut_out_of_the_only_scan_of_a_jpeg_file_whatever_follows_it() {
        let file = crate::jpeg::tests::file((40, 20), &COLOUR, 40, 0);
        let part = [9, 3, 20, 9];
        let expected = jpeg_part(&file, part).object_bytes(1, Compression::Flate);
        // A second frame header, which libjpeg refuses when it comes to it.
        let more = [&file[..file.len() - 2], b"\xFF\xC0\0\x02\xFF\xD9"].concat();
        assert!(jpeg_in_pdf(&more) == jpeg_in_pdf(&file));
        let cut = jpeg_part(&more, part).object_bytes(1, Compression::Flate);
        assert!(cut == expected);
    }

    #[test]
    fn parts_of_jpeg_files_take_the_allowance_of_the_document() {
        let file = crate::jpeg::tests::file((70, 50), &COLOUR, 70, 0);
        let parts = [[3, 5, 40, 40], [0, 0, 70, 50], [3, 5, 40, 40]];
        let cut = |work: u64, room: usize| {
            let mut allowance = ImageAllowance::default().with_cutting(work, room);
            let parts = jpeg_parts(&file, &parts, &mut allowance);
            let cut: Vec<_> = parts.iter().map(|part| part.as_ref().err()).collect();
            assert_eq!(cut[1], None, "the whole image takes nothing");
            assert!(cut.iter().flatten().all(|&&why| why == Uncut::Allowance));
            let cut = [cut[0].is_none(), cut[2].is_none()];
            (
                cut,
                work - allowance.parts.work,
                room - allowance.parts.room,
            )
        };
        let ([true, true], work, room) = cut(1 << 40, 1 << 40) else {
            panic!("not cut");
        };
        assert_eq!(cut(work, room), ([true, true], work, room));
        assert_eq!(cut(work - 1, room).0, [true, false]);
        assert_eq!(cut(work, room - 1).0, [true, false]);
        assert_eq!(cut(work, 0).0, [false, false]);
        assert_eq!(cut(9, room), ([false, false], 0, 0));
    }

    /// The work that reading `png` and cutting `part` out of it takes, that is known before it
    /// is read and that of its blocks, and the bytes of the compressed part.
    fn work(png: &Png, part: [u32; 4]) -> (u64, u64, usize) {
        let mut allowance = ImageAllowance::default().with_cutting(u64::MAX, usize::MAX);
        let (_, parts) = with_parts(png, &[part], &mut allowance);
        assert!(parts[0].is_ok());
        let written = usize::MAX - allowance.parts.room;
        let size = png.rows().len();
        let data = compress_to_vec_zlib(&png.rows(), 6);
        let compressed = (&[][..], &FileData::Copied(data));
        let (rows, blocks) = inflate(compressed, size, &mut ImageAllowance::default());
        assert!(rows.is_ok());
        let blocks = blocks as u64 * 43_000;
        let all = u64::MAX - allowance.parts.work;
        (all - blocks - 200 * written as u64, blocks, written)
    }

    /// The work of cutting a part of `rows` rows, before which the filters of `unfiltered` bytes
    /// are undone, and which has `cut` bytes itself.
    fn cutting(rows: u64, unfiltered: u64, cut: u64) -> u64 {
        400_000 + 200 * rows + 25 * unfiltered + 12 * cut
    }

    /// The work of reading `png`, of which `pixels` are taken apart, but for its blocks.
    fn reading(png: &Png, pixels: u64) -> u64 {
        90 * png.encode().len() as u64 + 10 * png.rows().len() as u64 + 60 * pixels
    }

    #[test]
    fn cuts_parts_only_within_the_allowance() {
        // Half of 100 rows of 100 bytes and that of their filter type. The filters are undone
        // of the rows down to the part's first, and below it of the first pixel; an interlaced
        // image is decoded and has none.
        for (interlaced, y, expected) in [
            (false, 0, cutting(50, 101 + 49 * 2, 50 * 101)),
            (false, 50, cutting(100, 51 * 101 + 49 * 2, 50 * 101)),
            (true, 0, cutting(50, 0, 50 * 100)),
            (true, 50, cutting(50, 0, 50 * 100)),
        ] {
            let png = Png {
                interlaced,
                filter: 0,
                ..Png::new(100, 100, 0, 8)
            };
            let part = [0, y, 100, 50];
            let (known, blocks, room) = work(&png, part);
            let reading = reading(&png, if interlaced { 10_000 } else { 0 });
            assert_eq!(known, reading + expected, "{interlaced} {y}");
            let read = reading + blocks;
            let all = read + expected + 200 * room as u64;
            let cut = |work: u64, room: usize| {
                let mut allowance = ImageAllowance::default().with_cutting(work, room);
                let whole = [0, 0, 100, 100];
                let (image, mut parts) = with_parts(&png, &[part, whole, part], &mut allowance);
                // The whole image takes nothing.
                assert_eq!(parts.remove(1), Ok(image));
                let parts: Vec<bool> = parts.into_iter().map(|part| part.is_ok()).collect();
                (parts, allowance.parts.work, allowance.parts.room)
            };
            // Just enough, and one byte of the compressed part too few: the time is spent.
            assert_eq!(cut(all, room), (vec![true, false], 0, 0));
            assert_eq!(cut(all - 1, usize::MAX).0, [false, false]);
            assert!(cut(all - 1, usize::MAX).1 < 200);
            // Not enough to read the image and to cut a part: nothing is spent.
            assert_eq!(cut(known - 1, 9), (vec![false, false], known - 1, 9));
            // Too little room: each part spends the time to fill it.
            let (parts, left, still) = cut(10 * all, room - 1);
            assert_eq!((parts, still), (vec![false, false], room - 1));
            let spent = read + 2 * (expected + 200 * (room as u64 - 1));
            assert_eq!(left, 10 * all - spent);
            // Room for one part and not for two, and time for both, which read the image once.
            assert_eq!(cut(10 * all, 2 * room - 1).0, [true, false]);
            assert_eq!(cut(2 * all - read, 2 * room), (vec![true, true], 0, 0));
        }
        // Pixels of less than a byte: the filters of all the rows are undone. So are those of
        // an alpha, whose pixels are looked at.
        let png = Png::new(100, 100, 0, 1);
        let (known, ..) = work(&png, [20, 50, 80, 50]);
        assert_eq!(known, reading(&png, 0) + cutting(100, 100 * 14, 50 * 11));
        let png = Png {
            filter: 0,
            ..Png::new(100, 100, 4, 8)
        };
        let (known, ..) = work(&png, [20, 50, 80, 50]);
        let alpha = cutting(100, 100 * 101, 50 * 81);
        let samples = cutting(100, 51 * 101 + 49 * 22, 50 * 81);
        assert_eq!(known, reading(&png, 10_000) + alpha + samples);
    }

    #[test]
    fn the_blocks_of_a_png_file_that_parts_are_cut_out_of_take_work() {
        let png = Png::new(40, 30, 0, 8);
        let data = compress_to_vec_zlib(&png.rows(), 6);
        let work = |blocks: usize| {
            // Empty stored blocks before the others.
            let empty = [0, 0, 0, 0xFF, 0xFF].repeat(blocks);
            let file = png.encode_with(&[&data[..2], &empty, &data[2..]].concat());
            let mut allowance = ImageAllowance::default().with_cutting(1 << 40, 1 << 40);
            let part = |_, _| vec![ImagePart::new(1, 0, 39, 30)];
            let parts = Image::from_bytes_with_parts(file, &mut allowance, part).unwrap();
            assert!(parts[0].is_ok());
            (1 << 40) - allowance.parts.work
        };
        assert_eq!(work(100) - work(0), 100 * (43_000 + 5 * 90));
        // Damage that shows only after them, in rows in memory and row by row.
        for held in [ALL_HELD, 1] {
            let work = |blocks: usize| {
                let empty = [0, 0, 0, 0xFF, 0xFF].repeat(blocks);
                let mut stream = [&data[..2], &empty, &data[2..]].concat();
                *stream.last_mut().unwrap() ^= 1;
                let parts = parts_to_cut(&png.encode_with(&stream), &[[1, 0, 39, 30]]);
                let mut allowance = ImageAllowance::default().with_cutting(1 << 40, 1 << 40);
                allowance = allowance.with_held(held);
                let cut = Image::cut(&[&parts[0]], false, None, &mut allowance);
                assert_eq!(cut, [Some(Err(Uncut::Png))]);
                assert_eq!(allowance.parts.room, 1 << 40);
                (1 << 40) - allowance.parts.work
            };
            assert_eq!(work(100) - work(0), 100 * (43_000 + 5 * 90), "{held}");
        }
    }

    #[test]
    fn a_png_file_of_which_no_part_can_be_cut_is_not_decompressed() {
        let png = Png::new(100, 100, 6, 8);
        let part = ImagePart::new(1, 0, 99, 100);
        let (known, ..) = work(&png, [1, 0, 99, 100]);
        for (work, inflated) in [(known, 1), (1_000_000, 0)] {
            assert!(inflated == 1 || work < known);
            let mut allowance = ImageAllowance::default().with_cutting(work, usize::MAX);
            let before = INFLATED.with(std::cell::Cell::get);
            let parts =
                Image::from_bytes_with_parts(png.encode(), &mut allowance, |_, _| vec![part; 1000]);
            assert_eq!(parts.unwrap(), vec![Err(Uncut::Allowance); 1000]);
            assert_eq!(INFLATED.with(std::cell::Cell::get) - before, inflated);
            assert!(inflated == 1 || allowance.parts.work == work);
        }
    }

    #[test]
    fn parts_need_nothing_of_what_whole_images_may_take() {
        // Colours and an alpha that are taken apart, more pixels than the file's length allows.
        let mut png = Png {
            filter: 0,
            ..Png::new(400, 400, 6, 8)
        };
        for pixel in &mut png.pixels {
            *pixel = vec![7, 7, 7, 9];
        }
        let nothing = || {
            let mut allowance = ImageAllowance::new(0);
            allowance.pixels = 0;
            allowance
        };
        for interlaced in [false, true] {
            png.interlaced = interlaced;
            let mut allowance = nothing();
            let whole = Image::from_bytes_within(png.encode(), &mut nothing());
            assert!(matches!(whole, Err(Error::DecodedImagesTooLarge { .. })));
            let part = |_, _| vec![ImagePart::new(1, 0, 399, 400)];
            let parts = Image::from_bytes_with_parts(png.encode(), &mut allowance, part).unwrap();
            assert_eq!(parts[0], part_of(&png, [1, 0, 399, 400]), "{interlaced}");
        }
    }

    #[test]
    fn each_file_that_parts_are_cut_out_of_adds_to_the_allowance() {
        let png = |pixel: &dyn Fn(u32) -> u16| {
            let mut png = Png::new(64, 64, 2, 8);
            for (i, pixels) in (0..).zip(&mut png.pixels) {
                *pixels = vec![pixel(3 * i), pixel(3 * i + 1), pixel(3 * i + 2)];
            }
            png
        };
        let noise = png(&|i| i.wrapping_mul(2_654_435_761).to_be_bytes()[0].into());
        let flat = png(&|_| 7);
        let jpeg = crate::jpeg::tests::file((70, 50), &COLOUR, 70, 0);
        let cut = |file: Vec<u8>, parts: usize, allowance: &mut ImageAllowance| {
            let file = &file[..];
            let parts = vec![[1, 0, 63, 48]; parts];
            let parts = jpeg_parts(file, &parts, allowance).into_iter();
            parts.filter(std::result::Result::is_ok).count()
        };
        // Nothing but what the files add: any number of files that are cut once each.
        let none = ImageAllowance::default().with_cutting(0, 0);
        let mut allowance = none.with_cutting_by_byte(1000, 2);
        for _ in 0..100 {
            assert_eq!(cut(noise.encode(), 1, &mut allowance), 1);
        }
        let CutAllowance { work, room, .. } = allowance.parts;
        let length = noise.encode().len();
        assert!(work < 100_000 * length as u64 && room < 200 * length);
        // Not a hundred parts of one of them, nor one of a file that is short for its pixels.
        let mut allowance = ImageAllowance::default()
            .with_cutting(0, 0)
            .with_cutting_by_byte(1000, 2);
        let of_one = cut(noise.encode(), 100, &mut allowance);
        assert!((1..30).contains(&of_one), "{of_one}");
        let mut allowance = ImageAllowance::default()
            .with_cutting(0, 0)
            .with_cutting_by_byte(1000, 2);
        assert_eq!(cut(flat.encode(), 1, &mut allowance), 0);
        // A JPEG file adds its share too, and one that no part is cut out of adds nothing.
        let mut allowance = ImageAllowance::default()
            .with_cutting(1 << 40, 1 << 40)
            .with_cutting_by_byte(1 << 40, 1 << 40);
        assert_eq!(cut(jpeg.clone(), 1, &mut allowance), 1);
        let end = end_of_jpeg(&jpeg);
        assert!(allowance.parts.work > (end as u64) << 40);
        assert!(allowance.parts.room > end << 40);
        for file in [jpeg, noise.encode()] {
            let mut allowance = ImageAllowance::default()
                .with_cutting(5, 6)
                .with_cutting_by_byte(7, 8);
            assert_eq!(cut(file.clone(), 0, &mut allowance), 0);
            Image::from_bytes_within(file, &mut allowance).unwrap();
            assert_eq!((allowance.parts.work, allowance.parts.room), (5, 6));
        }
    }

    #[test]
    fn cuts_no_parts_out_of_rows_of_more_than_four_mebibytes() {
        for (width, cut) in [((1 << 22) - 1, true), (1 << 22, false)] {
            let mut png = Png::new(1, 2, 0, 8);
            png.width = width;
            let rows = vec![0; 2 * (1 + width as usize)];
            let data = png.encode_with(&compress_to_vec_zlib(&rows, 1));
            let mut allowance = ImageAllowance::default();
            let parts = Image::from_bytes_with_parts(data, &mut allowance, |of, _| {
                assert_eq!(of, width);
                vec![ImagePart::new(1, 0, 1, 2)]
            })
            .unwrap();
            assert_eq!(parts[0].is_ok(), cut, "{width}");
            assert!(cut || parts[0] == Err(Uncut::Allowance));
        }
    }

    #[test]
    fn a_part_takes_no_more_room_than_its_compressed_rows() {
        let mut png = Png::new(400, 400, 6, 8);
        png.pixels
            .iter_mut()
            .for_each(|pixel| *pixel = vec![9, 9, 9, 100]);
        let part = part_of(&png, [1, 1, 398, 398]).unwrap();
        let Encoding::Decoded { samples, alpha, .. } = &part.inner.encoding else {
            panic!("{part:?}");
        };
        let room = samples.data.room() + alpha.as_ref().unwrap().data.room();
        assert!(room < 7000, "{room} bytes");
    }

    #[test]
    fn predicts_as_paeth_for_all_bytes() {
        for a in 0..=255 {
            for b in 0..=255 {
                // For one row of the table in one step, since a debug build is slow.
                let ours: [u8; 256] = std::array::from_fn(|c| paeth(a, b, c as u8));
                let specified = std::array::from_fn(|c| specified_paeth(a, b, c as u8));
                assert_eq!(ours, specified, "{a} {b}");
            }
        }
    }

    /// The Paeth predictor as the PNG specification writes it (9.4).
    pub(crate) fn specified_paeth(a: u8, b: u8, c: u8) -> u8 {
        let p = i32::from(a) + i32::from(b) - i32::from(c);
        let [pa, pb, pc] = [a, b, c].map(|x| (p - i32::from(x)).abs());
        if pa <= pb && pa <= pc {
            a
        } else if pb <= pc {
            b
        } else {
            c
        }
    }

    #[test]
    fn decodes_every_kind_of_png_as_the_specification_says() {
        let kinds = KINDS
            .iter()
            .flat_map(|(kind, depths)| depths.iter().map(|&b| (*kind, b)));
        for ((color_type, bits), (width, height)) in
            kinds.flat_map(|kind| SIZES.map(|size| (kind, size)))
        {
            let plain = matches!(color_type, 0 | 2 | 3);
            for (interlaced, transparent) in [(false, true), (true, true), (true, false)] {
                let mut png = Png::new(width, height, color_type, bits);
                png.interlaced = interlaced;
                if plain && transparent {
                    png.transparency = Some(match color_type {
                        0 | 2 => png.pixels[0].iter().flat_map(|v| v.to_be_bytes()).collect(),
                        _ => vec![0, 128, 0, 255, 0],
                    });
                }
                let image = Image::from_bytes(png.encode()).unwrap();
                let (samples, space, alpha) = decoded(&image);
                let (expected, expected_alpha) = png.expected();
                let case = format!(
                    "type {color_type}, {bits} bits, {width} x {height}, \
                     interlaced {interlaced}, transparent {transparent}"
                );
                assert_eq!(samples, expected, "{case}");
                let gray = matches!(color_type, 0 | 4);
                let expected_space = if gray {
                    ColorSpace::Gray
                } else {
                    ColorSpace::Rgb
                };
                assert_eq!(space, expected_space, "{case}");
                let shows = expected_alpha.iter().any(|&a| a != 255);
                assert_eq!(alpha, shows.then_some(expected_alpha), "{case}");
                // The colours of a picture whose alpha is not in its pixels go into the PDF
                // as the file has them, with an alpha of a bit where that is enough.
                match &image.inner.encoding {
                    Encoding::Png { data, alpha, .. } if plain && !interlaced => {
                        let data = image.inner.png_data(data);
                        assert_eq!(*data, compress_to_vec_zlib(&png.rows(), 6), "{case}");
                        let alpha_bits = if color_type == 3 { 8 } else { 1 };
                        assert!(alpha.iter().all(|a| a.bits == alpha_bits), "{case}");
                        assert_eq!(image.needs_pdf_15(), bits == 16, "{case}");
                    }
                    Encoding::Decoded { .. } if !plain || interlaced => {
                        assert!(!image.needs_pdf_15(), "{case}");
                    }
                    other => panic!("{case}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn a_transparent_colour_becomes_a_soft_mask_of_one_bit() {
        // Every other pixel of a row of nine is the transparent colour.
        let mut png = Png::new(9, 2, 0, 8);
        png.pixels = (0..18)
            .map(|i| vec![if i % 9 % 2 == 0 { 7 } else { 9 }])
            .collect();
        png.transparency = Some(vec![0, 7]);
        let image = Image::from_bytes(png.encode()).unwrap();
        let objects = image.object_bytes(5, Compression::None);
        assert_eq!((objects.len(), image.object_count()), (2, 2));
        let colours = String::from_utf8_lossy(&objects[0]);
        assert!(colours.contains("/Predictor 15"), "{colours}");
        assert!(
            colours.contains("/BitsPerComponent 8 /SMask 6 0 R >>"),
            "{colours}"
        );
        assert_eq!(
            objects[1],
            b"<< /Length 4 /Type /XObject /Subtype /Image /Width 9 /Height 2 \
              /ColorSpace /DeviceGray /BitsPerComponent 1 >>\nstream\n\
              \x55\x00\x55\x00\nendstream"
        );
        // Two ranges of palette entries that are all or nothing: a bit is enough as well.
        let mut png = Png::new(3, 1, 3, 8);
        png.pixels = vec![vec![0], vec![1], vec![2]];
        png.transparency = Some(vec![0, 255, 0]);
        let image = Image::from_bytes(png.encode()).unwrap();
        let mask = &image.object_bytes(1, Compression::None)[1];
        assert!(mask.ends_with(b"/BitsPerComponent 1 >>\nstream\n\x40\nendstream"));
        // With an entry between, it is not.
        png.transparency = Some(vec![0, 128, 255]);
        let image = Image::from_bytes(png.encode()).unwrap();
        let mask = &image.object_bytes(1, Compression::None)[1];
        assert!(mask.ends_with(b"/BitsPerComponent 8 >>\nstream\n\x00\x80\xFF\nendstream"));
    }

    #[test]
    fn decodes_each_filter_type_alone() {
        for filter in 0..=4 {
            let mut png = Png::new(9, 7, 6, 8);
            png.filter = filter;
            let image = Image::from_bytes(png.encode()).unwrap();
            let (samples, _, alpha) = decoded(&image);
            let (expected, expected_alpha) = png.expected();
            assert_eq!(
                (samples, alpha),
                (expected, Some(expected_alpha)),
                "filter {filter}"
            );
        }
    }

    #[test]
    fn scales_small_samples_to_eight_bits() {
        let mut png = Png::new(4, 1, 0, 2);
        png.pixels = vec![vec![0], vec![1], vec![2], vec![3]];
        png.interlaced = true;
        assert_eq!(
            decoded(&Image::from_bytes(png.encode()).unwrap()).0,
            [0, 85, 170, 255]
        );
        let mut png = Png::new(2, 1, 0, 4);
        png.pixels = vec![vec![7], vec![15]];
        png.interlaced = true;
        assert_eq!(
            decoded(&Image::from_bytes(png.encode()).unwrap()).0,
            [119, 255]
        );
        let mut png = Png::new(2, 1, 2, 16);
        png.pixels = vec![vec![0x12FF, 0, 0xFFFF], vec![0x00FF, 0x8000, 1]];
        png.interlaced = true;
        assert_eq!(
            decoded(&Image::from_bytes(png.encode()).unwrap()).0,
            [0x12, 0, 0xFF, 0, 0x80, 0]
        );
    }

    #[test]
    fn palette_transparency_becomes_a_colour_key_mask_when_it_can() {
        let png = |transparency: &[u8]| {
            let mut png = Png::new(5, 4, 3, 4);
            png.transparency = Some(transparency.to_vec());
            Image::from_bytes(png.encode()).unwrap()
        };
        let mask = |image: &Image| match &image.inner.encoding {
            Encoding::Png {
                mask, alpha: None, ..
            } => Some(*mask),
            _ => None,
        };
        // Fully transparent entries in one range, the others opaque.
        assert_eq!(mask(&png(&[255, 0, 0, 0, 255])), Some(Some((1, 3))));
        assert_eq!(mask(&png(&[0])), Some(Some((0, 0))));
        assert_eq!(mask(&png(&[255, 255, 0])), Some(Some((2, 2))));
        // No transparent entry.
        assert_eq!(mask(&png(&[255, 255])), Some(None));
        assert_eq!(mask(&png(&[])), Some(None));
        // Two ranges, or partial transparency: a soft mask.
        for transparency in [&[0, 255, 0][..], &[255, 128], &[0, 1]] {
            let image = png(transparency);
            assert_eq!(mask(&image), None, "{transparency:?}");
            assert!(decoded(&image).2.is_some());
        }
    }

    #[test]
    fn opaque_alpha_needs_no_soft_mask() {
        let mut png = Png::new(3, 3, 6, 8);
        for pixel in &mut png.pixels {
            pixel[3] = 255;
        }
        assert_eq!(decoded(&Image::from_bytes(png.encode()).unwrap()).2, None);
        let mut png = Png::new(3, 3, 4, 16);
        for pixel in &mut png.pixels {
            pixel[1] = 0xFFFF;
        }
        assert_eq!(decoded(&Image::from_bytes(png.encode()).unwrap()).2, None);
    }

    #[test]
    fn keys_transparent_colours_at_the_full_bit_depth() {
        let mut png = Png::new(2, 1, 2, 16);
        png.pixels = vec![vec![0x1234, 5, 6], vec![0x1235, 5, 6]];
        png.transparency = Some(vec![0x12, 0x34, 0, 5, 0, 6]);
        let image = Image::from_bytes(png.encode()).unwrap();
        // The high bytes are equal, but only the first pixel is the key.
        assert_eq!(decoded(&image).2, Some(vec![0, 255]));
    }

    #[test]
    fn indices_beyond_the_palette_are_black() {
        let mut png = Png::new(3, 1, 3, 2);
        png.palette = Some(vec![10, 20, 30]);
        png.pixels = vec![vec![0], vec![1], vec![3]];
        let image = Image::from_bytes(png.encode()).unwrap();
        let Encoding::Png {
            space: ColorSpace::Indexed(palette),
            ..
        } = &image.inner.encoding
        else {
            panic!("not passed through");
        };
        assert_eq!(palette, &[10, 20, 30, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        png.interlaced = true;
        let image = Image::from_bytes(png.encode()).unwrap();
        assert_eq!(decoded(&image).0, [10, 20, 30, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn ignores_data_after_the_image_and_transparency_where_it_is_not_allowed() {
        let png = Png::new(4, 4, 2, 8);
        let mut rows = png.rows();
        rows.extend_from_slice(&[0; 100]);
        assert!(Image::from_bytes(png.encode_with(&compress_to_vec_zlib(&rows, 6))).is_ok());
        let mut png = Png::new(4, 4, 6, 8);
        png.transparency = Some(vec![0, 0]);
        let image = Image::from_bytes(png.encode()).unwrap();
        let (_, expected_alpha) = png.expected();
        assert_eq!(decoded(&image).2, Some(expected_alpha));
    }

    /// The message of the error reading `data`.
    /// The error for a file that cannot be read. What its header tells, reading only the header
    /// tells too.
    fn error(data: Vec<u8>) -> String {
        let of_header = ImageFile::from_bytes(data.clone());
        let is_png = data.starts_with(PNG_SIGNATURE);
        let error = Image::from_bytes(data).unwrap_err().to_string();
        match of_header {
            Err(of_header) => assert_eq!(of_header.to_string(), error),
            Ok(_) => assert!(is_png && error.contains("image data"), "{error}"),
        }
        error
    }

    #[test]
    fn refuses_damaged_png_files() {
        let png = Png::new(4, 3, 2, 8);
        let good = png.encode();
        let ihdr_crc = PNG_SIGNATURE.len() + 8 + 13;
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (
                good[..good.len() - 12].to_vec(),
                "the PNG file has no IEND chunk",
            ),
            (good[..45].to_vec(), "the PNG chunk at byte 33 is truncated"),
            (
                [&good[..33], b"\x80\0\0\0IDAT"].concat(),
                "the PNG chunk at byte 33 is too long",
            ),
            (
                {
                    let mut data = good.clone();
                    data[ihdr_crc] ^= 1;
                    data
                },
                "the PNG chunk IHDR at byte 8 has a wrong CRC",
            ),
            (
                {
                    let mut data = PNG_SIGNATURE.to_vec();
                    Png::chunk(&mut data, b"IDAT", b"");
                    data
                },
                "the PNG file does not start with an IHDR chunk",
            ),
            (
                {
                    let mut data = PNG_SIGNATURE.to_vec();
                    Png::chunk(&mut data, b"IHDR", &png.header()[..12]);
                    data
                },
                "the PNG IHDR chunk is not 13 bytes long",
            ),
            (
                {
                    let mut data = PNG_SIGNATURE.to_vec();
                    Png::chunk(&mut data, b"IHDR", &[&png.header()[..], &[0]].concat());
                    data
                },
                "the PNG IHDR chunk is not 13 bytes long",
            ),
            (
                png.encode_with(&compress_to_vec_zlib(&png.rows()[..30], 6)),
                "the PNG image data decompresses to 30 bytes, not 39",
            ),
            (
                png.encode_with(&compress_to_vec_zlib(&png.rows(), 6)[..8]),
                "the PNG image data is damaged",
            ),
            (
                {
                    let mut rows = png.rows();
                    rows[13] = 5;
                    png.encode_with(&compress_to_vec_zlib(&rows, 6))
                },
                "the PNG row at byte 13 of the image data has filter type 5",
            ),
        ];
        for (data, message) in cases {
            let err = error(data);
            assert!(
                err.starts_with(&format!("image data is damaged: {message}")),
                "{err}"
            );
        }
        let header = |width: u32, height: u32, bits: u8, color_type: u8, interlace: u8| {
            let mut png = Png::new(1, 1, 0, 8);
            png.width = width;
            png.height = height;
            png.bits = bits;
            png.color_type = color_type;
            let mut header = png.header();
            header[12] = interlace;
            let mut data = PNG_SIGNATURE.to_vec();
            Png::chunk(&mut data, b"IHDR", &header);
            Png::chunk(&mut data, b"IEND", b"");
            error(data)
        };
        assert_eq!(
            header(0, 1, 8, 0, 0),
            "image data is damaged: the PNG image is 0 x 1 pixels; each side must be 1 to 2^31 - 1"
        );
        assert!(header(1, 1 << 31, 8, 0, 0).contains("1 x 2147483648 pixels"));
        assert!(header(1, 1, 8, 5, 0).ends_with("the PNG colour type 5 does not exist"));
        assert!(
            header(1, 1, 4, 2, 0).ends_with("the PNG bit depth 4 is not allowed for colour type 2")
        );
        assert!(header(1, 1, 16, 3, 0).ends_with("bit depth 16 is not allowed for colour type 3"));
        assert!(header(1, 1, 8, 0, 2).ends_with("the PNG interlace method 2 does not exist"));

        let mut palette = Png::new(2, 2, 3, 8);
        palette.palette = None;
        assert!(error(palette.encode()).ends_with("the PNG palette image has no PLTE chunk"));
        palette.palette = Some(Vec::new());
        assert!(
            error(palette.encode())
                .ends_with("the PNG palette has 0 bytes, not 3 for each of 1 to 256 entries")
        );
        palette.palette = Some(vec![1, 2, 3, 4]);
        assert!(
            error(palette.encode())
                .ends_with("the PNG palette has 4 bytes, not 3 for each of 1 to 256 entries")
        );
        palette.palette = Some(vec![0; 771]);
        assert!(error(palette.encode()).contains("771 bytes"));
    }

    #[test]
    fn refuses_png_features_pdf_cannot_take() {
        let png = Png::new(2, 2, 0, 8);
        for (at, message) in [
            (10, "compression method 1 or filter method 0"),
            (11, "compression method 0 or filter method 1"),
        ] {
            let mut header = png.header();
            header[at] = 1;
            let mut data = PNG_SIGNATURE.to_vec();
            Png::chunk(&mut data, b"IHDR", &header);
            assert_eq!(
                error(data),
                format!("image data cannot be used: the PNG {message} is not the standard one, 0")
            );
        }
        let mut data = PNG_SIGNATURE.to_vec();
        Png::chunk(&mut data, b"IHDR", &png.header());
        Png::chunk(&mut data, b"ABCD", b"");
        assert_eq!(
            error(data),
            "image data cannot be used: the PNG file has a critical chunk ABCD this reader does \
             not know"
        );
        assert_eq!(
            error(b"GIF89a".to_vec()),
            "image data cannot be used: it is neither a JPEG nor a PNG file"
        );
    }

    #[test]
    fn refuses_png_files_whose_size_overflows() {
        // 2^31 - 1 rows of 6 × (2^31 - 1) bytes: more than 2^64 bytes of data. This
        // overflowed the arithmetic once.
        let mut png = Png::new(1, 1, 2, 16);
        png.width = 0x7FFF_FFFF;
        png.height = 0x7FFF_FFFF;
        let image = png.encode_with(&compress_to_vec_zlib(&[0; 10], 6));
        assert!(matches!(
            Image::from_bytes(image),
            Err(Error::ImageTooLarge { path: None })
        ));
    }

    #[test]
    fn counts_the_pixels_taken_apart_against_the_limit() {
        let refused = |png: &Png| {
            let image = png.encode_with(&compress_to_vec_zlib(&[0; 10], 6));
            match Image::from_bytes(image).unwrap_err() {
                Error::ImageTooLarge { .. } => true,
                // The size is fine, and the data is not of that size.
                Error::MalformedImage { reason, .. } => {
                    assert!(reason.contains("decompresses to"), "{reason}");
                    false
                }
                other => panic!("{other}"),
            }
        };
        // 8256 × 8256 palette pixels, interlaced: 68 MB of data, 204 MB decoded to RGB,
        // 272.6 MB with the alpha that partial transparency adds, over 2^28 bytes.
        let mut png = Png::new(1, 1, 3, 8);
        png.width = 8256;
        png.height = 8256;
        png.interlaced = true;
        png.transparency = Some(vec![128]);
        assert!(refused(&png));
        png.transparency = None;
        assert!(!refused(&png));
        // Without interlacing the colours are passed through, but each pixel is looked up
        // for its alpha all the same.
        png.interlaced = false;
        png.transparency = Some(vec![128]);
        assert!(refused(&png));
        png.transparency = None;
        assert!(!refused(&png));
        // So the largest images of 1 bit are 2^26 pixels in a palette with an alpha of its
        // own, 2^23 bytes of data, and 2^27 in grey with a transparent one. An image whose
        // transparency is a range of indices has no pixel looked up.
        let mut png = Png::new(1, 1, 3, 1);
        (png.width, png.height) = (1 << 13, 1 << 13);
        png.transparency = Some(vec![128, 64]);
        assert!(!refused(&png));
        png.height += 1;
        assert!(refused(&png));
        png.transparency = Some(vec![0]);
        (png.width, png.height) = (1 << 15, 1 << 15);
        assert!(!refused(&png));
        let mut png = Png::new(1, 1, 0, 1);
        (png.width, png.height) = (1 << 14, 1 << 13);
        png.transparency = Some(vec![0, 1]);
        assert!(!refused(&png));
        png.height += 1;
        assert!(refused(&png));
        png.transparency = None;
        assert!(!refused(&png));
    }

    #[test]
    fn a_soft_mask_shows_a_transparent_pixel_wherever_it_is() {
        for interlaced in [false, true] {
            for at in [0, 30, 59] {
                let mut png = Png::new(6, 10, 6, 8);
                png.interlaced = interlaced;
                for (i, pixel) in png.pixels.iter_mut().enumerate() {
                    pixel[3] = if i == at { 7 } else { 255 };
                }
                let image = Image::from_bytes(png.encode()).unwrap();
                let expected = (0..60).map(|i| if i == at { 7 } else { 255 }).collect();
                assert_eq!(decoded(&image).2, Some(expected), "{interlaced} {at}");
            }
        }
    }

    #[test]
    fn rows_that_do_not_compress_go_into_the_pdf_without_their_filters() {
        // Predictors are parameters of Flate (ISO 32000-1, 7.4.4.4), so there are none
        // without it.
        let mut png = Png::new(2, 2, 6, 8);
        png.pixels[0][3] = 9;
        let image = Image::from_bytes(png.encode()).unwrap();
        for object in image.object_bytes(1, Compression::Flate) {
            let object = String::from_utf8_lossy(&object).into_owned();
            assert!(!object.contains("/Filter"), "{object}");
            assert!(!object.contains("/DecodeParms"), "{object}");
        }
    }

    #[test]
    fn leaves_out_ancillary_chunks_with_a_wrong_crc_as_libpng_does() {
        let mut png = Png::new(3, 2, 3, 8);
        png.transparency = Some(vec![0]);
        let good = png.encode();
        let trns = good.windows(4).position(|w| w == b"tRNS").unwrap();
        // The CRC follows tRNS's one byte.
        let mut damaged = good.clone();
        damaged[trns + 5] ^= 1;
        let image = Image::from_bytes(damaged).unwrap();
        assert!(matches!(
            image.inner.encoding,
            Encoding::Png {
                mask: None,
                alpha: None,
                ..
            }
        ));
        // A critical chunk with a wrong CRC is still refused.
        let mut damaged = good;
        let plte = damaged.windows(4).position(|w| w == b"PLTE").unwrap();
        damaged[plte + 4] ^= 1;
        assert!(error(damaged).contains("the PNG chunk PLTE at byte"));
    }

    #[test]
    fn ignores_transparency_of_the_wrong_size() {
        // An empty tRNS for 16-bit grey: no key, so white stays opaque.
        let mut png = Png::new(2, 1, 0, 16);
        png.pixels = vec![vec![0xFFFF], vec![0]];
        png.transparency = Some(Vec::new());
        let image = Image::from_bytes(png.encode()).unwrap();
        assert!(matches!(
            image.inner.encoding,
            Encoding::Png {
                mask: None,
                alpha: None,
                ..
            }
        ));
        // A key of the wrong size for a colour image.
        let mut png = Png::new(2, 1, 2, 8);
        png.transparency = Some(vec![0, 0]);
        assert!(matches!(
            Image::from_bytes(png.encode()).unwrap().inner.encoding,
            Encoding::Png {
                mask: None,
                alpha: None,
                ..
            }
        ));
        // A palette tRNS longer than the palette is cut to its entries: index 2 does not
        // exist in a 1-bit image of two colours.
        let mut png = Png::new(2, 1, 3, 1);
        png.palette = Some(vec![0, 0, 0, 255, 255, 255]);
        png.transparency = Some(vec![255, 255, 0]);
        assert!(matches!(
            Image::from_bytes(png.encode()).unwrap().inner.encoding,
            Encoding::Png {
                mask: None,
                alpha: None,
                ..
            }
        ));
        // Nor does it when the palette has a third entry: a 1-bit index cannot reach it,
        // and a /Mask of [2 2] would be outside the samples' range.
        png.palette = Some(vec![0, 0, 0, 255, 255, 255, 9, 9, 9]);
        assert!(matches!(
            Image::from_bytes(png.encode()).unwrap().inner.encoding,
            Encoding::Png {
                mask: None,
                alpha: None,
                ..
            }
        ));
    }

    #[test]
    fn debug_output_leaves_out_the_file() {
        let image = Image::from_bytes(Png::new(64, 64, 2, 8).encode()).unwrap();
        let debug = format!("{image:?}");
        assert!(debug.starts_with("Image { bytes: "), "{debug}");
        assert!(debug.len() < 200, "{debug}");
    }

    #[test]
    fn refuses_png_files_too_large_to_decode_before_decompressing() {
        // 2^14 x 2^12 RGBA pixels at 8 bits, plus filter bytes: just over 2^28 bytes.
        let mut png = Png::new(1, 1, 6, 8);
        png.width = 1 << 14;
        png.height = 1 << 12;
        let image = png.encode_with(&compress_to_vec_zlib(&[0; 10], 6));
        let err = Image::from_bytes(image).unwrap_err();
        assert!(
            matches!(err, Error::ImageTooLarge { path: None }),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "image data is too large: its pixels would take more than 268435456 bytes"
        );
        // 2^29 pixels of 1 bit are 2^26 bytes of data, but decoded, with interlacing, they
        // would take 2^29 bytes.
        let mut small = Png::new(1, 1, 0, 1);
        small.width = 1 << 15;
        small.height = 1 << 14;
        small.interlaced = true;
        let image = small.encode_with(&compress_to_vec_zlib(&[0; 10], 6));
        assert!(matches!(
            Image::from_bytes(image),
            Err(Error::ImageTooLarge { .. })
        ));
        // Without interlacing, it is passed through: the size is fine.
        small.interlaced = false;
        let image = small.encode_with(&compress_to_vec_zlib(&[0; 10], 6));
        assert!(error(image).contains("decompresses to"));
        // Exactly at the limit is fine as far as the size goes: 2^28 - 1 grey pixels and a
        // filter byte.
        png.width = (1 << 28) - 1;
        png.height = 1;
        png.color_type = 0;
        let image = png.encode_with(&compress_to_vec_zlib(&[0; 10], 6));
        assert!(error(image).contains("decompresses to"));
    }

    /// A JPEG file of one scan: a JFIF header, an optional APP14 segment and a frame header with
    /// marker `sof`. The scan codes the first component, all its coefficients or, in a
    /// progressive frame (`SOF2`), the DC coefficient.
    fn jpeg(
        sof: u8,
        precision: u8,
        width: u16,
        height: u16,
        components: u8,
        adobe: bool,
    ) -> Vec<u8> {
        let mut data = vec![0xFF, 0xD8];
        data.extend_from_slice(b"\xFF\xE0\x00\x10JFIF\x00\x01\x02\x00\x00\x01\x00\x01\x00\x00");
        if adobe {
            data.extend_from_slice(b"\xFF\xEE\x00\x0EAdobe\x00\x64\x00\x00\x00\x00\x02");
        }
        data.extend_from_slice(&[0xFF, sof]);
        let mut frame = vec![precision];
        frame.extend_from_slice(&height.to_be_bytes());
        frame.extend_from_slice(&width.to_be_bytes());
        frame.push(components);
        for id in 1..=components {
            frame.extend_from_slice(&[id, 0x11, 0]);
        }
        data.extend_from_slice(&((frame.len() + 2) as u16).to_be_bytes());
        data.extend_from_slice(&frame);
        // A DHT segment after the frame, and the scan.
        data.extend_from_slice(b"\xFF\xC4\x00\x03\x00\xFF\xDA\x00\x08\x01\x01\x00\x00");
        data.extend_from_slice(if sof == 0xC2 {
            b"\x00\x00"
        } else {
            b"\x3F\x00"
        });
        data.extend_from_slice(b"\x12\x34\xFF\x00\xFF\xD9");
        data
    }

    /// The JPEG file that goes into a PDF of the JPEG file `data`.
    fn jpeg_in_pdf(data: &[u8]) -> Vec<u8> {
        let image = Image::from_bytes(data).unwrap_or_else(|err| panic!("{err}"));
        let object = image.object_bytes(1, Compression::Flate).concat();
        let start = object.windows(7).position(|w| w == b"stream\n").unwrap() + 7;
        object[start..object.len() - b"\nendstream".len()].to_vec()
    }

    /// Where the image of the JPEG file `data` ends in it.
    fn end_of_jpeg(data: &[u8]) -> usize {
        read_jpeg(data).unwrap_or_else(|_| panic!("refused")).end
    }

    /// Whether the JPEG file `data` is read up to its end of image, which is its last marker.
    fn read_to_the_end(data: &[u8]) -> bool {
        data.ends_with(END_OF_IMAGE) && end_of_jpeg(data) == data.len() - END_OF_IMAGE.len()
    }

    /// `data` with the byte at `at` replaced by `byte`.
    fn patched(data: &[u8], at: usize, byte: u8) -> Vec<u8> {
        let mut data = data.to_vec();
        data[at] = byte;
        data
    }

    /// The JPEG file `data` with a frame header `length` bytes long: its own, followed by
    /// `extra`.
    fn with_frame_length(data: &[u8], length: u16, extra: &[u8]) -> Vec<u8> {
        let frame = data.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        let end = frame + 2 + usize::from(u16_at(data, frame + 2).unwrap());
        let mut data = data.to_vec();
        data[frame + 2..frame + 4].copy_from_slice(&length.to_be_bytes());
        data.splice(end..end, extra.iter().copied());
        data
    }

    /// The JPEG file `data` with `scan` as its scan header, after the length, in place of
    /// its own.
    fn with_scan(data: &[u8], scan: &[u8]) -> Vec<u8> {
        let sos = data.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
        let end = sos + 2 + usize::from(u16_at(data, sos + 2).unwrap());
        let length = u16::try_from(scan.len() + 2).unwrap().to_be_bytes();
        [&data[..sos + 2], &length, scan, &data[end..]].concat()
    }

    #[test]
    fn accepts_jpeg_headers_at_their_limits() {
        // Four components, each with the largest sampling factors and table number,
        // scanned one at a time.
        let mut data = jpeg(0xC0, 8, 4, 4, 4, false);
        let frame = data.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        for component in 0..4 {
            data[frame + 11 + 3 * component] = 0x44;
            data[frame + 12 + 3 * component] = 3;
        }
        let image = Image::from_bytes(with_scan(&data, &[1, 1, 0, 0, 0x3F, 0])).unwrap();
        assert!(matches!(
            image.inner.encoding,
            Encoding::Jpeg { components: 4, .. }
        ));
        // All four in one scan, with the 10 blocks a minimum coded unit may have:
        // 2 × 2, 2 × 1, 1 × 2 and 1 × 2.
        let mut data = jpeg(0xC0, 8, 4, 4, 4, false);
        for (component, sampling) in [0x22, 0x21, 0x12, 0x12].into_iter().enumerate() {
            data[frame + 11 + 3 * component] = sampling;
        }
        let scan = [4, 1, 0, 2, 0x11, 3, 0x11, 4, 0x11, 0, 0x3F, 0];
        Image::from_bytes(with_scan(&data, &scan)).unwrap();
        // Identifiers the frame repeats, which T.81 does not allow but libjpeg decodes:
        // 1, 1, 2 scanned as 1, 1, 2 or one at a time, and 0, 0, 0 scanned together.
        let good = jpeg(0xC0, 8, 4, 4, 3, false);
        let repeated = patched(&patched(&good, frame + 13, 1), frame + 16, 2);
        let scans: [&[u8]; 3] = [
            &[3, 1, 0, 1, 0x11, 2, 0x11, 0, 0x3F, 0],
            &[1, 1, 0, 0, 0x3F, 0],
            &[1, 2, 0x11, 0, 0x3F, 0],
        ];
        for scan in scans {
            Image::from_bytes(with_scan(&repeated, scan)).unwrap();
        }
        // Scans of a frame 1, 2, 3 that libjpeg takes: 3, 2, out of the frame's order,
        // and 1, 3, which leaves a component out.
        for scan in [
            [2, 3, 0, 2, 0x11, 0, 0x3F, 0],
            [2, 1, 0, 3, 0x11, 0, 0x3F, 0],
        ] {
            Image::from_bytes(with_scan(&good, &scan)).unwrap();
        }
        // Blocks of the components the scan takes, not of those at its positions: 2, 3
        // of a frame 1 (4 × 4), 2, 3 interleaves 2 blocks.
        Image::from_bytes(with_scan(
            &patched(&good, frame + 11, 0x44),
            &[2, 2, 0, 3, 0x11, 0, 0x3F, 0],
        ))
        .unwrap();
        let zeros = patched(
            &patched(&patched(&good, frame + 10, 0), frame + 13, 0),
            frame + 16,
            0,
        );
        Image::from_bytes(with_scan(&zeros, &[3, 0, 0, 0, 0x11, 0, 0x11, 0, 0x3F, 0])).unwrap();
        // The smallest frame header: one component.
        let image = Image::from_bytes(jpeg(0xC1, 8, 1, 1, 1, false)).unwrap();
        assert_eq!((image.width(), image.height()), (1, 1));
    }

    #[test]
    fn reads_the_size_and_components_of_jpeg_files() {
        for sof in [0xC0, 0xC1, 0xC2] {
            for components in [1, 3, 4] {
                for adobe in [false, true] {
                    let image =
                        Image::from_bytes(jpeg(sof, 8, 640, 480, components, adobe)).unwrap();
                    assert_eq!((image.width(), image.height()), (640, 480));
                    assert!(matches!(
                        image.inner.encoding,
                        Encoding::Jpeg { components: c, adobe: a, .. }
                            if c == components && a == adobe
                    ));
                    assert!(!image.needs_pdf_15());
                }
            }
        }
    }

    #[test]
    fn only_adobes_app14_segment_marks_inverted_cmyk() {
        let mut data = jpeg(0xC0, 8, 3, 2, 4, false);
        // An APP14 segment of another application, before the frame header.
        let frame = data.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        data.splice(
            frame..frame,
            *b"\xFF\xEE\x00\x0EOther\x00\x64\x00\x00\x00\x00\x02",
        );
        let image = Image::from_bytes(data).unwrap();
        assert!(matches!(
            image.inner.encoding,
            Encoding::Jpeg {
                components: 4,
                adobe: false,
                ..
            }
        ));
        let object =
            String::from_utf8_lossy(&image.object_bytes(1, Compression::Flate)[0]).into_owned();
        assert!(!object.contains("/Decode"), "{object}");
    }

    #[test]
    fn a_decoded_image_takes_little_memory_until_it_is_written() {
        // Two pictures of one colour, one half transparent and one opaque: 4 and 3 MB of
        // samples. The same interlaced, which is written without filters.
        for (alpha, masks) in [(128, 1), (255, 0)] {
            for interlaced in [false, true] {
                let mut png = Png::new(1000, 1000, 6, 8);
                png.pixels.fill(vec![200, 10, 10, alpha]);
                png.interlaced = interlaced;
                let image = Image::from_bytes(png.encode()).unwrap();
                let (samples, _, mask) = decoded(&image);
                assert_eq!(samples.len(), 3_000_000);
                assert_eq!(mask.map_or(0, |mask| mask.len()), masks * 1_000_000);
                let Encoding::Decoded { samples, alpha, .. } = &image.inner.encoding else {
                    panic!("not decoded: {image:?}");
                };
                for plane in [Some(samples), alpha.as_ref()].into_iter().flatten() {
                    assert!(plane.data.room() < 10_000, "{}", plane.data.room());
                }
            }
        }
    }

    #[test]
    fn an_image_whose_filters_make_noise_is_as_small_in_the_pdf_as_in_its_file() {
        // The same byte everywhere, and a filter that makes noise of it (#842).
        let (width, height) = (600, 600);
        for (color_type, bits, channels) in [(6, 8, 4), (4, 8, 2), (6, 16, 4), (4, 16, 2)] {
            let row = [vec![3], vec![50; width * channels * bits / 8]].concat();
            let header = [
                &(width as u32).to_be_bytes()[..],
                &(height as u32).to_be_bytes(),
                &[bits as u8, color_type, 0, 0, 0],
            ]
            .concat();
            let mut file = PNG_SIGNATURE.to_vec();
            Png::chunk(&mut file, b"IHDR", &header);
            let data = compress_to_vec_zlib(&row.repeat(height), 6);
            Png::chunk(&mut file, b"IDAT", &data);
            Png::chunk(&mut file, b"IEND", b"");
            let size = file.len();
            let image = Image::from_bytes(file).unwrap();
            let objects = image.object_bytes(1, Compression::Flate);
            assert_eq!(objects.len(), 2);
            for object in &objects {
                assert!(object.len() < size + 400, "{} of {size}", object.len());
            }
            let object = String::from_utf8_lossy(&objects[0]);
            let parameters = format!(
                "/DecodeParms << /Predictor 15 /Colors {} /Columns {width} >>",
                channels - 1
            );
            assert!(object.contains(&parameters), "{object}");
            // Without compression there is no predictor either, and the noise is written.
            let objects = image.object_bytes(1, Compression::None);
            let (samples, _, alpha) = decoded(&image);
            for (object, samples) in objects.iter().zip([samples, alpha.unwrap()]) {
                let dictionary = String::from_utf8_lossy(object);
                let dictionary = dictionary.split_once("stream").unwrap().0;
                assert!(!dictionary.contains("Predictor"), "{dictionary}");
                assert!(!dictionary.contains("Filter"), "{dictionary}");
                assert!(object.ends_with(&[&samples[..], b"\nendstream"].concat()));
                assert!(compress_to_vec_zlib(&samples, 6).len() > samples.len() / 4);
            }
        }
    }

    /// A square, interlaced RGBA file of `size` pixels a side whose rows all have the same
    /// byte everywhere and the filter that makes noise of it, and the length of its data.
    fn noise_once_decoded(size: u32) -> (Vec<u8>, usize) {
        let mut png = Png::new(1, 1, 6, 8);
        (png.width, png.height, png.interlaced) = (size, size, true);
        let header = Header {
            width: size,
            height: size,
            bits: 8,
            color_type: 6,
            interlaced: true,
        };
        let mut rows = Vec::new();
        for pass in header.passes() {
            for _ in 0..pass.height {
                rows.push(3);
                rows.resize(rows.len() + 4 * pass.width as usize, 50);
            }
        }
        let data = compress_to_vec_zlib(&rows, 6);
        (png.encode_with(&data), data.len())
    }

    #[test]
    fn the_decoded_images_of_a_document_share_an_allowance() {
        let (file, length) = noise_once_decoded(256);
        assert!(file.len() < 4000, "{}", file.len());
        let read = |allowance: &mut ImageAllowance| {
            Image::from_bytes_within(file.clone(), allowance).map(|image| {
                let Encoding::Decoded { samples, alpha, .. } = &image.inner.encoding else {
                    panic!("not decoded: {image:?}");
                };
                samples.data.room() + alpha.as_ref().unwrap().data.room()
            })
        };
        let mut allowance = ImageAllowance::default();
        let room = read(&mut allowance).unwrap();
        assert!(room > 100_000, "{room}");
        // What it takes over four times its data is gone from the allowance.
        let taken = ImageAllowance::DEFAULT - allowance.left;
        assert_eq!(taken, room - 4 * length);
        // Again and again, to the byte.
        allowance.left = 2 * taken;
        assert_eq!(read(&mut allowance).unwrap(), room);
        assert_eq!(allowance.left, taken);
        assert_eq!(read(&mut allowance).unwrap(), room);
        assert_eq!(allowance.left, 0);
        // A byte less is not enough, and the image that needs it uses up what is left.
        allowance.left = taken - 1;
        let err = read(&mut allowance).unwrap_err();
        assert!(
            matches!(err, Error::DecodedImagesTooLarge { path: None }),
            "{err}"
        );
        assert_eq!(
            err.to_string(),
            "image data is too large: the document's images hold far more than the size of \
             their files lets expect"
        );
        assert_eq!(allowance.left, 0);
        // Files whose pixels compress as they did are read all the same.
        for (color_type, interlaced) in [(6, true), (6, false), (2, true), (0, false)] {
            let mut png = Png::new(60, 60, color_type, 8);
            let pixel = png.pixels[7].clone();
            png.pixels.fill(pixel);
            png.interlaced = interlaced;
            Image::from_bytes_within(png.encode(), &mut allowance).unwrap();
            assert_eq!(allowance.left, 0);
        }
    }

    /// An RGBA file of `rows` rows of 24377 pixels, and the length of its data. Each row is
    /// the same 32503 bytes of noise three times, and so are all rows: the file is small. The
    /// colours without the alpha repeat every 97508 bytes only, out of Flate's reach.
    fn colours_out_of_reach(rows: u32) -> (Vec<u8>, usize) {
        let mut png = Png::new(1, 1, 6, 8);
        (png.width, png.height) = (24377, rows);
        let mut state = 5_u32;
        let noise: Vec<u8> = (0..32503)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            })
            .collect();
        let row = [&[0][..], &noise.repeat(3)[..97508]].concat();
        let data = compress_to_vec_zlib(&row.repeat(rows as usize), 6);
        (png.encode_with(&data), data.len())
    }

    #[test]
    fn colours_that_repeat_out_of_reach_count_against_the_allowance() {
        let (file, length) = colours_out_of_reach(12);
        assert!(length < 45_000, "{length}");
        let mut allowance = ImageAllowance::default();
        let image = Image::from_bytes_within(file.clone(), &mut allowance).unwrap();
        let Encoding::Decoded { samples, alpha, .. } = &image.inner.encoding else {
            panic!("not decoded: {image:?}");
        };
        let room = samples.data.room() + alpha.as_ref().unwrap().data.room();
        assert!(room > 800_000, "{room}");
        let taken = ImageAllowance::DEFAULT - allowance.left;
        assert_eq!(taken, room - 4 * length);
        allowance.left = taken - 1;
        assert!(matches!(
            Image::from_bytes_within(file, &mut allowance),
            Err(Error::DecodedImagesTooLarge { path: None })
        ));
    }

    #[test]
    fn an_image_has_room_for_some_noise_unless_an_allowance_says_otherwise() {
        // 14 MB and 36 MB of colours, in files of less than a tenth.
        assert!(Image::from_bytes(colours_out_of_reach(200).0).is_ok());
        assert!(matches!(
            Image::from_bytes(colours_out_of_reach(500).0),
            Err(Error::DecodedImagesTooLarge { path: None })
        ));
    }

    #[test]
    fn a_document_has_the_pixels_of_dozens_of_large_drawings_and_no_more_than_2_to_the_30() {
        // 28 pages of 5100 by 6600 pixels in black and white, scanned at 600 dpi: 300 KB each.
        let mut allowance = ImageAllowance::default();
        for _ in 0..28 {
            allowance.work(5100 * 6600, 300_000).unwrap();
        }
        // 60 plots of 8 by 6 inches at 600 dpi, of 120 KB each.
        let mut allowance = ImageAllowance::default();
        for _ in 0..60 {
            allowance.work(4800 * 3600, 120_000).unwrap();
        }
        // Pictures of one colour, whose files are as good as empty.
        let mut allowance = ImageAllowance::default();
        for _ in 0..16 {
            allowance.work(8192 * 8192, 0).unwrap();
        }
        let refused = allowance.work(1, 0).unwrap_err();
        assert!(matches!(refused, Problem::AllowanceUsedUp), "{refused:?}");
        allowance.work(64, 1).unwrap();
    }

    #[test]
    fn a_pixel_counts_by_how_long_it_takes() {
        // Interlaced pictures but grey ones take about twice as long, and so do 16 bits.
        for (color_type, bits, interlaced, times) in [
            (0, 1, false, 1),
            (0, 1, true, 1),
            (0, 8, true, 1),
            (0, 16, false, 2),
            (0, 16, true, 2),
            (2, 8, false, 1),
            (2, 8, true, 2),
            (2, 16, false, 2),
            (2, 16, true, 4),
            (3, 1, false, 1),
            (3, 8, true, 2),
            (4, 8, true, 2),
            (4, 16, true, 4),
            (6, 8, false, 1),
            (6, 8, true, 2),
            (6, 16, false, 2),
            (6, 16, true, 4),
        ] {
            let header = Header {
                width: 5,
                height: 3,
                bits,
                color_type,
                interlaced,
            };
            assert_eq!(header.work(), 15 * times, "{header:?}");
        }
        // It is this that the allowance counts, but for 64 for each byte of the file's data:
        // 40 000 pixels of 16 bits, interlaced.
        let mut png = Png::new(200, 200, 6, 16);
        png.pixels.fill(vec![7; 4]);
        (png.interlaced, png.filter) = (true, 0);
        let file = png.encode();
        let mut allowance = ImageAllowance::default();
        Image::from_bytes_within(file.clone(), &mut allowance).unwrap();
        let free = 160_000 - (ImageAllowance::PIXELS - allowance.pixels);
        assert!(free % 64 == 0 && free / 64 < file.len() as u64, "{free}");
    }

    #[test]
    fn the_pixels_taken_apart_count_against_the_allowance() {
        // 90000 pixels of one colour, in files of a few hundred bytes.
        let image = |color_type: u8, interlaced: bool, transparency: Option<Vec<u8>>| {
            let mut png = Png::new(300, 300, color_type, 8);
            let pixel = png.pixels[7].clone();
            png.pixels.fill(pixel);
            (png.interlaced, png.transparency, png.filter) = (interlaced, transparency, 0);
            png.encode()
        };
        let mut allowance = ImageAllowance::default();
        // An alpha channel, interlacing, whose pixels count twice, and an alpha for each index
        // or a transparent colour.
        for (file, pixels) in [
            (image(6, false, None), 90_000),
            (image(2, true, None), 180_000),
            (image(3, false, Some(vec![128])), 90_000),
            (image(0, false, Some(vec![1, 1])), 90_000),
        ] {
            allowance.pixels = ImageAllowance::PIXELS;
            Image::from_bytes_within(file.clone(), &mut allowance).unwrap();
            let taken = ImageAllowance::PIXELS - allowance.pixels;
            // All but 64 for each byte of the file's data.
            let free = pixels - taken;
            assert!(free % 64 == 0 && free / 64 < file.len() as u64, "{free}");
            assert!(taken > 10_000, "{taken}");
            allowance.pixels = 2 * taken - 1;
            Image::from_bytes_within(file.clone(), &mut allowance).unwrap();
            assert_eq!(allowance.pixels, taken - 1);
            assert!(matches!(
                Image::from_bytes_within(file, &mut allowance),
                Err(Error::DecodedImagesTooLarge { path: None })
            ));
            // It was refused unread, so what is left is there for others.
            assert_eq!(allowance.pixels, taken - 1);
        }
        // Pixels that are passed through take nothing.
        allowance.pixels = 0;
        Image::from_bytes_within(image(2, false, None), &mut allowance).unwrap();
        Image::from_bytes_within(image(3, false, Some(vec![0])), &mut allowance).unwrap();
        // The file is named where there is one.
        let err = Problem::AllowanceUsedUp.error(Some("a.png".into()));
        assert_eq!(
            err.to_string(),
            "image a.png is too large: the document's images hold far more than the size of \
             their files lets expect"
        );
    }

    /// The zlib stream `stream` with `fours` times four empty blocks before those it has: ten
    /// bits each, 0, 1 and 0 for one of fixed codes that is not the last, and the code of its
    /// end, seven zeros (RFC 1951, 3.2.3 and 3.2.6).
    fn padded(stream: &[u8], fours: usize) -> Vec<u8> {
        let (header, blocks) = stream.split_at(2);
        let empty = [0b10, 0b10_00, 0b10_0000, 0b1000_0000, 0].repeat(fours);
        [header, &empty, blocks].concat()
    }

    #[test]
    fn a_png_file_of_far_more_blocks_than_its_length_lets_expect_is_refused() {
        // #931: a picture of 10 by 10 pixels whose data takes a second for each half megabyte.
        let png = Png::new(10, 10, 2, 8);
        let stream = compress_to_vec_zlib(&png.rows(), 6);
        let file = |fours: usize| png.encode_with(&padded(&stream, fours));
        assert!(Image::from_bytes(file(10_000)).is_ok());
        assert!(matches!(
            Image::from_bytes(file(100_000)),
            Err(Error::DecodedImagesTooLarge { path: None })
        ));
        // Counted exactly: what is over one for 64 bytes is taken off what is left.
        let over = 4 * 1000 - padded(&stream, 1000).len() / 64;
        for (blocks, left) in [(over + 7, Some(7)), (over, Some(0)), (over - 1, None)] {
            let mut allowance = ImageAllowance {
                blocks,
                ..ImageAllowance::default()
            };
            let image = Image::from_bytes_within(file(1000), &mut allowance);
            assert_eq!(
                (image.is_ok(), allowance.blocks),
                (left.is_some(), left.unwrap_or(0))
            );
            // A file as programs write them needs nothing of it.
            assert!(Image::from_bytes_within(file(0), &mut allowance).is_ok());
            assert_eq!(allowance.blocks, left.unwrap_or(0));
        }
        // A damaged file has taken the time too.
        let mut damaged = padded(&stream, 1000);
        damaged.truncate(5000);
        let mut allowance = ImageAllowance::default();
        let error = Image::from_bytes_within(png.encode_with(&damaged), &mut allowance);
        assert!(matches!(error, Err(Error::MalformedImage { .. })));
        assert!(allowance.blocks < ImageAllowance::BLOCKS - 3000);
    }

    #[test]
    fn a_png_file_may_end_a_block_after_each_row() {
        // As encoders write that send each row as soon as they have it: 30,000 rows, each in a
        // block of its own with an empty one after it (RFC 1951, 3.2.4).
        let png = Png::new(3, 30_000, 0, 8);
        let mut stream = vec![0x78, 0x01];
        for row in png.rows().chunks(4) {
            stream.extend([0, 4, 0, 0xFB, 0xFF]);
            stream.extend(row);
            stream.extend([0, 0, 0, 0xFF, 0xFF]);
        }
        stream.extend([1, 0, 0, 0xFF, 0xFF]);
        let zlib = compress_to_vec_zlib(&png.rows(), 1);
        stream.extend(&zlib[zlib.len() - 4..]);
        let [one, other] = [&stream, &zlib].map(|z| Image::from_bytes(png.encode_with(z)));
        let pixels = |image: Result<Image>| {
            let image = image.unwrap();
            let Encoding::Png { data, .. } = &image.inner.encoding else {
                panic!("{image:?}");
            };
            decompress_to_vec_zlib(&image.inner.png_data(data)).unwrap()
        };
        assert!(pixels(one) == pixels(other));
    }

    #[test]
    fn the_alpha_of_a_palette_counts_against_the_allowance() {
        // Indices that a filter makes noise of, each with an alpha of its own.
        let mut png = Png::new(1, 1, 3, 8);
        (png.width, png.height) = (300, 300);
        png.palette = Some(vec![9; 768]);
        png.transparency = Some((0..=255).rev().collect());
        let row = [vec![3], vec![50; 300]].concat();
        let file = png.encode_with(&compress_to_vec_zlib(&row.repeat(300), 6));
        let mut allowance = ImageAllowance::default();
        let image = Image::from_bytes_within(file.clone(), &mut allowance).unwrap();
        assert!(matches!(
            &image.inner.encoding,
            Encoding::Png { alpha: Some(alpha), .. } if alpha.data.room() > 40_000
        ));
        let taken = ImageAllowance::DEFAULT - allowance.left;
        assert!(taken > 30_000, "{taken}");
        allowance.left = taken - 1;
        assert!(matches!(
            Image::from_bytes_within(file, &mut allowance),
            Err(Error::DecodedImagesTooLarge { path: None })
        ));
    }

    #[test]
    fn decoded_images_and_their_soft_masks_follow_the_compression() {
        // A decoded image that compresses: one colour, half transparent.
        let mut png = Png::new(16, 16, 6, 8);
        for pixel in &mut png.pixels {
            *pixel = vec![200, 10, 10, 128];
        }
        let image = Image::from_bytes(png.encode()).unwrap();
        let mut doc = crate::Document::new();
        doc.add_page(crate::PageSize::A4)
            .unwrap()
            .draw_image(
                &image,
                crate::Pt(0.0),
                crate::Pt(0.0),
                crate::Pt(10.0),
                crate::Pt(10.0),
            )
            .unwrap();
        let flate = "/Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors ";
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert_eq!(pdf.matches(flate).count(), 2, "{pdf}");
        doc.set_compression(Compression::None);
        let pdf = String::from_utf8_lossy(&doc.to_bytes().unwrap()).into_owned();
        assert_eq!(pdf.matches(flate).count(), 0);
        assert_eq!(pdf.matches("/Subtype /Image").count(), 2);
    }

    /// The PDF of a page with `image`, uncompressed but for the image's data.
    fn pdf_with(images: &[&Image]) -> Vec<u8> {
        document_with(images).to_bytes().unwrap()
    }

    /// A document of one page that draws `images`.
    fn document_with(images: &[&Image]) -> crate::Document {
        let mut doc = crate::Document::new();
        let page = doc.add_page(crate::PageSize::A4).unwrap();
        let at = crate::Pt(10.0);
        for image in images {
            page.draw_image(image, at, at, at, at).unwrap();
        }
        doc
    }

    fn from_pixels(pixels: Pixels) -> Result<Image> {
        Image::from_pixels(pixels, &mut ImageAllowance::default())
    }

    #[test]
    fn an_image_made_of_pixels_goes_into_the_pdf_as_a_png_file_of_them_does() {
        // An interlaced PNG file is decoded, and tests/pdf-output/test_images.py checks what
        // poppler draws of one.
        for color_type in [0, 2, 4, 6] {
            let mut png = Png::new(7, 5, color_type, 8);
            png.interlaced = true;
            let (channels, alpha) = match color_type {
                0 => (1, false),
                2 => (3, false),
                4 => (1, true),
                _ => (3, true),
            };
            let samples = |range: Range<usize>| -> Vec<u8> {
                let pixels = png.pixels.iter();
                let samples = pixels.flat_map(|pixel| pixel[range.clone()].iter());
                samples.map(|&sample| sample as u8).collect()
            };
            let colors = samples(0..channels);
            let mut pixels = if channels == 1 {
                Pixels::gray(7, 5, colors)
            } else {
                Pixels::rgb(7, 5, colors)
            };
            if alpha {
                pixels = pixels.with_alpha(samples(channels..channels + 1));
            }
            let image = from_pixels(pixels).unwrap();
            assert_eq!((image.width(), image.height()), (7, 5));
            let file = Image::from_bytes(png.encode()).unwrap();
            assert_eq!(decoded(&image), decoded(&file), "{color_type}");
            assert_eq!(decoded(&image).2.is_some(), alpha);
            assert!(pdf_with(&[&image]) == pdf_with(&[&file]), "{color_type}");
        }
        // An alpha that leaves every pixel opaque needs no soft mask.
        let opaque = Pixels::gray(2, 1, vec![1, 2]).with_alpha(vec![255, 255]);
        assert_eq!(decoded(&from_pixels(opaque).unwrap()).2, None);
    }

    #[test]
    fn images_made_of_pixels_are_equal_when_those_are() {
        let image = |pixels: Pixels| from_pixels(pixels).unwrap();
        let gray = image(Pixels::gray(3, 2, vec![1, 2, 3, 4, 5, 6]));
        assert_eq!(gray, image(Pixels::gray(3, 2, vec![1, 2, 3, 4, 5, 6])));
        for other in [
            Pixels::gray(2, 3, vec![1, 2, 3, 4, 5, 6]),
            Pixels::gray(3, 2, vec![1, 2, 3, 4, 5, 7]),
            Pixels::rgb(2, 1, vec![1, 2, 3, 4, 5, 6]),
            Pixels::gray(3, 2, vec![1, 2, 3, 4, 5, 6]).with_alpha(vec![0; 6]),
        ] {
            let different = image(other.clone());
            assert_ne!(gray, different, "{other:?}");
            assert_ne!(digest(&gray), digest(&different), "{other:?}");
        }
        let file = Image::from_bytes(Png::new(3, 2, 0, 8).encode()).unwrap();
        assert_ne!(gray, file);
        // A document embeds an image once, made again or not.
        let again = image(Pixels::gray(3, 2, vec![1, 2, 3, 4, 5, 6]));
        assert_eq!(digest(&gray), digest(&again));
        let other = image(Pixels::gray(3, 2, vec![0; 6]));
        let pdf = pdf_with(&[&gray, &again, &other, &gray]);
        let pdf = String::from_utf8_lossy(&pdf);
        assert_eq!(pdf.matches("/Subtype /Image").count(), 2);
    }

    #[test]
    fn refuses_pixels_that_make_no_image() {
        let error = |pixels: Pixels| from_pixels(pixels).unwrap_err().to_string();
        for (pixels, reason) in [
            (Pixels::gray(0, 5, vec![]), "it is 0 × 5 pixels large"),
            (Pixels::rgb(5, 0, vec![]), "it is 5 × 0 pixels large"),
            (
                Pixels::rgb(2, 1, vec![0; 5]),
                "it has 5 samples instead of 6 for 2 × 1 pixels",
            ),
            (
                Pixels::gray(2, 1, vec![0; 3]),
                "it has 3 samples instead of 2 for 2 × 1 pixels",
            ),
            (
                Pixels::rgb(2, 1, vec![0; 6]).with_alpha(vec![0]),
                "it has 1 alphas instead of 2 for 2 × 1 pixels",
            ),
        ] {
            assert_eq!(error(pixels), format!("image data is damaged: {reason}"));
        }
        // The limit counts the alphas too, and is checked before the samples are looked at.
        let most = |pixels: Pixels| matches!(from_pixels(pixels), Err(Error::ImageTooLarge { .. }));
        assert!(!most(Pixels::gray(1 << 14, 1 << 14, vec![])));
        assert!(most(Pixels::gray(1 << 14, (1 << 14) + 1, vec![])));
        assert!(!most(
            Pixels::gray(1 << 14, 1 << 13, vec![]).with_alpha(vec![])
        ));
        assert!(most(Pixels::rgb(1 << 14, 1 << 13, vec![])));
        assert!(!most(
            Pixels::rgb(1 << 13, 1 << 13, vec![]).with_alpha(vec![])
        ));
        assert!(most(
            Pixels::rgb(1 << 13, (1 << 13) + 1, vec![]).with_alpha(vec![])
        ));
        assert!(most(Pixels::rgb(u32::MAX, u32::MAX, vec![])));
        // 2^64 bytes, which a 64-bit number would wrap to none.
        assert!(most(
            Pixels::rgb(1 << 31, 1 << 31, vec![]).with_alpha(vec![])
        ));
    }

    #[test]
    fn pixels_count_against_the_allowance_by_the_data_they_were_read_from() {
        // Noise does not compress: 3,000 samples and 1,000 alphas take 4,000 bytes.
        let mut seed = 1_u32;
        let mut noise = |count: usize| -> Vec<u8> {
            let mut next = || {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 16) as u8
            };
            (0..count).map(|_| next()).collect()
        };
        let pixels = Pixels::rgb(100, 10, noise(3000)).with_alpha(noise(1000));
        let within = |pixels: &Pixels, bytes: usize| {
            let result = Image::from_pixels(pixels.clone(), &mut ImageAllowance::new(bytes));
            match result {
                Ok(_) => true,
                Err(Error::DecodedImagesTooLarge { .. }) => false,
                Err(error) => panic!("{error}"),
            }
        };
        // Read from as many bytes, they take nothing of it; from 500, what is over 2,000.
        assert!(within(&pixels, 0));
        let packed = pixels.with_source_len(500);
        assert!(within(&packed, 2100));
        assert!(!within(&packed, 1900));
        // So do the pixels a run length stands for: 2^20 of one colour from 64 bytes.
        let mut allowance = ImageAllowance::default();
        let plain = Pixels::gray(1 << 10, 1 << 10, vec![7; 1 << 20]).with_source_len(64);
        Image::from_pixels(plain, &mut allowance).unwrap();
        let left = ImageAllowance::PIXELS - ((1 << 20) - 64 * ImageAllowance::PIXELS_PER_BYTE);
        assert_eq!(allowance.pixels, left);
    }

    #[test]
    fn writes_jpeg_files_as_they_are() {
        let objects = |components, adobe| {
            let data = jpeg(0xC0, 8, 3, 2, components, adobe);
            let image = Image::from_bytes(data.clone()).unwrap();
            let object = image.object_bytes(7, Compression::Flate).concat();
            let head =
                String::from_utf8_lossy(&object[..object.len() - data.len() - 10]).into_owned();
            assert!(object.ends_with(&[&data[..], b"\nendstream"].concat()));
            head
        };
        assert_eq!(
            objects(3, false),
            format!(
                "<< /Length {} /Filter /DCTDecode /Type /XObject /Subtype /Image /Width 3 \
                 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 >>\nstream\n",
                jpeg(0xC0, 8, 3, 2, 3, false).len()
            )
        );
        assert!(objects(1, true).contains("/ColorSpace /DeviceGray /BitsPerComponent 8 >>"));
        assert!(objects(3, true).contains("/ColorSpace /DeviceRGB /BitsPerComponent 8 >>"));
        assert!(objects(4, false).contains("/ColorSpace /DeviceCMYK /BitsPerComponent 8 >>"));
        // Adobe's CMYK is inverted.
        assert!(
            objects(4, true)
                .contains("/DeviceCMYK /BitsPerComponent 8 /Decode [1 0 1 0 1 0 1 0] >>")
        );
    }

    #[test]
    fn refuses_jpeg_files_pdf_cannot_take_or_that_are_damaged() {
        let unsupported = [
            (
                jpeg(0xC3, 8, 4, 4, 1, false),
                "lossless, hierarchical and arithmetic-coded JPEG cannot go into a PDF",
            ),
            (jpeg(0xC5, 8, 4, 4, 1, false), "lossless, hierarchical"),
            (jpeg(0xC9, 8, 4, 4, 1, false), "arithmetic-coded"),
            (jpeg(0xCF, 8, 4, 4, 1, false), "arithmetic-coded"),
            (
                jpeg(0xC0, 12, 4, 4, 1, false),
                "12-bit JPEG cannot go into a PDF, only 8-bit",
            ),
            (
                jpeg(0xC0, 8, 4, 0, 1, false),
                "the JPEG file gives its height after its first scan",
            ),
            (
                jpeg(0xC0, 8, 4, 4, 2, false),
                "a JPEG file with 2 components cannot go into a PDF",
            ),
        ];
        for (data, message) in unsupported {
            let err = error(data);
            assert!(
                err.starts_with("image data cannot be used: ") && err.contains(message),
                "{err}"
            );
        }
        let good = jpeg(0xC0, 8, 4, 4, 3, false);
        let frame = good.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        let sos = good.windows(2).position(|w| w == [0xFF, 0xDA]).unwrap();
        let damaged = [
            (
                jpeg(0xC0, 8, 0, 4, 1, false),
                "the JPEG frame header gives a width of 0",
            ),
            (
                b"\xFF\xD8\xFF\xDA".to_vec(),
                "the JPEG file has no frame header",
            ),
            (b"\xFF\xD8\xFF\xD9".to_vec(), "the JPEG file has no scan"),
            (
                b"\xFF\xD8\x00".to_vec(),
                "the JPEG file ends before its first scan",
            ),
            (
                b"\xFF\xD8\xFF\xFF".to_vec(),
                "the JPEG file ends before its first scan",
            ),
            (
                good[..frame + 3].to_vec(),
                &format!(
                    "the JPEG file ends in the length of its FFC0 segment at byte {}",
                    frame + 2
                ),
            ),
            (
                good[..frame + 8].to_vec(),
                &format!("the JPEG segment at byte {} is truncated", frame + 2),
            ),
            (
                [&good[..frame + 2], b"\x00\x05\x08\x00\x04"].concat(),
                "the JPEG frame header is truncated",
            ),
            // A frame header of 8 bytes that declares 3 components but describes none,
            // and one with a byte too many (B.2.2: Lf = 8 + 3 × Nf).
            (
                [
                    &good[..frame + 2],
                    b"\x00\x08\x08\x00\x04\x00\x04\x03",
                    &good[sos..],
                ]
                .concat(),
                "the JPEG frame header is 8 bytes long, not 17 for 3 components",
            ),
            (
                with_frame_length(&good, 18, b"\x00"),
                "the JPEG frame header is 18 bytes long, not 17 for 3 components",
            ),
            (
                patched(&good, frame + 14, 0x01),
                "the JPEG frame header gives component 2 the sampling factors 0 and 1, not 1 to 4",
            ),
            (
                patched(&good, frame + 14, 0x15),
                "the JPEG frame header gives component 2 the sampling factors 1 and 5, not 1 to 4",
            ),
            (
                patched(&good, frame + 14, 0x51),
                "the JPEG frame header gives component 2 the sampling factors 5 and 1, not 1 to 4",
            ),
            (
                patched(&good, frame + 14, 0x10),
                "the JPEG frame header gives component 2 the sampling factors 1 and 0, not 1 to 4",
            ),
            (
                patched(&good, frame + 15, 4),
                "the JPEG frame header gives component 2 quantization table 4, not 0 to 3",
            ),
            (
                jpeg(0xC0, 8, 4, 4, 0, false),
                "the JPEG frame header gives 0 components",
            ),
            // A scan marker with no header after it, or a header cut short by the end of
            // the file.
            (
                good[..sos + 2].to_vec(),
                &format!(
                    "the JPEG file ends in the length of its FFDA segment at byte {}",
                    sos + 2
                ),
            ),
            (
                good[..sos + 7].to_vec(),
                &format!("the JPEG segment at byte {} is truncated", sos + 2),
            ),
            // B.2.3: Ls = 6 + 2 × Ns, and a scan has 1 to 4 components.
            (
                patched(&good, sos + 4, 2),
                "the JPEG scan header is 8 bytes long, not 10 for 2 components",
            ),
            (
                patched(&good, sos + 4, 0),
                "the JPEG scan header gives 0 components, not 1 to 4",
            ),
            (
                with_scan(&good, &[5, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 0, 0x3F, 0]),
                "the JPEG scan header gives 5 components, not 1 to 4",
            ),
            (
                with_scan(&good, &[]),
                "the JPEG scan header gives 0 components, not 1 to 4",
            ),
            // A scan of components the frame does not have, or of one twice.
            (
                with_scan(&good, &[1, 9, 0, 0, 0x3F, 0]),
                "the JPEG scan header names component 9, which the frame header does not have",
            ),
            (
                with_scan(
                    &jpeg(0xC0, 8, 4, 4, 1, false),
                    &[2, 1, 0, 2, 0x11, 0, 0x3F, 0],
                ),
                "the JPEG scan header names component 2, which the frame header does not have",
            ),
            (
                with_scan(&good, &[2, 1, 0, 1, 0x11, 0, 0x3F, 0]),
                "the JPEG scan header names component 1 more often than the frame header has it",
            ),
            // Components out of an order libjpeg takes: the scan's component k is the
            // frame's first one at position k or later with its identifier, so 1, 3, 2
            // and 3, 2, 1 fail at their last component.
            (
                with_scan(&good, &[3, 1, 0, 3, 0x11, 2, 0x11, 0, 0x3F, 0]),
                "the JPEG scan header names component 2 out of the frame header's order",
            ),
            (
                with_scan(&good, &[3, 3, 0, 2, 0x11, 1, 0x11, 0, 0x3F, 0]),
                "the JPEG scan header names component 1 out of the frame header's order",
            ),
            (
                with_scan(&good, &[2, 2, 0, 2, 0x11, 0, 0x3F, 0]),
                "the JPEG scan header names component 2 more often than the frame header has it",
            ),
            // With repeated identifiers, the component at position k or later is the one
            // taken: 2, 2 of a frame 1, 2, 2 takes the first 2 twice, and 1, 1 of a frame
            // 1, 1, 3 counts the blocks of the second 1, 4 × 4 (libjpeg: "Invalid
            // component ID 2 in SOS" and "Sampling factors too large for interleaved
            // scan").
            (
                with_scan(
                    &patched(&good, frame + 16, 2),
                    &[2, 2, 0, 2, 0x11, 0, 0x3F, 0],
                ),
                "the JPEG scan header names component 2 out of the frame header's order",
            ),
            (
                with_scan(
                    &patched(&patched(&good, frame + 13, 1), frame + 14, 0x44),
                    &[2, 1, 0, 1, 0x11, 0, 0x3F, 0],
                ),
                "the JPEG scan interleaves 17 blocks in each minimum coded unit, not at most 10",
            ),
            // A component taken before, not only the last one: 3, 2, 3 of a frame 1, 2, 3, 3
            // takes the first 3 twice (libjpeg: "Invalid component ID 3 in SOS").
            (
                with_scan(
                    &patched(&jpeg(0xC0, 8, 4, 4, 4, false), frame + 19, 3),
                    &[3, 3, 0, 2, 0x11, 3, 0x11, 0, 0x3F, 0],
                ),
                "the JPEG scan header names component 3 out of the frame header's order",
            ),
            // A frame whose three components are all 1, scanned as 1, 2, 3.
            (
                with_scan(
                    &patched(&patched(&good, frame + 13, 1), frame + 16, 1),
                    &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 0x3F, 0],
                ),
                "the JPEG scan header names component 2, which the frame header does not have",
            ),
            // A second frame header (B.2.1), of the same kind or another.
            (
                [&good[..frame], &good[frame..frame + 19], &good[frame..]].concat(),
                &format!(
                    "the JPEG file has a second frame header, at byte {}",
                    frame + 19
                ),
            ),
            (
                [
                    &good[..frame + 19],
                    &patched(&good, frame + 1, 0xC2)[frame..],
                ]
                .concat(),
                &format!(
                    "the JPEG file has a second frame header, at byte {}",
                    frame + 19
                ),
            ),
            // Over 10 blocks in scans of two and three components: 4 × 3 + 1 and
            // 3 × 3 + 1 + 1.
            (
                with_scan(
                    &patched(&good, frame + 11, 0x43),
                    &[2, 1, 0, 2, 0x11, 0, 0x3F, 0],
                ),
                "the JPEG scan interleaves 13 blocks in each minimum coded unit, not at most 10",
            ),
            (
                with_scan(
                    &patched(&good, frame + 11, 0x33),
                    &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 0x3F, 0],
                ),
                "the JPEG scan interleaves 11 blocks in each minimum coded unit, not at most 10",
            ),
            // 2 × 2 + 2 × 2 + 2 × 1 + 1 × 1 = 11 blocks in one scan.
            (
                with_scan(
                    &patched(
                        &patched(
                            &patched(&jpeg(0xC0, 8, 4, 4, 4, false), frame + 11, 0x22),
                            frame + 14,
                            0x22,
                        ),
                        frame + 17,
                        0x21,
                    ),
                    &[4, 1, 0, 2, 0x11, 3, 0x11, 4, 0x11, 0, 0x3F, 0],
                ),
                "the JPEG scan interleaves 11 blocks in each minimum coded unit, not at most 10",
            ),
            // Two bytes too many after a one-component scan header.
            (
                with_scan(&good, &[1, 1, 0, 0, 0x3F, 0, 0, 0]),
                "the JPEG scan header is 10 bytes long, not 8 for 1 component",
            ),
            (
                with_frame_length(&jpeg(0xC0, 8, 4, 4, 1, false), 12, b"\x01"),
                "the JPEG frame header is 12 bytes long, not 11 for 1 component",
            ),
        ];
        for (data, message) in damaged {
            assert_eq!(error(data), format!("image data is damaged: {message}"));
        }
    }

    #[test]
    fn checks_the_progressive_parameters_of_the_first_scan() {
        // Scans of the first of three components, or of all three, coding coefficients
        // Ss to Se with successive approximation Ah and Al.
        let scan = |all: bool, start: u8, end: u8, high: u8, low: u8| {
            let mut scan = if all {
                vec![3, 1, 0, 2, 0x11, 3, 0x11]
            } else {
                vec![1, 1, 0]
            };
            scan.extend_from_slice(&[start, end, high << 4 | low]);
            scan
        };
        let progressive = jpeg(0xC2, 8, 4, 4, 3, false);
        let accepted = [
            // DC coefficients interleaved, a first scan and refinements, Al at 13.
            scan(true, 0, 0, 0, 0),
            scan(true, 0, 0, 0, 13),
            scan(false, 0, 0, 1, 0),
            scan(true, 0, 0, 14, 13),
            // AC coefficients of one component: all, one, and the last.
            scan(false, 1, 63, 0, 0),
            scan(false, 5, 5, 0, 13),
            scan(false, 63, 63, 2, 1),
        ];
        for scan in accepted {
            Image::from_bytes(with_scan(&progressive, &scan)).unwrap_or_else(|err| {
                panic!("{scan:?}: {err}");
            });
        }
        let refused = [
            (
                scan(false, 0, 5, 0, 0),
                "the progressive JPEG scan header gives Ss 0 and Se 5, not 0 and 0 for the DC \
                 coefficients or 1 <= Ss <= Se <= 63 for AC coefficients",
            ),
            (scan(false, 0, 1, 0, 0), "gives Ss 0 and Se 1, not 0 and 0"),
            (scan(false, 2, 1, 0, 0), "gives Ss 2 and Se 1, not 0 and 0"),
            (
                scan(false, 1, 64, 0, 0),
                "gives Ss 1 and Se 64, not 0 and 0",
            ),
            (
                scan(false, 64, 64, 0, 0),
                "gives Ss 64 and Se 64, not 0 and 0",
            ),
            (
                scan(true, 1, 63, 0, 0),
                "the progressive JPEG scan header names 3 components in a scan of AC \
                 coefficients, not 1",
            ),
            // Two components, the first two of the frame.
            (
                vec![2, 1, 0, 2, 0x11, 1, 63, 0],
                "names 2 components in a scan of AC coefficients, not 1",
            ),
            (
                scan(false, 0, 0, 2, 0),
                "the progressive JPEG scan header gives Ah 2 and Al 0, not Al = Ah - 1 for a \
                 refinement",
            ),
            (
                scan(false, 1, 63, 1, 1),
                "gives Ah 1 and Al 1, not Al = Ah - 1",
            ),
            (
                scan(false, 0, 0, 13, 13),
                "gives Ah 13 and Al 13, not Al = Ah - 1",
            ),
            (
                scan(false, 0, 0, 0, 14),
                "the progressive JPEG scan header gives Al 14, not 0 to 13",
            ),
            (scan(true, 0, 0, 15, 14), "gives Al 14, not 0 to 13"),
            (scan(false, 1, 63, 0, 15), "gives Al 15, not 0 to 13"),
        ];
        for (scan, message) in &refused {
            let err = error(with_scan(&progressive, scan));
            assert!(
                err.starts_with("image data is damaged: ") && err.contains(*message),
                "{scan:?}: {err}"
            );
        }
        // libjpeg decodes the scan of a sequential frame whatever these fields hold.
        for sof in [0xC0, 0xC1] {
            let sequential = jpeg(sof, 8, 4, 4, 3, false);
            for (scan, _) in &refused {
                Image::from_bytes(with_scan(&sequential, scan)).unwrap_or_else(|err| {
                    panic!("{sof:#04X} {scan:?}: {err}");
                });
            }
        }
    }

    /// The JPEG file `data`, made by [`jpeg`], with `more` (segments and scans) before its
    /// end of image.
    fn with_more(data: &[u8], more: &[u8]) -> Vec<u8> {
        let end = data.len() - 2;
        assert_eq!(data[end..], [0xFF, 0xD9]);
        [&data[..end], more, &data[end..]].concat()
    }

    /// A scan with the header `scan`, after its length, and a little coded data: a stuffed
    /// zero, a restart marker and fill bytes, all part of it.
    fn scan_with(scan: &[u8]) -> Vec<u8> {
        let length = u16::try_from(scan.len() + 2).unwrap().to_be_bytes();
        [
            &[0xFF, 0xDA][..],
            &length,
            scan,
            b"\x56\xFF\x00\x78\xFF\xD3\x9A\xFF\xFF",
        ]
        .concat()
    }

    #[test]
    fn checks_the_scans_after_the_first() {
        // After the progressive DC scan of the first of three components, a scan of the AC
        // coefficients of one component, Ss to Se with Ah and Al.
        let progressive = jpeg(0xC2, 8, 4, 4, 3, false);
        let ac = |id: u8, start: u8, end: u8, high: u8, low: u8| {
            scan_with(&[1, id, 0x11, start, end, high << 4 | low])
        };
        let sound = ac(2, 1, 63, 0, 0);
        let bad = ac(2, 1, 64, 0, 0);
        let accepted = [
            sound.clone(),
            [ac(1, 1, 5, 0, 13), ac(1, 6, 63, 0, 0), ac(1, 1, 63, 14, 13)].concat(),
            // Segments and markers between scans: DHT, DQT, DRI, DNL, COM, APP1, TEM, a
            // restart marker and fill.
            [
                &b"\xFF\xC4\x00\x03\x10\xFF\xDB\x00\x03\x01\xFF\xDD\x00\x04\x00\x01"[..],
                &sound,
            ]
            .concat(),
            [
                &b"\xFF\xDC\x00\x04\x00\x04\xFF\xFE\x00\x03x\xFF\xE1\x00\x02"[..],
                &sound,
            ]
            .concat(),
            [&b"\xFF\x01\xFF\xD5\xFF\xFF"[..], &sound].concat(),
            // The body of a segment is skipped: a COM holding a start of image and a frame
            // header.
            [&b"\xFF\xFE\x00\x08\xFF\xD8\xFF\xC0\x00\x02"[..], &sound].concat(),
            // libjpeg reads nothing after the end of image.
            [&sound[..], b"\xFF\xD9", &bad].concat(),
        ];
        for more in accepted {
            Image::from_bytes(with_more(&progressive, &more)).unwrap_or_else(|err| {
                panic!("{more:02X?}: {err}");
            });
        }
        // A file that ends early ends the check: what follows is not read.
        let cut = [&progressive[..progressive.len() - 2], &sound].concat();
        Image::from_bytes(cut.clone()).unwrap();
        Image::from_bytes([&cut[..], &bad[..7]].concat()).unwrap();
        Image::from_bytes([&cut[..], &bad[..3]].concat()).unwrap();

        let refused = [
            (
                bad.clone(),
                "the progressive JPEG scan header gives Ss 1 and Se 64, not 0 and 0 for the DC \
                 coefficients or 1 <= Ss <= Se <= 63 for AC coefficients",
            ),
            (
                [&sound[..], &ac(3, 1, 63, 0, 14)].concat(),
                "the progressive JPEG scan header gives Al 14, not 0 to 13",
            ),
            (
                scan_with(&[3, 1, 0x11, 2, 0x11, 3, 0x11, 1, 63, 0]),
                "names 3 components in a scan of AC coefficients, not 1",
            ),
            (
                ac(4, 1, 63, 0, 0),
                "the JPEG scan header names component 4, which the frame header does not have",
            ),
            (
                scan_with(&[1, 2, 0x11, 1, 63]),
                "the JPEG scan header is 7 bytes long, not 8 for 1 component",
            ),
            // After DHT, COM, a restart marker and fill.
            (
                [
                    &b"\xFF\xC4\x00\x03\x10\xFF\xFE\x00\x03x\xFF\xD0\xFF\xFF"[..],
                    &bad,
                ]
                .concat(),
                "gives Ss 1 and Se 64",
            ),
            // After TEM, and after an APP1 segment holding an end of image.
            ([&b"\xFF\x01"[..], &bad].concat(), "gives Ss 1 and Se 64"),
            // After DQT, DRI and DNL.
            (
                [&b"\xFF\xDB\x00\x03\x01"[..], &bad].concat(),
                "gives Ss 1 and Se 64",
            ),
            (
                [&b"\xFF\xDD\x00\x04\x00\x00"[..], &bad].concat(),
                "gives Ss 1 and Se 64",
            ),
            (
                [&b"\xFF\xDC\x00\x04\x00\x10"[..], &bad].concat(),
                "gives Ss 1 and Se 64",
            ),
            (
                [&b"\xFF\xE1\x00\x04\xFF\xD9"[..], &bad].concat(),
                "gives Ss 1 and Se 64",
            ),
            (
                [
                    &b"\xFF\xC2\x00\x0B\x08\x00\x04\x00\x04\x01\x01\x11\x00"[..],
                    &sound,
                ]
                .concat(),
                "the JPEG file has a second frame header, at byte",
            ),
            (
                b"\xFF\xC0\x00\x0B\x08\x00\x04\x00\x04\x01\x01\x11\x00".to_vec(),
                "the JPEG file has a second frame header, at byte",
            ),
            (
                b"\xFF\xC3\x00\x0B\x08\x00\x04\x00\x04\x01\x01\x11\x00".to_vec(),
                "lossless, hierarchical and arithmetic-coded JPEG cannot go into a PDF",
            ),
            (
                b"\xFF\xD8".to_vec(),
                "the JPEG file has a second start of image, at byte",
            ),
            // A marker libjpeg does not know (#335), before a scan the check would refuse.
            (
                [&b"\xFF\x02\x00\x04ab"[..], &bad].concat(),
                "has marker FF02 at byte",
            ),
        ];
        for (more, message) in refused {
            let err = error(with_more(&progressive, &more));
            assert!(err.contains(message), "{more:02X?}: {err}");
        }

        // Sequential frames: each component in a scan of its own.
        let sequential = jpeg(0xC0, 8, 4, 4, 3, false);
        let scan = |ids: &[u8]| {
            let mut header = vec![u8::try_from(ids.len()).unwrap()];
            for &id in ids {
                header.extend_from_slice(&[id, 0x11]);
            }
            header.extend_from_slice(&[0, 63, 0]);
            scan_with(&header)
        };
        Image::from_bytes(with_more(&sequential, &[scan(&[2]), scan(&[3])].concat())).unwrap();
        Image::from_bytes(with_more(&sequential, &scan(&[2, 3]))).unwrap();
        assert!(
            error(with_more(
                &sequential,
                &[scan(&[2]), scan(&[2, 2])].concat()
            ))
            .contains("names component 2 more often than the frame header has it")
        );

        // A sequential frame whose first scan codes every component, grey or interleaved,
        // has no other scan: what follows is left out, whether or not libjpeg fails on it, and
        // the file goes in up to the end of the scan's coded data, with an end of image. A
        // progressive frame may have more scans.
        let written = |data: Vec<u8>| jpeg_in_pdf(&data);
        let first = b"\xFF\xDA\x00\x08\x01\x01\x00\x00\x3F\x00";
        let at = sequential
            .windows(first.len())
            .position(|w| w == first)
            .unwrap();
        let interleaved = [
            &sequential[..at],
            b"\xFF\xDA\x00\x0C\x03\x01\x00\x02\x00\x03\x00\x00\x3F\x00",
            &sequential[at + first.len()..],
        ]
        .concat();
        for single in [
            jpeg(0xC0, 8, 4, 4, 1, false),
            jpeg(0xC1, 8, 4, 4, 1, false),
            interleaved,
        ] {
            // The helper's coded data ends right before its end of image.
            let end = single.len() - 2;
            for after in [
                scan(&[1]),
                [&b"\xFF\xFE\x00\x03x"[..], &scan(&[1])].concat(),
                scan_with(&[1, 1, 0x11, 0, 63]),
                b"\xFF\xC0\x00\x0B\x08\x00\x04\x00\x04\x01\x01\x11\x00".to_vec(),
                b"\xFF\xC3\x00\x0B\x08\x00\x04\x00\x04\x01\x01\x11\x00".to_vec(),
                b"\xFF\xD8".to_vec(),
                // A marker libjpeg does not know (#335).
                b"\xFF\x02\x00\x04ab".to_vec(),
            ] {
                assert_eq!(written(with_more(&single, &after)), single, "{after:02X?}");
            }
            // A restart marker after the coded data stays, and the fill before the next
            // marker goes; fill before a restart marker or a stuffed zero is coded data.
            assert_eq!(
                written(with_more(
                    &single,
                    &[&b"\xFF\xD3\xFF\xFF"[..], &scan(&[1])].concat()
                )),
                [&single[..end], b"\xFF\xD3\xFF\xD9"].concat()
            );
            let fill = b"\xFF\xFF\xD3\x56\xFF\xFF\x00\x78";
            assert_eq!(
                written(with_more(&single, &[&fill[..], &scan(&[1])].concat())),
                [&single[..end], fill, b"\xFF\xD9"].concat()
            );
            // A segment cut off by the end of the file, and one that libjpeg skips.
            for after in [&b"\xFF\xDA\x00"[..], b"\xFF\xFE\x00\x03x"] {
                let cut = [&single[..end], after].concat();
                assert_eq!(written(cut), single, "{after:02X?}");
                assert_eq!(written(with_more(&single, after)), single, "{after:02X?}");
            }
        }
        // The coded data starts after the first scan header, which may hold marker bytes:
        // a sequential frame takes any Ss, Se, Ah and Al.
        let grey = jpeg(0xC0, 8, 4, 4, 1, false);
        let header = grey.windows(first.len()).position(|w| w == first).unwrap();
        let odd = [
            &grey[..header],
            b"\xFF\xDA\x00\x08\x01\x01\x00\x00\xFF\xD8",
            &grey[header + first.len()..],
        ]
        .concat();
        assert_eq!(written(odd.clone()), odd);
        // A sequential frame whose first scan leaves out a component is refused as before.
        assert!(
            error(with_more(
                &sequential,
                &[scan(&[2]), b"\xFF\xD8".to_vec()].concat()
            ))
            .contains("the JPEG file has a second start of image")
        );
        let progressive_grey = jpeg(0xC2, 8, 4, 4, 1, false);
        let data = with_more(&progressive_grey, &ac(1, 1, 63, 0, 0)[..14]);
        assert_eq!(written(data.clone()), data);
        assert!(
            error(with_more(
                &progressive_grey,
                &scan_with(&[1, 1, 0x11, 1, 64, 0])
            ))
            .contains("gives Ss 1 and Se 64")
        );

        // A file main refused keeps its refusal: the later scans are checked last.
        let twelve_bit = jpeg(0xC2, 12, 4, 4, 3, false);
        assert_eq!(
            error(with_more(&twelve_bit, &bad)),
            error(twelve_bit.clone()),
        );
    }

    #[test]
    fn refuses_markers_libjpeg_does_not_know() {
        // T.81's reserved markers, JPG and JPGn: libjpeg stops at each, before the first
        // scan and after it (#335).
        let unknown = (0x02..=0xBF).chain([0xC8]).chain(0xF0..=0xFD);
        let baseline = jpeg(0xC0, 8, 4, 4, 1, false);
        let progressive = jpeg(0xC2, 8, 4, 4, 1, false);
        let ac = b"\xFF\xDA\x00\x08\x01\x01\x11\x01\x3F\x00\x12\x34";
        let mut count = 0;
        for code in unknown {
            let segment = [0xFF, code, 0x00, 0x04, b'a', b'b'];
            let message = format!("the JPEG file has marker FF{code:02X} at byte 2, which");
            let before = [&baseline[..2], &segment, &baseline[2..]].concat();
            let err = error(before);
            assert!(
                err.starts_with("image data is damaged: "),
                "{code:02X}: {err}"
            );
            assert!(err.contains(&message), "{code:02X}: {err}");
            // Between the scans of a progressive frame, before a scan it would take: the
            // segment goes in where the end of image was.
            let between = with_more(&progressive, &[&segment[..], ac].concat());
            let err = error(between);
            let message = format!(
                "image data is damaged: the JPEG file has marker FF{code:02X} at byte {}, which",
                progressive.len() - 2
            );
            assert!(err.starts_with(&message), "{code:02X}: {err}");
            // After the only scan of a sequential frame, which goes in without it.
            let after = with_more(&baseline, &segment);
            assert_eq!(jpeg_in_pdf(&after), baseline, "{code:02X}");
            count += 1;
        }
        assert_eq!(count, 0xBE + 1 + 14);
        // Every other marker is known: those with a segment are read or skipped by their
        // length before the frame header, and the rest are refused for what they are.
        for code in (0xC0..=0xFE).filter(|code| !matches!(code, 0xC8 | 0xF0..=0xFD)) {
            let segment = [0xFF, code, 0x00, 0x04, b'a', b'b'];
            let before = [&baseline[..2], &segment, &baseline[2..]].concat();
            if let Err(err) = Image::from_bytes(before) {
                assert!(
                    !err.to_string().contains("which T.81 reserves"),
                    "{code:02X}: {err}"
                );
            }
        }
    }

    /// A sequential 16 × 16 file whose scans code `scans` of its components, each component
    /// four blocks of nothing but zeros, with the restart interval `interval` (none for 0)
    /// given before its first scan, and `between` before each later one. Every scan's coded
    /// data is `3F FF D0 3F FF D1 3F FF D2 3F` with an interval of 1: the four blocks, each
    /// in two bits of 0, and the restart markers between them.
    fn restarted(components: u8, scans: &[&[u8]], interval: u16, between: &[u8]) -> Vec<u8> {
        let segment = |code: u8, body: &[u8]| {
            let length = u16::try_from(body.len() + 2).unwrap().to_be_bytes();
            [&[0xFF, code][..], &length, body].concat()
        };
        // A Huffman table with one code, 0, standing for 0: a DC difference of 0, or EOB.
        let one = [&[1][..], &[0; 15], &[0]].concat();
        let mut frame = vec![8, 0, 16, 0, 16, components];
        for id in 1..=components {
            frame.extend_from_slice(&[id, 0x11, 0]);
        }
        let mut data = [
            &b"\xFF\xD8"[..],
            &segment(0xDB, &[&[0][..], &[1; 64]].concat()),
            &segment(0xC0, &frame),
            &segment(0xC4, &[&[0x00][..], &one].concat()),
            &segment(0xC4, &[&[0x10][..], &one].concat()),
        ]
        .concat();
        if interval > 0 {
            data.extend(segment(0xDD, &interval.to_be_bytes()));
        }
        for (i, ids) in scans.iter().enumerate() {
            if i > 0 {
                data.extend_from_slice(between);
            }
            let mut header = vec![u8::try_from(ids.len()).unwrap()];
            for &id in *ids {
                header.extend_from_slice(&[id, 0]);
            }
            header.extend_from_slice(&[0, 0x3F, 0]);
            data.extend(segment(0xDA, &header));
            data.extend_from_slice(b"\x3F\xFF\xD0\x3F\xFF\xD1\x3F\xFF\xD2\x3F");
        }
        data.extend_from_slice(b"\xFF\xD9");
        data
    }

    /// `data` with `inserted` put before its `nth` (counting from 0) `3F FF D1`: before the
    /// second restart marker of a scan, `nth` scans on.
    fn before_restart(data: &[u8], nth: usize, inserted: &[u8]) -> Vec<u8> {
        let at = data
            .windows(3)
            .enumerate()
            .filter(|(_, w)| *w == b"\x3F\xFF\xD1")
            .nth(nth)
            .unwrap()
            .0
            + 1;
        [&data[..at], inserted, &data[at..]].concat()
    }

    /// `data` with `inserted` put before the `rst` (counting from 0, at most 2) restart
    /// marker of the `nth` scan (counting from 0), whose coded data is `restarted`'s.
    fn before_restart_n(data: &[u8], nth: usize, rst: u8, inserted: &[u8]) -> Vec<u8> {
        let marker = [0x3F, 0xFF, 0xD0 + rst];
        let at = data
            .windows(3)
            .enumerate()
            .filter(|(_, w)| *w == marker)
            .nth(nth)
            .unwrap()
            .0
            + 1;
        [&data[..at], inserted, &data[at..]].concat()
    }

    /// The headers and the three scans of a sequential file of three components, each
    /// sampled 1 × 1 and coded in a scan of its own, 8 pixels wide and `8 × (n + 1)` high,
    /// with a restart interval of 1: each scan's coded data is `3F`, then `FF Dk 3F` for
    /// each of its `n` restart markers, numbered 0 to 7 in turn.
    fn striped(n: u16) -> (Vec<u8>, Vec<Vec<u8>>) {
        let segment = |code: u8, body: &[u8]| {
            let length = u16::try_from(body.len() + 2).unwrap().to_be_bytes();
            [&[0xFF, code][..], &length, body].concat()
        };
        let one = [&[1][..], &[0; 15], &[0]].concat();
        let height = (8 * (n + 1)).to_be_bytes();
        let frame = [
            &[8][..],
            &height,
            &[0, 8, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0],
        ]
        .concat();
        let head = [
            &b"\xFF\xD8"[..],
            &segment(0xDB, &[&[0][..], &[1; 64]].concat()),
            &segment(0xC0, &frame),
            &segment(0xC4, &[&[0x00][..], &one].concat()),
            &segment(0xC4, &[&[0x10][..], &one].concat()),
            &segment(0xDD, &[0, 1]),
        ]
        .concat();
        let scans = (1..=3)
            .map(|id| {
                let mut scan = segment(0xDA, &[1, id, 0, 0, 0x3F, 0]);
                scan.push(0x3F);
                for k in 0..n {
                    let code = 0xD0 + u8::try_from(k % 8).unwrap();
                    scan.extend_from_slice(&[0xFF, code, 0x3F]);
                }
                scan
            })
            .collect();
        (head, scans)
    }

    #[test]
    fn takes_restart_markers_by_their_numbers_as_libjpeg_does() {
        // Each case decided as `qpdf --check` decides it (#411).
        let reserved = b"\xFF\x02\x00\x04ab";
        let at_reserved = |data: &[u8]| data.windows(6).position(|w| w == reserved).unwrap();
        let file = |head: &[u8], scans: &[Vec<u8>]| {
            let mut data = head.to_vec();
            for scan in scans {
                data.extend_from_slice(scan);
            }
            data.extend_from_slice(b"\xFF\xD9");
            data
        };
        let whole = |data: Vec<u8>| read_to_the_end(&data);
        let refused_at_reserved = |data: Vec<u8>| {
            let at = at_reserved(&data);
            let err = error(data);
            err.starts_with(&format!(
                "image data is damaged: the JPEG file has marker FF02 at byte {at}, which"
            ))
        };
        // The numbers go round after 7: undamaged scans of 9 and 17 restart markers are
        // read whole, and a marker after the first scan's last one is refused.
        for n in [9, 17] {
            let (head, scans) = striped(n);
            assert!(whole(file(&head, &scans)), "{n}");
        }
        let (head, mut scans) = striped(9);
        scans[0].extend_from_slice(reserved);
        assert!(refused_at_reserved(file(&head, &scans)));
        // In the first scan of three restart markers, one of them changed.
        let (head, scans) = striped(3);
        let changed = |old: &[u8], new: &[u8]| {
            let at = scans[0].windows(old.len()).position(|w| w == old).unwrap();
            let first = [&scans[0][..at], new, &scans[0][at + old.len()..]].concat();
            file(&head, &[first, scans[1].clone(), scans[2].clone()])
        };
        // RST2 for RST0, two further on: left unread at two restart points and taken at
        // the third, so none is left for the marker after it.
        let two_ahead = changed(
            b"\x3F\xFF\xD0\x3F\xFF\xD1",
            &[&b"\x3F\xFF\xD2\x3F"[..], reserved, b"\xFF\xD1"].concat(),
        );
        assert!(refused_at_reserved(two_ahead));
        // RST7 for RST1, two back: skipped, and the RST4 after it taken for RST1, so the
        // marker before RST2 is skipped.
        let two_back = changed(
            b"\x3F\xFF\xD1\x3F\xFF\xD2",
            &[&b"\x3F\xFF\xD7\x3F\xFF\xD4\x3F"[..], reserved, b"\xFF\xD2"].concat(),
        );
        assert!(whole(two_back));
        // RST5 or RST7 for RST2, three further on or three back: taken for RST2, the last.
        for code in [0xD5, 0xD7] {
            let taken = changed(
                b"\x3F\xFF\xD2\x3F",
                &[&[0x3F, 0xFF, code, 0x3F][..], reserved].concat(),
            );
            assert!(refused_at_reserved(taken), "{code:02X}");
        }
        // TEM, 0x01, is skipped like a marker of 0x02 to 0xBF.
        let tem = changed(b"\x3F\xFF\xD1", b"\x3F\xFF\x01\xFF\x05\x00\x04ab\xFF\xD1");
        assert!(whole(tem));
        // A file that ends while libjpeg looks for a restart marker ends the check, which
        // refuses nothing where the file ends early.
        let at = scans[0]
            .windows(3)
            .position(|w| w == b"\x3F\xFF\xD1")
            .unwrap()
            + 1;
        let ended = [&head[..], &scans[0][..at], reserved].concat();
        assert_eq!(end_of_jpeg(&ended), ended.len());
    }

    #[test]
    fn refuses_restart_intervals_of_another_length_as_libjpeg_does() {
        // libjpeg refuses a DRI segment of any length but 4, before the first scan, between
        // scans and after the last ("Bogus marker length"); `qpdf --check` fails each (#422).
        let dri = |length: u16| {
            let mut body = vec![0u8; usize::from(length.saturating_sub(2))];
            if let Some(low) = body.get_mut(1) {
                *low = 1;
            }
            [&[0xFF, 0xDD][..], &length.to_be_bytes(), &body].concat()
        };
        let refused_at = |data: Vec<u8>, at: usize, length: u16| {
            let err = error(data);
            assert_eq!(
                err,
                format!(
                    "image data is damaged: the JPEG file has a DRI segment of length {length} \
                     at byte {at}, where libjpeg takes only 4"
                )
            );
        };
        let sequential = restarted(3, &[&[1, 2, 3]], 1, b"");
        let first_scan = sequential
            .windows(2)
            .position(|w| w == b"\xFF\xDA")
            .unwrap();
        let three = restarted(3, &[&[1], &[2], &[3]], 1, b"");
        let second_scan = three
            .windows(2)
            .skip(first_scan + 2)
            .position(|w| w == b"\xFF\xDA")
            .unwrap()
            + first_scan
            + 2;
        for length in [0, 1, 2, 3, 5, 6, 7, 18] {
            // Before the first scan.
            let before = [
                &sequential[..first_scan],
                &dri(length),
                &sequential[first_scan..],
            ]
            .concat();
            refused_at(before, first_scan, length);
            // Between the scans of a sequential frame that codes a component a scan.
            let between = [&three[..second_scan], &dri(length), &three[second_scan..]].concat();
            refused_at(between, second_scan, length);
            // After the only scan of a sequential frame, which goes in without it.
            let after = with_more(&sequential, &dri(length));
            assert_eq!(jpeg_in_pdf(&after), sequential, "{length}");
        }
        // A length of 4 is read, in each place.
        let four = [
            &sequential[..first_scan],
            &dri(4),
            &sequential[first_scan..],
        ]
        .concat();
        assert_eq!(jpeg_in_pdf(&four), four);
        let between = [&three[..second_scan], &dri(4), &three[second_scan..]].concat();
        assert_eq!(jpeg_in_pdf(&between), between);
        assert_eq!(jpeg_in_pdf(&with_more(&sequential, &dri(4))), sequential);
    }

    #[test]
    fn counts_the_restart_markers_of_a_scan_by_its_mcus() {
        // 4:2:0: the first component sampled 2 × 2, the others 1 × 1 (A.2).
        let frame = |width: u16| Frame {
            precision: 8,
            height: 32,
            width,
            components: vec![(1, 2, 2), (2, 1, 1), (3, 1, 1)],
            progressive: false,
        };
        let one = |id: u8| [1, id, 0, 0, 63, 0];
        let all = [3, 1, 0, 2, 0, 3, 0, 0, 63, 0];
        let square = frame(32);
        // A scan of one component has a block an MCU: 4 × 4 of the first, 2 × 2 of the
        // others; a scan of all of them an MCU of 16 × 16 pixels, 2 × 2 of them.
        assert_eq!(scan_restarts(&square, &one(1), 1), 15);
        assert_eq!(scan_restarts(&square, &one(1), 4), 3);
        assert_eq!(scan_restarts(&square, &one(1), 5), 3);
        assert_eq!(scan_restarts(&square, &one(2), 1), 3);
        assert_eq!(scan_restarts(&square, &all, 1), 3);
        assert_eq!(scan_restarts(&square, &all, 4), 0);
        assert_eq!(scan_restarts(&square, &all, 0), 0);
        // 33 pixels wide: 5 columns of blocks of the first component, 3 of the others (17
        // samples), and 3 columns of MCUs of a scan of all.
        let wide = frame(33);
        assert_eq!(scan_restarts(&wide, &one(1), 1), 5 * 4 - 1);
        assert_eq!(scan_restarts(&wide, &one(3), 1), 3 * 2 - 1);
        assert_eq!(scan_restarts(&wide, &all, 1), 3 * 2 - 1);
        // A component the frame does not have.
        assert_eq!(scan_restarts(&wide, &one(4), 1), 0);
        // A scan of two of the three components is a scan of several.
        assert_eq!(scan_restarts(&square, &[2, 1, 0, 2, 0, 0, 63, 0], 1), 3);
        // 40 pixels high: three rows of MCUs of 16 pixels.
        let tall = Frame {
            height: 40,
            ..frame(32)
        };
        assert_eq!(scan_restarts(&tall, &all, 1), 2 * 3 - 1);
        // 4:2:2, 48 × 40: the first component sampled 2 × 1, MCUs of 16 × 8 pixels, and
        // blocks of 24 × 40 samples for the others.
        let wide_mcus = Frame {
            height: 40,
            width: 48,
            components: vec![(1, 2, 1), (2, 1, 1), (3, 1, 1)],
            progressive: false,
            precision: 8,
        };
        assert_eq!(scan_restarts(&wide_mcus, &all, 1), 3 * 5 - 1);
        assert_eq!(scan_restarts(&wide_mcus, &one(1), 1), 6 * 5 - 1);
        assert_eq!(scan_restarts(&wide_mcus, &one(2), 1), 3 * 5 - 1);
    }

    #[test]
    fn skips_unknown_markers_before_a_restart_marker_as_libjpeg_does() {
        // In a scan with a restart interval, libjpeg skips a marker of 0x02 to 0xBF where
        // a restart marker follows it, and draws the whole scan; `qpdf --check` passes such
        // files (#411). Without the interval it fails on the marker.
        let reserved = b"\xFF\x02\x00\x04ab";
        let three = restarted(3, &[&[1], &[2], &[3]], 1, b"");
        let whole = |data: Vec<u8>| read_to_the_end(&data);
        assert!(whole(three.clone()));
        for code in 0x02..=0xBF {
            let marker = [0xFF, code, 0x00, 0x04, b'a', b'b'];
            for scan in 0..3 {
                assert!(
                    whole(before_restart(&three, scan, &marker)),
                    "{code:02X} {scan}"
                );
            }
        }
        // Several such markers, fill before them and after them, and stuffed zeros between
        // them.
        for inserted in [
            &b"\xFF\x02\x00\x04ab\xFF\x03\x12"[..],
            b"\xFF\xFF\xFF\x02\x00\x04ab",
            b"\xFF\x02\x00\x04ab\xFF\xFF",
            b"\xFF\x02\xFF\x00\x34\xFF\x01",
        ] {
            assert!(
                whole(before_restart(&three, 1, inserted)),
                "{inserted:02X?}"
            );
        }
        // libjpeg looks for the next marker past stuffed zeros and fill: here a second
        // unknown marker after a stuffed zero, and, after fill, a marker before the next
        // restart marker, both skipped.
        let first_rst2 = three.windows(3).position(|w| w == b"\x3F\xFF\xD2").unwrap() + 1;
        let first_rst1 = three.windows(3).position(|w| w == b"\x3F\xFF\xD1").unwrap() + 1;
        for data in [
            [
                &three[..first_rst1],
                b"\xFF\x02\x00\x04ab\xFF\x00\xFF\x03\x00\x04ab",
                &three[first_rst1..],
            ]
            .concat(),
            [
                &three[..first_rst1],
                b"\xFF\x02\x00\x04ab\xFF\xFF",
                &three[first_rst1..first_rst2],
                b"\xFF\x03\x00\x04ab",
                &three[first_rst2..],
            ]
            .concat(),
        ] {
            assert!(whole(data));
        }
        // When the next marker is not a restart marker, the scan ends there, and libjpeg
        // reads on from that marker: the next scan, the end of image, a segment, or a
        // restart marker damaged into one it does not know, such as RST2 with bit 7 off.
        let second = three.windows(2).rposition(|w| w == b"\xFF\xDA").unwrap();
        let last_rst1 = three
            .windows(3)
            .rposition(|w| w == b"\x3F\xFF\xD1")
            .unwrap()
            + 1;
        let first_rst2 = three.windows(3).position(|w| w == b"\x3F\xFF\xD2").unwrap() + 2;
        let mut flipped = three.clone();
        flipped[first_rst2] = 0x52;
        for data in [
            flipped,
            [&three[..first_rst1], reserved, &three[second..]].concat(),
            [&three[..last_rst1], reserved, b"\xFF\xD9"].concat(),
            before_restart(&three, 0, b"\xFF\x02\x00\x04ab\xFF\xFE\x00\x03x"),
        ] {
            assert!(whole(data));
        }
        // Refused where libjpeg fails: without a restart interval, with one of 0, given
        // between scans or after another before the first, and after the last restart
        // marker of a scan.
        let no_interval = restarted(3, &[&[1], &[2], &[3]], 0, b"");
        let offset = |data: &[u8]| data.windows(6).position(|w| w == reserved).unwrap();
        let sos = no_interval
            .windows(2)
            .position(|w| w == b"\xFF\xDA")
            .unwrap();
        let zero_after_one = [
            &no_interval[..sos],
            b"\xFF\xDD\x00\x04\x00\x01\xFF\xDD\x00\x04\x00\x00",
            &no_interval[sos..],
        ]
        .concat();
        for data in [
            before_restart(&no_interval, 0, reserved),
            {
                let off = restarted(3, &[&[1], &[2], &[3]], 1, b"\xFF\xDD\x00\x04\x00\x00");
                before_restart(&off, 1, reserved)
            },
            before_restart(&zero_after_one, 0, reserved),
            {
                // The first scan's header takes 10 bytes, and its last interval starts 9
                // bytes into its coded data, after RST2.
                let at = three.windows(2).position(|w| w == b"\xFF\xDA").unwrap() + 19;
                assert_eq!(three[at - 2..at + 1], *b"\xFF\xD2\x3F");
                [&three[..at], reserved, &three[at..]].concat()
            },
        ] {
            let at = offset(&data);
            let err = error(data);
            assert!(
                err.starts_with(&format!(
                    "image data is damaged: the JPEG file has marker FF02 at byte {at}, which"
                )),
                "{err}"
            );
        }
        // A marker that ends the scan is read as it is anywhere: JPG is refused.
        let jpg = before_restart(&three, 0, b"\xFF\x02\x00\x04ab\xFF\xC8\x00\x04ab");
        let at = jpg.windows(2).position(|w| w == b"\xFF\xC8").unwrap();
        assert!(error(jpg).contains(&format!("marker FFC8 at byte {at}")));
        // libjpeg skips it only before a restart marker the scan has still to come: after
        // a scan's last interval, a restart marker more than its MCUs need does not save it.
        let extra = restarted(3, &[&[1], &[2], &[3]], 1, b"\xFF\x02\x00\x04ab\xFF\xD3");
        let at = offset(&extra);
        assert!(error(extra).contains(&format!("marker FF02 at byte {at}")));
        // The restart marker libjpeg finds after a skipped marker is one of those it
        // expects: skipped before the scan's last one, a second marker after it is not.
        let last = three.windows(3).position(|w| w == b"\x3F\xFF\xD2").unwrap() + 1;
        let end = last + 3;
        let twice = [
            &three[..last],
            reserved,
            &three[last..end],
            b"\xFF\x03\x00\x04ab\xFF\xD3",
            &three[end..],
        ]
        .concat();
        let at = twice.windows(2).position(|w| w == b"\xFF\x03").unwrap();
        assert!(error(twice).contains(&format!("marker FF03 at byte {at}")));
        // Nor does one after the segment that ends a scan whose coded data stops early: a
        // 16 × 32 frame, whose scans have eight MCUs, with three of their seven restart
        // markers.
        let mut headers = restarted(
            3,
            &[&[1], &[2], &[3]],
            1,
            b"\xFF\xFE\x00\x03x\xFF\x02\x00\x04ab\xFF\xD3",
        );
        let sof = headers.windows(2).position(|w| w == b"\xFF\xC0").unwrap();
        // The frame's height, after its marker, length and precision.
        headers[sof + 5..sof + 7].copy_from_slice(&32u16.to_be_bytes());
        let at = offset(&headers);
        assert!(error(headers).contains(&format!("marker FF02 at byte {at}")));
        // An interval given between scans sets it for the scans after it.
        let later = restarted(3, &[&[1], &[2], &[3]], 0, b"\xFF\xDD\x00\x04\x00\x01");
        assert!(whole(before_restart(&later, 1, reserved)));
        assert!(error(before_restart(&later, 0, reserved)).contains("marker FF02"));

        // Restart markers go by their numbers, 0 to 7 in turn. RST0 twice: the second is
        // one back, skipped, so RST1 and RST2 still come, and a marker before RST2 is
        // skipped.
        let doubled = [
            &three[..first_rst1 - 3],
            b"\xFF\xD0",
            &three[first_rst1 - 3..],
        ]
        .concat();
        assert_eq!(
            doubled[first_rst1 - 3..first_rst1 + 1],
            *b"\xFF\xD0\xFF\xD0"
        );
        assert!(whole(before_restart_n(&doubled, 0, 2, reserved)));
        // RST1 missing: RST2 is one further on, so the restart point passes and RST2 is
        // taken at the next; none is left for a marker after it, with another restart
        // marker after that.
        let missing = [&three[..first_rst1], &three[first_rst1 + 2..]].concat();
        let after_last = missing
            .windows(3)
            .position(|w| w == b"\xFF\xD2\x3F")
            .unwrap()
            + 3;
        let late = [
            &missing[..after_last],
            b"\xFF\x02\x00\x04ab\xFF\xD3",
            &missing[after_last..],
        ]
        .concat();
        let at = offset(&late);
        assert!(error(late).contains(&format!("marker FF02 at byte {at}")));

        // A file whose only scan codes every component is read to its end when the marker is
        // skipped, and up to it otherwise.
        let grey = restarted(1, &[&[1]], 1, b"");
        let marked = before_restart(&grey, 0, reserved);
        assert!(whole(marked.clone()));
        let mut unmarked = restarted(1, &[&[1]], 0, b"");
        let coded = unmarked.windows(2).position(|w| w == b"\xFF\xD0").unwrap();
        unmarked.splice(coded..coded, reserved.iter().copied());
        assert_eq!(end_of_jpeg(&unmarked), offset(&unmarked));
        let followed = with_more(&marked, b"\xFF\xD8");
        assert_eq!(end_of_jpeg(&followed), marked.len() - 2);
        // The image ends where the scan does, by its restart markers: at a second marker
        // after the last restart marker, at a marker libjpeg fails on after a skipped
        // one, and at a marker after the scan's last interval.
        let grey_last = grey.windows(3).position(|w| w == b"\x3F\xFF\xD2").unwrap() + 1;
        let grey_end = grey_last + 3;
        let twice = [
            &grey[..grey_last],
            reserved,
            &grey[grey_last..grey_end],
            b"\xFF\x03\x00\x04ab\xFF\xD3",
            &grey[grey_end..],
        ]
        .concat();
        let at = twice.windows(2).position(|w| w == b"\xFF\x03").unwrap();
        assert_eq!(end_of_jpeg(&twice), at);
        let jpg = before_restart(&grey, 0, b"\xFF\x02\x00\x04ab\xFF\xC8\x00\x04ab");
        let at = jpg.windows(2).position(|w| w == b"\xFF\xC8").unwrap();
        assert_eq!(end_of_jpeg(&jpg), at);
        let extra = with_more(&grey, b"\xFF\x02\x00\x04ab\xFF\xD3");
        assert_eq!(end_of_jpeg(&extra), offset(&extra));
        // An interval of more than 255 MCUs: a grey 160 × 160 frame has 400, so an interval
        // of 257 has one restart marker, after which a marker is not skipped.
        let mut big = restarted(1, &[&[1]], 257, b"");
        let sof = big.windows(2).position(|w| w == b"\xFF\xC0").unwrap();
        big[sof + 5..sof + 9].copy_from_slice(b"\x00\xA0\x00\xA0");
        let rst1 = big.windows(3).position(|w| w == b"\x3F\xFF\xD1").unwrap() + 1;
        let big = [&big[..rst1], reserved, &big[rst1..]].concat();
        assert_eq!(end_of_jpeg(&big), offset(&big));
    }

    #[test]
    fn refuses_hierarchical_jpeg_files() {
        // A hierarchical file starts with a DHP segment (B.3), here before a baseline frame.
        for marker in [0xDE, 0xDF] {
            let mut data = vec![0xFF, 0xD8, 0xFF, marker, 0x00, 0x02];
            data.extend_from_slice(&jpeg(0xC0, 8, 4, 4, 1, false)[2..]);
            assert!(
                error(data).ends_with(
                    "lossless, hierarchical and arithmetic-coded JPEG cannot go into a PDF"
                ),
                "{marker:X}"
            );
        }
    }

    #[test]
    fn skips_bytes_before_a_jpeg_marker_as_libjpeg_does() {
        let good = jpeg(0xC0, 8, 4, 4, 3, false);
        let frame = good.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        for stray in [&b"\x00\x12garbage"[..], b"\x12\xFF\x00\x56\x78"] {
            let data = [&good[..frame], stray, &good[frame..]].concat();
            let image = Image::from_bytes(data).unwrap();
            assert_eq!((image.width(), image.height()), (4, 4));
        }
    }

    #[test]
    fn writes_a_range_of_transparent_palette_entries_as_a_colour_key() {
        let mut png = Png::new(3, 2, 3, 2);
        png.transparency = Some(vec![255, 0, 0]);
        let image = Image::from_bytes(png.encode()).unwrap();
        let object =
            String::from_utf8_lossy(&image.object_bytes(1, Compression::None)[0]).into_owned();
        assert!(
            object.contains("/BitsPerComponent 2 /Mask [1 2] >>"),
            "{object}"
        );
    }

    #[test]
    fn writes_the_data_of_one_png_idat_chunk_or_several_as_it_is() {
        // Chunks large enough to be read from the file, not copied.
        let png = Png::new(40, 30, 2, 8);
        let data = compress_to_vec_zlib(&png.rows(), 6);
        let (first, second) = data.split_at(1000);
        // One chunk; empty chunks around and between two; three.
        let layouts: [&[&[u8]]; 3] = [
            &[&data],
            &[b"", first, b"", second, b""],
            &[first, &second[..1], &second[1..]],
        ];
        for chunks in layouts {
            let mut file = PNG_SIGNATURE.to_vec();
            Png::chunk(&mut file, b"IHDR", &png.header());
            for chunk in chunks {
                Png::chunk(&mut file, b"IDAT", chunk);
            }
            Png::chunk(&mut file, b"IEND", b"");
            let image = Image::from_bytes(file).unwrap();
            assert!(
                matches!(
                    &image.inner.encoding,
                    Encoding::Png {
                        data: PngData::File(FileData::InFile { .. }),
                        ..
                    }
                ),
                "{chunks:?}"
            );
            let object = image.object_bytes(1, Compression::Flate).concat();
            // The stream's data is the zlib stream, however the file cut it.
            let head = format!(
                "<< /Length {} /Filter /FlateDecode /DecodeParms",
                data.len()
            );
            assert!(object.starts_with(head.as_bytes()), "{chunks:?}");
            assert!(
                object.ends_with(&[&data[..], b"\nendstream"].concat()),
                "{chunks:?}"
            );
        }
    }

    /// A PNG file of `png`'s header, with `data` cut into `IDAT` chunks of `size` bytes, the
    /// last one taking what is left over too.
    fn png_in_chunks(png: &Png, data: &[u8], size: usize) -> Vec<u8> {
        let mut file = PNG_SIGNATURE.to_vec();
        Png::chunk(&mut file, b"IHDR", &png.header());
        let whole = (data.len() / size).max(1);
        for i in 0..whole {
            let end = if i + 1 == whole {
                data.len()
            } else {
                (i + 1) * size
            };
            Png::chunk(&mut file, b"IDAT", &data[i * size..end]);
        }
        Png::chunk(&mut file, b"IEND", b"");
        file
    }

    #[test]
    fn keeps_a_copy_of_png_data_in_chunks_too_small_to_point_at() {
        // Chunks of 1 byte would take 24 bytes each to point at: the data is copied once.
        // Chunks of 100 bytes are pointed at in the file.
        let png = Png::new(40, 30, 2, 8);
        let data = compress_to_vec_zlib(&png.rows(), 6);
        for (size, copied) in [(1, true), (100, false)] {
            let image = Image::from_bytes(png_in_chunks(&png, &data, size)).unwrap();
            let Encoding::Png { data: kept, .. } = &image.inner.encoding else {
                panic!("not passed through");
            };
            let is_copied = matches!(kept, PngData::File(FileData::Copied(_)));
            assert_eq!(is_copied, copied, "{size}");
            assert_eq!(image.inner.png_data(kept), data, "{size}");
            let object = image.object_bytes(1, Compression::Flate).concat();
            assert!(
                object.ends_with(&[&data[..], b"\nendstream"].concat()),
                "{size}"
            );
        }
    }

    #[test]
    fn data_is_copied_once_its_pieces_are_many_and_small() {
        // Places of 32 bytes: 64 of them, and one for each two that hold 64 bytes.
        let file = vec![7; 200 * 33];
        let mut data = FileData::new();
        for piece in 1..=200 {
            let start = piece * 33 - 33;
            data.add(&file, start..start + 32);
            assert_eq!(data.len(), piece * 32);
            assert_eq!(matches!(data, FileData::Copied(_)), piece > 128, "{piece}");
            assert_eq!(
                data.pieces(&file).map(<[u8]>::len).sum::<usize>(),
                data.len()
            );
        }
        // What follows a piece in the file is one with it, and nothing takes no piece.
        let mut data = FileData::new();
        for start in [0, 32, 64, 96] {
            data.add(&file, start..start + 32);
            data.add(&file, 5..5);
        }
        assert!(matches!(&data, FileData::InFile { pieces, length: 128 } if pieces.len() == 1));
    }

    #[test]
    fn writes_png_data_as_it_is_whatever_the_compression() {
        // Stored deflate blocks, which Flate would shrink a lot: the PNG's own zlib stream
        // goes into the PDF unchanged, with one filter, whatever the document's setting.
        let mut png = Png::new(64, 64, 0, 8);
        for pixel in &mut png.pixels {
            *pixel = vec![7];
        }
        let data = compress_to_vec_zlib(&png.rows(), 0);
        assert!(compress_to_vec_zlib(&data, 6).len() < data.len() / 2);
        let image = Image::from_bytes(png_in_chunks(&png, &data, data.len())).unwrap();
        for compression in [Compression::Flate, Compression::None] {
            let object = image.object_bytes(1, compression).concat();
            let text = String::from_utf8_lossy(&object);
            assert_eq!(text.matches("/Filter").count(), 1, "{compression:?}");
            assert!(
                object.ends_with(&[&data[..], b"\nendstream"].concat()),
                "{compression:?}"
            );
        }
    }

    #[test]
    fn writes_png_files_with_their_predictors_or_decoded_with_a_soft_mask() {
        let mut png = Png::new(3, 2, 3, 4);
        png.palette = Some(vec![1, 2, 3, 4, 5, 6]);
        png.transparency = Some(vec![0]);
        let image = Image::from_bytes(png.encode()).unwrap();
        let objects = image.object_bytes(9, Compression::Flate);
        assert_eq!(objects.len(), 1);
        let text = String::from_utf8_lossy(&objects[0]).into_owned();
        let palette = format!("010203040506{}", "000000".repeat(14));
        assert!(
            text.starts_with(&format!(
                "<< /Length {} /Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors 1 \
                 /BitsPerComponent 4 /Columns 3 >> /Type /XObject /Subtype /Image /Width 3 \
                 /Height 2 /ColorSpace [/Indexed /DeviceRGB 15 <{palette}>] /BitsPerComponent 4 \
                 /Mask [0 0] >>\nstream\n",
                compress_to_vec_zlib(&png.rows(), 6).len()
            )),
            "{text}"
        );

        let png = Png::new(3, 2, 6, 8);
        let image = Image::from_bytes(png.encode()).unwrap();
        let objects = image.object_bytes(9, Compression::None);
        let (samples, alpha) = png.expected();
        assert_eq!(
            objects,
            [
                [
                    b"<< /Length 18 /Type /XObject /Subtype /Image /Width 3 /Height 2 \
                      /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 10 0 R >>\nstream\n"
                        .as_slice(),
                    &samples,
                    b"\nendstream",
                ]
                .concat(),
                [
                    b"<< /Length 6 /Type /XObject /Subtype /Image /Width 3 /Height 2 \
                      /ColorSpace /DeviceGray /BitsPerComponent 8 >>\nstream\n"
                        .as_slice(),
                    &alpha,
                    b"\nendstream",
                ]
                .concat(),
            ]
        );
    }

    #[test]
    fn images_are_equal_when_their_data_is() {
        let data = Png::new(2, 2, 0, 8).encode();
        let image = Image::from_bytes(data.clone()).unwrap();
        assert_eq!(image, image.clone());
        assert_eq!(image, Image::from_bytes(data).unwrap());
        assert_ne!(
            image,
            Image::from_bytes(Png::new(2, 3, 0, 8).encode()).unwrap()
        );
    }

    #[test]
    fn computes_the_png_crc() {
        // The CRC of IEND, which every PNG file ends with.
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn names_the_file_of_an_image_error() {
        let dir = std::env::temp_dir().join(format!("officewright-image-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("broken.png");
        fs::write(&path, PNG_SIGNATURE).unwrap();
        let err = Image::from_file(&path).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "image {} is damaged: the PNG file has no IEND chunk",
                path.display()
            )
        );
        let missing = dir.join("missing.png");
        assert!(matches!(
            Image::from_file(&missing),
            Err(Error::Read { .. })
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// What no reader of a document sees of its pictures: the files below hold it in every
    /// place that a file has for it.
    const HIDDEN: &[u8] = b"taken by Ada Example near 12.34 N 56.78 E";

    /// The PDF with the image of the file `data` on its page, and the stream of the image in it.
    fn pdf_of(data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let image = Image::from_bytes(data).unwrap_or_else(|err| panic!("{err}"));
        let mut doc = crate::Document::new();
        let (at, side) = (crate::Pt(0.0), crate::Pt(90.0));
        doc.add_page(crate::PageSize::A4)
            .unwrap()
            .draw_image(&image, at, at, side, side)
            .unwrap();
        let object = image.object_bytes(1, Compression::Flate).swap_remove(0);
        let start = object.windows(7).position(|w| w == b"stream\n").unwrap() + 7;
        let stream = object[start..object.len() - b"\nendstream".len()].to_vec();
        (doc.to_bytes().unwrap(), stream)
    }

    /// A segment of a JPEG file with the marker `code`.
    fn jpeg_segment(code: u8, parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        let length = u16::try_from(body.len() + 2).unwrap().to_be_bytes();
        [&[0xFF, code][..], &length, &body].concat()
    }

    /// Where the segments of the JPEG file `file` start, and its end of image.
    fn jpeg_segments(file: &[u8]) -> Vec<usize> {
        let mut at = 2;
        let mut found = Vec::new();
        while at < file.len() {
            found.push(at);
            let code = file[at + 1];
            if code == 0xD9 {
                break;
            }
            at += 2 + usize::from(u16::from_be_bytes([file[at + 2], file[at + 3]]));
            while code == 0xDA
                && at < file.len()
                && (file[at] != 0xFF || matches!(file[at + 1], 0x00 | 0xD0..=0xD7))
            {
                at += 1;
            }
        }
        found
    }

    /// JPEG files that hold nothing but what a decoder needs, coded in every way: with one, three
    /// and four components, and with a JFIF header, Adobe's segment, both or none.
    fn plain_jpeg_files() -> Vec<Vec<u8>> {
        let jfif = jpeg_segment(0xE0, &[b"JFIF\0\x01\x02\x01\0\x48\0\x48\0\0"]);
        let adobe = |transform: u8| jpeg_segment(0xEE, &[b"Adobe\0\x64\0\0\0\0", &[transform]]);
        let heads = [
            (1, vec![jfif.clone()]),
            (3, vec![]),
            (3, vec![jfif.clone(), adobe(1)]),
            (4, vec![adobe(2)]),
        ];
        let mut files = Vec::new();
        for (components, head) in heads {
            for file in crate::jpeg::tests::files((20, 17), components) {
                files.push([&file[..2], &head.concat(), &file[2..]].concat());
            }
        }
        files
    }

    #[test]
    fn a_jpeg_file_that_holds_nothing_hidden_goes_in_byte_for_byte() {
        for file in plain_jpeg_files() {
            assert!(pdf_of(&file).1 == file);
            // One that ends early gets no end of image that it does not have.
            for end in [file.len() - 2, file.len() - 5] {
                assert!(pdf_of(&file[..end]).1 == file[..end]);
            }
        }
    }

    #[test]
    fn the_data_of_a_jpeg_file_is_not_copied() {
        for (components, pieces) in [(1, 4), (3, 4)] {
            for file in crate::jpeg::tests::files((200, 170), components) {
                // A segment that is left out before each other one, and a thumbnail.
                let head = jpeg_segment(0xE0, &[b"JFIF\0\x01\x02\x01\0\x48\0\x48\0\0", HIDDEN]);
                let end = file.len() - 2;
                let with = [
                    &file[..2],
                    &head,
                    &file[2..end],
                    &jpeg_segment(0xFE, &[HIDDEN]),
                ];
                let with = [&with.concat(), &file[end..]].concat();
                let read = |file: &[u8]| match read_jpeg(file).map(|read| read.data) {
                    Ok(FileData::InFile { pieces, length }) => (pieces.len(), length),
                    _ => panic!("copied"),
                };
                assert_eq!(read(&file), (2, file.len()));
                assert_eq!(read(&with), (pieces + 2, file.len() + 18));
            }
        }
    }

    #[test]
    fn what_the_segments_of_a_jpeg_file_hide_stays_out_of_the_pdf() {
        let coding: Vec<u8> = HIDDEN.iter().flat_map(|&byte| [16, byte]).collect();
        let hidden = [
            ("EXIF", jpeg_segment(0xE1, &[b"Exif\0\0MM\0\x2A", HIDDEN])),
            (
                "XMP",
                jpeg_segment(0xE1, &[b"http://ns.adobe.com/xap/1.0/\0", HIDDEN]),
            ),
            ("JFXX", jpeg_segment(0xE0, &[b"JFXX\0\x10", HIDDEN])),
            (
                "an ICC profile",
                jpeg_segment(0xE2, &[b"ICC_PROFILE\0\x01\x01", HIDDEN]),
            ),
            ("a list of images", jpeg_segment(0xE2, &[b"MPF\0", HIDDEN])),
            (
                "Photoshop's data",
                jpeg_segment(0xED, &[b"Photoshop 3.0\08BIM", HIDDEN]),
            ),
            ("another APP0", jpeg_segment(0xE0, &[b"JFIF", HIDDEN])),
            ("another APP14", jpeg_segment(0xEE, &[b"Adob", HIDDEN])),
            ("a comment", jpeg_segment(0xFE, &[HIDDEN])),
            ("a height", jpeg_segment(0xDC, &[&[0, 17], HIDDEN])),
            ("arithmetic coding", jpeg_segment(0xCC, &[&coding])),
            ("fill", vec![0xFF; 5]),
            ("a marker alone", [b"\xFF\x01", HIDDEN].concat()),
            ("a restart marker", [b"\xFF\xD3", HIDDEN].concat()),
        ];
        for file in plain_jpeg_files() {
            let all = jpeg_segments(&file);
            for (what, hidden) in &hidden {
                // Right after coded data a restart marker belongs to it.
                let after_scan = |at: usize| {
                    all.iter()
                        .rfind(|&&other| other < at)
                        .is_some_and(|&other| file[other + 1] == 0xDA)
                };
                let places: Vec<usize> = all
                    .iter()
                    .copied()
                    .filter(|&at| *what != "a restart marker" || !after_scan(at))
                    .collect();
                let mut with = file.clone();
                for &at in places.iter().rev() {
                    with.splice(at..at, hidden.iter().copied());
                }
                assert!(matches!(*what, "fill" | "arithmetic coding") || holds(&with, HIDDEN));
                let (pdf, stream) = pdf_of(&with);
                assert!(stream == file, "{what}");
                assert!(!holds(&pdf, HIDDEN), "{what}");
                // Without an end of image too.
                let end = file.len() - 2;
                let mut with = file[..end].to_vec();
                for &at in places.iter().rev().filter(|&&at| at < end) {
                    with.splice(at..at, hidden.iter().copied());
                }
                assert!(pdf_of(&with).1 == file[..end], "{what}");
            }
        }
    }

    #[test]
    fn a_jpeg_file_that_ends_between_its_scans_gets_no_end_of_image() {
        // Viewers draw what the scans before have, but not all of them the same if the file has
        // an end of image there.
        let hidden = jpeg_segment(0xFE, &[HIDDEN]);
        for file in plain_jpeg_files() {
            let scans = jpeg_segments(&file)
                .into_iter()
                .filter(|&at| file[at + 1] == 0xDA);
            for scan in scans.skip(1) {
                let table = jpeg_segment(0xDD, &[&[0, 1]]);
                for (after, kept) in [
                    (&hidden[..], &b""[..]),
                    (&hidden[..9], b""),
                    (&hidden[..3], b""),
                    (&table, &table),
                ] {
                    let ended = [&file[..scan], after].concat();
                    assert!(pdf_of(&ended).1 == [&file[..scan], kept].concat());
                }
            }
        }
    }

    #[test]
    fn what_follows_a_jpeg_image_in_its_file_stays_out_of_the_pdf() {
        for file in plain_jpeg_files() {
            // A second image, as cameras and depth pictures put one there, and other data.
            for after in [&[&file[..], HIDDEN].concat()[..], HIDDEN, b"\0\0\xFF\xD9"] {
                let (pdf, stream) = pdf_of(&[&file[..], after].concat());
                assert!(stream == file);
                assert!(!holds(&pdf, HIDDEN));
            }
        }
    }

    #[test]
    fn jfif_and_adobe_segments_go_into_the_pdf_without_thumbnails_and_other_bytes() {
        let file = &crate::jpeg::tests::files((20, 17), 3)[0];
        let with = |segments: &[Vec<u8>]| [&file[..2], &segments.concat(), &file[2..]].concat();
        let jfif = b"JFIF\0\x01\x02\x01\0\x48\0\x48";
        let adobe = b"Adobe\0\x64\0\0\0\0\x01";
        let expected = with(&[
            jpeg_segment(0xE0, &[jfif, &[0, 0]]),
            jpeg_segment(0xEE, &[adobe]),
        ]);
        // A thumbnail of 14 × 1 pixels, one whose bytes are missing, bytes after no thumbnail;
        // and bytes after Adobe's segment.
        for (thumbnail, more) in [
            ([&[14, 1], HIDDEN].concat(), HIDDEN),
            (vec![14, 1], b""),
            ([&[0, 0], HIDDEN].concat(), b"x"),
        ] {
            let (pdf, stream) = pdf_of(&with(&[
                jpeg_segment(0xE0, &[jfif, &thumbnail]),
                jpeg_segment(0xEE, &[adobe, more]),
            ]));
            assert!(stream == expected);
            assert!(!holds(&pdf, HIDDEN));
        }
        // Too short for libjpeg to take colours from: like any other application data.
        let short = with(&[
            jpeg_segment(0xE0, &[jfif, &[0]]),
            jpeg_segment(0xEE, &[&adobe[..11]]),
        ]);
        assert!(pdf_of(&short).1 == *file);
    }

    #[test]
    fn the_coded_data_of_a_jpeg_file_goes_into_the_pdf_as_it_is() {
        let single = restarted(3, &[&[1, 2, 3]], 1, b"");
        let three = restarted(3, &[&[1], &[2], &[3]], 1, b"");
        let comment = jpeg_segment(0xFE, &[HIDDEN]);
        for (file, scans) in [(single, 1), (three, 3)] {
            for scan in 0..scans {
                // Markers that libjpeg skips where it expects a restart marker.
                for skipped in [&b"\xFF\x02ab"[..], b"\xFF\xBF\0\x04ab", b"\xFF\x01\xFF\0"] {
                    let with = before_restart(&file, scan, skipped);
                    assert!(pdf_of(&with).1 == with, "{skipped:02X?}");
                    // It has no end of image if the file ends there.
                    let at = with.windows(skipped.len()).position(|w| w == skipped);
                    let ended = &with[..at.unwrap() + skipped.len()];
                    assert!(pdf_of(ended).1 == ended, "{skipped:02X?}");
                }
            }
            // More restart markers than the scans expect, up to the next marker.
            let ends: Vec<usize> = (2..file.len())
                .filter(|&at| file[at] == 0xFF && matches!(file[at + 1], 0xD9 | 0xDA))
                .filter(|&at| file[at - 1] == 0x3F)
                .collect();
            assert_eq!(ends.len(), scans);
            let more = b"\xFF\xD3\x3F\xFF\xFF\xD4\x3F";
            let (mut with, mut hiding) = (file.clone(), file.clone());
            for &at in ends.iter().rev() {
                with.splice(at..at, more.iter().copied());
                hiding.splice(at..at, [more, &comment[..]].concat());
            }
            let (pdf, stream) = pdf_of(&hiding);
            assert!(stream == with);
            assert!(!holds(&pdf, HIDDEN));
        }
        // Where the last two restart markers are to come, D1 and D2, libjpeg stops at D3.
        let file = restarted(3, &[&[1, 2, 3]], 1, b"");
        let at = file.windows(2).position(|w| w == b"\xFF\xD1").unwrap();
        let early = [&file[..at], b"\xFF\xD3", &file[at + 2..]].concat();
        assert!(pdf_of(&early).1 == early);
    }

    #[test]
    fn a_jpeg_file_keeps_the_segments_that_libjpeg_fails_on() {
        // Without them viewers would draw another picture, or one where they draw none.
        let values = |values: &[u8]| jpeg_segment(0xCC, &[values]);
        let read = [
            values(b""),
            values(&[0, 0x10, 15, 0xFF, 16, 0x05, 31, 0xFE]),
            values(&[3, 0x22]),
        ];
        let broken = [
            values(&[32, 0x10]),
            values(&[0, 0x01]),
            values(&[15, 0xEF]),
            values(&[0, 0x10, 0]),
            b"\xFF\xCC\0\0".to_vec(),
            b"\xFF\xCC\0\x01".to_vec(),
        ];
        for file in plain_jpeg_files() {
            for &at in &jpeg_segments(&file) {
                let with = |segment: &[u8]| [&file[..at], segment, &file[at..]].concat();
                // After the only scan of a sequential file nothing is read.
                let scans = jpeg_segments(&file);
                let scans = scans.iter().filter(|&&at| file[at + 1] == 0xDA);
                let last = file[at + 1] == 0xD9 && scans.count() == 1;
                for segment in &read {
                    assert!(pdf_of(&with(segment)).1 == file, "{segment:02X?}");
                }
                for segment in &broken {
                    let stream = pdf_of(&with(segment)).1;
                    let kept = if last { file.clone() } else { with(segment) };
                    assert!(stream == kept, "{segment:02X?}");
                }
            }
        }
        // The file ends in a table after a scan of several, or in what is no table.
        let progressive = &crate::jpeg::tests::files((20, 17), 3)
            .into_iter()
            .find(|file| file.windows(2).any(|w| w == b"\xFF\xC2"))
            .unwrap();
        let end = progressive.len() - 2;
        for table in [0xC4, 0xCC, 0xDA, 0xDB, 0xDD] {
            for rest in [&b""[..], b"\0", b"\0\x09", b"\0\x09\0\x01\x02"] {
                let ended = [&progressive[..end], &[0xFF, table], rest].concat();
                assert!(pdf_of(&ended).1 == ended, "{table:02X} {rest:02X?}");
            }
        }
        for other in [0xE1, 0xEE, 0xDC, 0xFE] {
            let ended = [&progressive[..end], &[0xFF, other, 0, 99], HIDDEN].concat();
            assert!(pdf_of(&ended).1 == progressive[..end], "{other:02X}");
        }
    }

    /// PNG images that go into a PDF with the filtered rows of the file: grey, colour and
    /// palette, up to 16 bits, some with an alpha that is made from their colours.
    fn plain_png_images() -> Vec<Png> {
        let mut images = Vec::new();
        for (color_type, bits, transparency) in [
            (0, 1, None),
            (0, 8, Some(vec![0, 7])),
            (0, 16, None),
            (2, 8, None),
            (2, 16, Some(vec![0; 6])),
            (3, 4, None),
            (3, 8, Some(vec![255, 128, 0])),
        ] {
            images.push(Png {
                transparency,
                ..Png::new(19, 11, color_type, bits)
            });
        }
        images
    }

    #[test]
    fn what_is_below_a_png_image_in_its_file_stays_out_of_the_pdf() {
        for png in plain_png_images() {
            let rows = png.rows();
            let stream = compress_to_vec_zlib(&rows, 6);
            // Rows of the picture that the header cuts off, one byte of them, or none.
            let below = [&HIDDEN.repeat(9)[..], &HIDDEN[..1], b""];
            for (below, after) in below.into_iter().flat_map(|b| [(b, HIDDEN), (b, b"")]) {
                let whole = compress_to_vec_zlib(&[&rows, below].concat(), 6);
                let data = [&whole, after].concat();
                for length in [data.len(), data.len() / 2 + 1, whole.len(), 7, 1] {
                    let what = (png.color_type, png.bits, below.len(), after.len(), length);
                    let (pdf, written) = pdf_of(&png.encode_split(&data, length));
                    assert!(
                        decompress_to_vec_zlib(&written).unwrap() == rows,
                        "{what:?}"
                    );
                    assert!(!holds(&pdf, HIDDEN), "{what:?}");
                    // Not compressed again unless something is in the way.
                    assert!(!below.is_empty() || written == stream, "{what:?}");
                }
            }
        }
    }

    #[test]
    fn a_png_image_is_refused_whose_data_ends_in_its_checksum() {
        let png = Png::new(19, 11, 2, 8);
        let stream = compress_to_vec_zlib(&png.rows(), 6);
        let end = stream.len();
        let mut wrong = [&stream, HIDDEN].concat();
        wrong[end - 1] ^= 1;
        for data in [&stream[..end - 1], &stream[..end - 4], &wrong] {
            let err = error(png.encode_with(data));
            assert!(
                err.starts_with("image data is damaged: the PNG image data is damaged"),
                "{err}"
            );
        }
    }

    #[test]
    fn rows_of_a_png_image_that_are_compressed_again_take_the_allowance_of_the_document() {
        let png = Png::new(300, 200, 2, 8);
        let flat = Png {
            pixels: vec![vec![7, 7, 7]; 300 * 200],
            filter: 0,
            ..png.clone()
        };
        let file = |png: &Png, below: &[u8], after: &[u8]| {
            let stream = compress_to_vec_zlib(&[&png.rows(), below].concat(), 6);
            png.encode_with(&[&stream, after].concat())
        };
        let read = |file: Vec<u8>, allowance: &mut ImageAllowance| {
            Image::from_bytes_within(file, allowance).map(|_| ())
        };
        // A file gives room and work for its own length, and what follows its stream takes none.
        let nothing = ImageAllowance {
            left: 0,
            pixels: 0,
            ..ImageAllowance::default()
        };
        read(file(&png, HIDDEN, b""), &mut nothing.clone()).unwrap();
        read(file(&flat, b"", HIDDEN), &mut nothing.clone()).unwrap();
        // One that is short for its pixels has the work of compressing them only from the
        // document.
        let err = read(file(&flat, HIDDEN, b""), &mut nothing.clone()).unwrap_err();
        assert!(matches!(err, Error::DecodedImagesTooLarge { .. }), "{err}");
        let mut allowance = ImageAllowance::default();
        read(file(&flat, HIDDEN, b""), &mut allowance).unwrap();
        assert!(allowance.pixels < ImageAllowance::PIXELS);
        assert_eq!(allowance.left, ImageAllowance::DEFAULT);
        // Its alpha has the room that the rows leave of what its data gives.
        let two = Png {
            pixels: vec![vec![0]; 2000 * 1000],
            palette: Some(vec![9; 6]),
            transparency: Some(vec![128, 255]),
            filter: 0,
            ..Png::new(2000, 1000, 3, 1)
        };
        let stream = compress_to_vec_zlib(&[&two.rows(), HIDDEN].concat(), 6);
        let image = Image::from_bytes_within(two.encode_with(&stream), &mut allowance).unwrap();
        let Encoding::Png {
            data: PngData::Compressed(rows),
            alpha: Some(alpha),
            ..
        } = &image.inner.encoding
        else {
            panic!("{image:?}");
        };
        let over = rows.room() + alpha.data.room() - ImageAllowance::TIMES * stream.len();
        assert_eq!(allowance.left, ImageAllowance::DEFAULT - over);
    }
}
