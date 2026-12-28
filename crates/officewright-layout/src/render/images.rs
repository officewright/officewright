//! The PDF images of a document's pictures: whole, or cut to the pixels their crops leave, so
//! that the PDF does not hold what a crop cuts off, as Word's does not
//! (`word-rules/E-vml-crop-rotate.docx`: a tenth off an image of 200 by 100 pixels leaves one
//! of 180 by 100 in Word's PDF).

use std::collections::HashMap;
use std::collections::hash_map::Entry;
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
/// number of pages is laid out and painted more than once, and its pictures are read once. Of
/// one whose crops leave parts only the header is read: the parts are cut out of it as the PDF
/// is written.
#[derive(Default)]
pub(super) struct Images {
    /// The file of each picture that a crop leaves a part of, or why it cannot be drawn.
    files: HashMap<ImageId, Result<pdf::ImageFile, String>>,
    /// The parts of them drawn so far, which every page that draws one shares.
    parts: HashMap<(ImageId, Pixels), pdf::Image>,
    /// Each that is shown whole, or why it cannot be drawn.
    whole: HashMap<ImageId, Result<pdf::Image, String>>,
    /// What the pictures shown whole may still take.
    pub(super) allowance: pdf::ImageAllowance,
    /// The EMF and WMF pictures, which are drawn as vector graphics.
    pub(super) metafiles: Metafiles,
}

impl Images {
    /// Image `id` whole, whose data `load` gives the first time; the error says why it cannot
    /// be drawn.
    pub(super) fn whole(
        &mut self,
        id: ImageId,
        load: impl FnOnce() -> Result<Arc<[u8]>, String>,
    ) -> Result<pdf::Image, String> {
        if let Some(Err(why)) = self.files.get(&id) {
            return Err(why.clone());
        }
        let allowance = &mut self.allowance;
        let whole = self.whole.entry(id).or_insert_with(|| {
            pdf::Image::from_bytes_within(load()?, allowance).map_err(not_drawn)
        });
        whole.clone()
    }

    /// The part that `crop` leaves of image `id`, and the pixels it is: the whole image when it
    /// only adds room, and `None` when it leaves none of its pixels, only room it adds.
    pub(super) fn cropped(
        &mut self,
        id: ImageId,
        crop: Crop,
        load: impl Fn() -> Result<Arc<[u8]>, String>,
    ) -> Result<Option<(pdf::Image, Pixels)>, String> {
        let file = self
            .files
            .entry(id)
            .or_insert_with(|| pdf::ImageFile::from_bytes(load()?).map_err(not_drawn));
        let file = file.as_ref().map_err(Clone::clone)?;
        let Some(pixels) = Pixels::left_by(crop, file.width(), file.height()) else {
            return Ok(None);
        };
        if pixels.are_all() {
            return Ok(Some((self.whole(id, load)?, pixels)));
        }
        let part = match self.parts.entry((id, pixels)) {
            Entry::Occupied(part) => Some(part.get().clone()),
            Entry::Vacant(place) => file
                .part(pixels.part)
                .map(|part| place.insert(part).clone()),
        };
        Ok(part.map(|part| (part, pixels)))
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
    /// Whether they are all pixels of the image.
    fn are_all(self) -> bool {
        (self.part.width(), self.part.height()) == self.of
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

    /// A greyscale PNG file of `width` by `height` pixels whose compressed data holds none of
    /// them.
    pub(in crate::render) fn png_without_rows(width: u32, height: u32) -> Vec<u8> {
        png_of(width, height, 0, Vec::new())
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

    /// The width of what a crop leaves.
    fn left(cropped: Result<Option<(pdf::Image, Pixels)>, String>) -> u32 {
        let (image, _) = cropped.unwrap().expect("some pixels");
        image.width()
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
    fn reads_an_image_once_for_its_crops_and_once_for_the_whole() {
        let [id, _] = ids();
        let tenth = Crop::default().with_left(0.1);
        let half = Crop::default().with_left(0.5);
        // Another crop that leaves the pixels of a crop before it.
        let same = Crop::default().with_left(0.501);
        let mut images = Images::default();
        let read = Cell::new(0);
        let load = || {
            read.set(read.get() + 1);
            Ok(png(20, 10).into())
        };
        for _ in 0..20 {
            assert_eq!(left(images.cropped(id, tenth, load)), 18);
            assert_eq!(left(images.cropped(id, half, load)), 10);
            assert_eq!(left(images.cropped(id, same, load)), 10);
            assert_eq!(images.whole(id, load).map(|image| image.width()), Ok(20));
        }
        assert_eq!((read.get(), images.parts.len()), (2, 2));
    }

    #[test]
    fn a_crop_that_cuts_off_nothing_leaves_the_whole_image() {
        let [id, _] = ids();
        let wider = Crop::default().with_left(-0.5);
        let mut images = Images::default();
        let load = || Ok(png(20, 10).into());
        let (image, _) = images.cropped(id, wider, load).unwrap().unwrap();
        // The image itself, and no part that is still to be cut.
        assert_eq!(images.whole(id, load), Ok(image));
        assert_eq!(images.parts.len(), 0);
        // Nothing is left by one that leaves only the room it adds.
        let beside = Crop::default().with_left(1.0).with_right(-1.0);
        assert_eq!(images.cropped(id, beside, load), Ok(None));
    }

    #[test]
    fn an_image_that_cannot_be_drawn_is_read_once_and_says_why_each_time() {
        let [id, other] = ids();
        let half = Crop::default().with_left(0.5);
        let mut images = Images::default();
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
