//! The PDF images of a document's pictures: whole, or cut to the pixels their crops leave, so
//! that the PDF does not hold what a crop cuts off, as Word's does not
//! (`word-rules/E-vml-crop-rotate.docx`: a tenth off an image of 200 by 100 pixels leaves one
//! of 180 by 100 in Word's PDF).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use officewright_core::Pt;
use officewright_pdf as pdf;

use super::Bounds;
use super::metafiles::Metafiles;
use crate::ir::{Crop, ImageId};

/// How far off a pixel's edge a side of a crop still counts as on it, in pixels: Word writes
/// crops in hundred thousandths of the image, and their shares are not exact in binary.
const ON_EDGE: f64 = 1e-6;

/// The pictures drawn so far, in all the passes of the layout: a document that shows its
/// number of pages is laid out and painted more than once, and its pictures are read once: one
/// for all its crops, and once more if it is also shown whole.
#[derive(Default)]
pub(super) struct Images {
    /// The crops of each in the document, whose parts are cut out of it as it is read.
    crops: HashMap<ImageId, Vec<Crop>>,
    /// The parts of each that its crops leave, or why it cannot be drawn.
    cut: HashMap<ImageId, Result<Parts, String>>,
    /// Each that is shown whole, or why it cannot be drawn.
    whole: HashMap<ImageId, Result<pdf::Image, String>>,
    /// What the pictures may still take.
    pub(super) allowance: pdf::ImageAllowance,
    /// The EMF and WMF pictures, which are drawn as vector graphics.
    pub(super) metafiles: Metafiles,
}

/// The parts of a picture that the document's crops leave.
struct Parts {
    /// The width and height of the picture in pixels.
    of: (u32, u32),
    /// Each part, or why it is not cut out.
    parts: HashMap<Pixels, Result<pdf::Image, pdf::Uncut>>,
}

/// What a crop leaves of an image.
pub(super) enum Cropped {
    /// The pixels it leaves, and where in the image they are.
    Part(pdf::Image, Pixels),
    /// The pixels it leaves, and why they are not cut out: the PDF does not hold the image, since
    /// it would hold what is cut off with it.
    Uncut(Pixels, pdf::Uncut),
    /// None of its pixels, only room the crop adds.
    Nothing,
}

impl Images {
    /// The images of a document whose pictures have `crops`, each with its image.
    pub(super) fn new(crops: impl IntoIterator<Item = (ImageId, Crop)>) -> Self {
        let mut images = Self::default();
        for (id, crop) in crops {
            images.crops.entry(id).or_default().push(crop);
        }
        images
    }

    /// Image `id` whole, whose data `load` gives the first time; the error says why it cannot
    /// be drawn.
    pub(super) fn whole(
        &mut self,
        id: ImageId,
        load: impl FnOnce() -> Result<Arc<[u8]>, String>,
    ) -> Result<pdf::Image, String> {
        // A crop that only adds room has it whole too.
        match self.cut.get(&id) {
            Some(Ok(Parts { of, parts })) => {
                if let Some(Ok(whole)) = parts.get(&Pixels::all(*of)) {
                    return Ok(whole.clone());
                }
            }
            Some(Err(why)) => return Err(why.clone()),
            None => {}
        }
        let allowance = &mut self.allowance;
        let whole = self.whole.entry(id).or_insert_with(|| {
            pdf::Image::from_bytes_within(load()?, allowance).map_err(not_drawn)
        });
        whole.clone()
    }

    /// What `crop`, one of those of the document, leaves of image `id`: all its pixels when it
    /// only adds room.
    pub(super) fn cropped(
        &mut self,
        id: ImageId,
        crop: Crop,
        load: impl FnOnce() -> Result<Arc<[u8]>, String>,
    ) -> Result<Cropped, String> {
        let crops = &mut self.crops;
        let allowance = &mut self.allowance;
        let cut = self.cut.entry(id).or_insert_with(|| {
            let crops = crops.remove(&id).unwrap_or_default();
            Parts::new(load()?, &crops, allowance)
        });
        let Parts { of, parts } = cut.as_ref().map_err(Clone::clone)?;
        let Some(pixels) = Pixels::left_by(crop, of.0, of.1) else {
            return Ok(Cropped::Nothing);
        };
        Ok(match parts.get(&pixels) {
            Some(Ok(part)) => Cropped::Part(part.clone(), pixels),
            Some(Err(why)) => Cropped::Uncut(pixels, *why),
            None => Cropped::Uncut(pixels, pdf::Uncut::Outside),
        })
    }
}

impl Parts {
    /// The parts that `crops` leave of the image of the file `data`.
    fn new(
        data: Arc<[u8]>,
        crops: &[Crop],
        allowance: &mut pdf::ImageAllowance,
    ) -> Result<Self, String> {
        let mut of = (0, 0);
        let mut pixels = Vec::new();
        let parts = pdf::Image::from_bytes_with_parts(data, allowance, |width, height| {
            of = (width, height);
            let left = crops
                .iter()
                .filter_map(|&crop| Pixels::left_by(crop, width, height));
            let mut seen = HashSet::new();
            pixels.extend(left.filter(|&part| seen.insert(part)));
            pixels.iter().map(|part| part.part).collect()
        })
        .map_err(not_drawn)?;
        Ok(Self {
            of,
            parts: pixels.into_iter().zip(parts).collect(),
        })
    }
}

/// How a picture is drawn that `error` is said of, for the report.
fn not_drawn(error: pdf::Error) -> String {
    format!("a picture is drawn as a grey box: {error}")
}

/// A part of an image, and the size of the image in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Pixels {
    part: pdf::ImagePart,
    of: (u32, u32),
}

impl Pixels {
    /// All pixels of an image of width and height `of`.
    fn all(of: (u32, u32)) -> Self {
        Self {
            part: pdf::ImagePart::new(0, 0, of.0, of.1),
            of,
        }
    }

    /// The pixels of an image `width` by `height` that `crop` leaves, those it leaves in part
    /// included; `None` if it leaves only room it adds.
    fn left_by(crop: Crop, width: u32, height: u32) -> Option<Self> {
        let (x, right) = left_between(crop.left(), crop.right(), width)?;
        let (y, bottom) = left_between(crop.top(), crop.bottom(), height)?;
        Some(Self {
            part: pdf::ImagePart::new(x, y, right - x, bottom - y),
            of: (width, height),
        })
    }

    /// The box of these pixels where the whole image has the box `whole`.
    pub(super) fn within(self, (left, bottom, width, height): Bounds) -> Bounds {
        let across = |pixels: u32| f64::from(pixels) / f64::from(self.of.0) * width.0;
        let up = |pixels: u32| f64::from(pixels) / f64::from(self.of.1) * height.0;
        let part = self.part;
        (
            Pt(left.0 + across(part.x())),
            Pt(bottom.0 + up(self.of.1 - part.y() - part.height())),
            Pt(across(part.width())),
            Pt(up(part.height())),
        )
    }
}

/// The first of `size` pixels and the one after the last that remain when the shares `before`
/// and `after` are cut off the ends; `None` when nothing of the pixels remains.
fn left_between(before: f64, after: f64, size: u32) -> Option<(u32, u32)> {
    let (start, end) = (before.max(0.0), 1.0 - after.max(0.0));
    if size == 0 || start >= 1.0 || end <= 0.0 {
        return None;
    }
    let pixels = f64::from(size);
    let first = ((start * pixels + ON_EDGE).floor() as u32).min(size - 1);
    let end = ((end * pixels - ON_EDGE).ceil() as u32).clamp(first + 1, size);
    Some((first, end))
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::ir::{Document, ImageData, ImageFormat};

    /// A greyscale PNG file of `width` by `height` pixels, all black.
    pub(in crate::render) fn png(width: u32, height: u32) -> Vec<u8> {
        let size = (width as usize + 1) * height as usize;
        png_of(width, height, 0, vec![0; size])
    }

    /// A PNG file of `width` by `height` grey pixels with an alpha, all opaque: `left` in the
    /// left half and `right` in the other. A PDF without compression has the pixels of a part
    /// of it as they are.
    pub(in crate::render) fn png_of_halves(
        width: u32,
        height: u32,
        left: u8,
        right: u8,
    ) -> Vec<u8> {
        let pixel = |x: u32| [if x < width / 2 { left } else { right }, 255];
        let row: Vec<u8> = [0].into_iter().chain((0..width).flat_map(pixel)).collect();
        png_of(width, height, 4, row.repeat(height as usize))
    }

    /// A PNG file with 8 bits a sample whose filtered rows are `rows`.
    fn png_of(width: u32, height: u32, color_type: u8, rows: Vec<u8>) -> Vec<u8> {
        fn crc(data: &[u8]) -> u32 {
            !data.iter().fold(!0u32, |crc, &byte| {
                (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                    (crc >> 1) ^ if crc & 1 == 1 { 0xEDB8_8320 } else { 0 }
                })
            })
        }
        let mut header = [width.to_be_bytes(), height.to_be_bytes()].concat();
        header.extend([8, color_type, 0, 0, 0]);
        // The rows in one stored block of a zlib stream (RFC 1950 and 1951).
        let size = u16::try_from(rows.len()).unwrap();
        let (low, high) = rows.iter().fold((1_u32, 0_u32), |(low, high), &byte| {
            let low = (low + u32::from(byte)) % 65_521;
            (low, (high + low) % 65_521)
        });
        let mut data = vec![0x78, 0x01, 0x01];
        data.extend(size.to_le_bytes());
        data.extend((!size).to_le_bytes());
        data.extend(rows);
        data.extend((high << 16 | low).to_be_bytes());
        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, body) in [(b"IHDR", header), (b"IDAT", data), (b"IEND", Vec::new())] {
            let chunk = [&kind[..], &body].concat();
            file.extend((body.len() as u32).to_be_bytes());
            file.extend(&chunk);
            file.extend(crc(&chunk).to_be_bytes());
        }
        file
    }

    /// The coded data of [`jpeg`]: differences of -1024 and 2040 between DC coefficients.
    const JPEG_DATA: &[u8] = b"\x9F\xFA\xFF\x00\x0F";

    /// A greyscale JPEG file of two blocks of 8 by 8 pixels, black and white.
    pub(in crate::render) fn jpeg() -> Vec<u8> {
        let mut file = b"\xFF\xD8\xFF\xDB\0\x43\0".to_vec();
        file.extend([1; 64]);
        file.extend(b"\xFF\xC0\0\x0B\x08\0\x08\0\x10\x01\x01\x11\0");
        // The codes of the sizes 10 and 11 of a DC coefficient, 0 and 10, and that of the
        // end of a block, 0.
        file.extend(b"\xFF\xC4\0\x15\0\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\x0A\x0B");
        file.extend(b"\xFF\xC4\0\x14\x10\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        file.extend(b"\xFF\xDA\0\x08\x01\x01\0\0\x3F\0");
        file.extend(JPEG_DATA);
        file.extend(b"\xFF\xD9");
        file
    }

    /// Two ids to keep images under.
    fn ids() -> [ImageId; 2] {
        let mut document = Document::default();
        [1, 2].map(|byte| document.add_image(ImageData::new(ImageFormat::Png, vec![byte])))
    }

    /// The width of what a crop leaves, or why it is not cut.
    fn left(cropped: Result<Cropped, String>) -> Result<u32, pdf::Uncut> {
        match cropped.unwrap() {
            Cropped::Part(image, _) => Ok(image.width()),
            Cropped::Uncut(_, why) => Err(why),
            Cropped::Nothing => panic!("nothing left"),
        }
    }

    #[test]
    fn a_crop_leaves_every_pixel_it_shows_a_part_of() {
        assert_eq!(left_between(0.0, 0.0, 10), Some((0, 10)));
        assert_eq!(left_between(-3.0, -0.5, 10), Some((0, 10)));
        assert_eq!(left_between(0.25, 0.25, 10), Some((2, 8)));
        // Shares that are not exact in binary still end on the pixel they name.
        for size in [10, 100, 200, 1000, 3000] {
            for tenths in 1..10 {
                let share = f64::from(tenths) / 10.0;
                assert_eq!(
                    left_between(share, 0.0, size),
                    Some((size / 10 * tenths, size))
                );
                assert_eq!(
                    left_between(0.0, share, size),
                    Some((0, size / 10 * (10 - tenths)))
                );
            }
        }
        // 0.29 of 100 is a little less than 29 in binary, and 0.57 of 100 less than 57.
        assert_eq!(left_between(0.29, 0.0, 100), Some((29, 100)));
        assert_eq!(left_between(0.57, 0.0, 100), Some((57, 100)));
        // Less than a pixel: the pixel it is in, the last one too.
        assert_eq!(left_between(0.51, 0.485, 10), Some((5, 6)));
        assert_eq!(left_between(1.0 - 1e-9, 0.0, 10), Some((9, 10)));
        assert_eq!(left_between(0.0, 1.0 - 1e-9, 10), Some((0, 1)));
        // Nothing of the image.
        assert_eq!(left_between(1.0, -1.0, 10), None);
        assert_eq!(left_between(-1.0, 1.0, 10), None);
    }

    #[test]
    fn reads_an_image_once_and_cuts_each_part_of_it_once() {
        let [id, _] = ids();
        let tenth = Crop::default().with_left(0.1);
        let half = Crop::default().with_left(0.5);
        let third = half.with_top(0.3);
        // Another crop that leaves the pixels of a crop before it.
        let same = Crop::default().with_left(0.501);
        let mut images = Images::new([tenth, half, half, same, third].map(|crop| (id, crop)));
        // Work for two parts, and not for one more: each has the compressor clear its memory.
        images.allowance = pdf::ImageAllowance::default().with_cutting(1_000_000, usize::MAX);
        let read = Cell::new(0);
        let load = || {
            read.set(read.get() + 1);
            Ok(png(20, 10).into())
        };
        for _ in 0..20 {
            assert_eq!(left(images.cropped(id, tenth, load)), Ok(18));
            assert_eq!(left(images.cropped(id, half, load)), Ok(10));
            assert_eq!(left(images.cropped(id, same, load)), Ok(10));
            assert_eq!(images.whole(id, load).map(|image| image.width()), Ok(20));
            // Another part is more than what is left.
            assert_eq!(
                left(images.cropped(id, third, load)),
                Err(pdf::Uncut::Allowance)
            );
        }
        // Once for its crops, and once for the whole.
        assert_eq!(read.get(), 2);
    }

    #[test]
    fn a_crop_that_cuts_off_nothing_leaves_the_whole_image() {
        let [id, _] = ids();
        let wider = Crop::default().with_left(-0.5);
        let mut images = Images::new([(id, wider)]);
        // No work is needed for it.
        images.allowance = pdf::ImageAllowance::default().with_cutting(0, 0);
        let load = || Ok(png(20, 10).into());
        assert_eq!(left(images.cropped(id, wider, load)), Ok(20));
        // Nor for one that leaves only the room it adds.
        let beside = Crop::default().with_left(1.0).with_right(-1.0);
        assert!(matches!(
            images.cropped(id, beside, load),
            Ok(Cropped::Nothing)
        ));
    }

    #[test]
    fn a_jpeg_image_is_cut_unless_it_is_damaged_or_the_allowance_is_used_up() {
        let quarter = Crop::default().with_left(0.25);
        let half = Crop::default().with_left(0.5);
        let mut damaged = jpeg();
        // The code of the first block becomes one the table does not have.
        let data = damaged.len() - 2 - JPEG_DATA.len();
        damaged[data] = 0xFE;
        let widths = |file: &[u8], allowance: pdf::ImageAllowance| {
            let [id, _] = ids();
            let mut images = Images::new([(id, quarter), (id, half)]);
            images.allowance = allowance;
            let load = || Ok(file.into());
            [quarter, half].map(|crop| left(images.cropped(id, crop, load)))
        };
        let allowance = pdf::ImageAllowance::default;
        assert_eq!(widths(&jpeg(), allowance()), [Ok(12), Ok(8)]);
        assert_eq!(widths(&damaged, allowance()), [Err(pdf::Uncut::Jpeg); 2]);
        for (work, room) in [(10, usize::MAX), (u64::MAX, 10)] {
            let little = allowance().with_cutting(work, room);
            let refused = [Err(pdf::Uncut::Allowance); 2];
            assert_eq!(widths(&jpeg(), little), refused);
        }
    }

    #[test]
    fn an_image_that_cannot_be_drawn_is_read_once_and_says_why_each_time() {
        let [id, other] = ids();
        let half = Crop::default().with_left(0.5);
        let mut images = Images::new([(id, half), (other, half)]);
        let read = Cell::new(0);
        let load = |data: Result<Vec<u8>, String>| {
            read.set(read.get() + 1);
            data.map(Into::into)
        };
        for _ in 0..2 {
            let missing = || load(Err("missing".to_owned()));
            assert_eq!(images.cropped(id, half, missing).err().unwrap(), "missing");
            assert_eq!(images.whole(id, missing), Err("missing".to_owned()));
            let damaged = || load(Ok(vec![1]));
            let why = images.cropped(other, half, damaged).err().unwrap();
            assert!(
                why.starts_with("a picture is drawn as a grey box: "),
                "{why}"
            );
            assert_eq!(images.whole(other, damaged), Err(why));
        }
        assert_eq!(read.get(), 2);
    }
}
