//! The PDF images of a document's pictures: whole, or cut to the pixels their crops leave, so
//! that the PDF does not hold what a crop cuts off, as Word's does not
//! (`word-rules/E-vml-crop-rotate.docx`: a tenth off an image of 200 by 100 pixels leaves one
//! of 180 by 100 in Word's PDF).

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use officewright_core::Pt;
use officewright_pdf as pdf;

use super::Bounds;
use crate::ir::{Crop, ImageId};

/// How far off a pixel's edge a side of a crop still counts as on it, in pixels: Word writes
/// crops in hundred thousandths of the image, and their shares are not exact in binary.
const ON_EDGE: f64 = 1e-6;

/// The pictures drawn so far, in all the passes of the layout: a document that shows its
/// number of pages is laid out and painted more than once, and its pictures are read and cut
/// once.
#[derive(Default)]
pub(super) struct Images {
    /// The PDF image of each, or why it cannot be drawn.
    whole: HashMap<ImageId, Result<pdf::Image, String>>,
    parts: HashMap<(ImageId, Pixels), pdf::Image>,
    /// What cutting the pictures may still take.
    pub(super) allowance: pdf::ImageAllowance,
}

/// What a crop leaves of an image.
pub(super) enum Cropped {
    /// The pixels it leaves, and where in the image they are.
    Part(pdf::Image, Pixels),
    /// The whole image, which is to be clipped: the part cut off stays in it.
    Whole(pdf::Image, pdf::Uncut),
    /// None of its pixels, only room the crop adds.
    Nothing,
}

impl Images {
    /// Image `id` whole, which `load` reads the first time; the error says why it cannot be
    /// drawn.
    pub(super) fn whole(
        &mut self,
        id: ImageId,
        load: impl FnOnce() -> Result<pdf::Image, String>,
    ) -> Result<pdf::Image, String> {
        match self.whole.entry(id) {
            Entry::Occupied(entry) => entry.get().clone(),
            Entry::Vacant(entry) => entry.insert(load()).clone(),
        }
    }

    /// What `crop` leaves of image `id`: all its pixels when it only adds room.
    pub(super) fn cropped(
        &mut self,
        id: ImageId,
        crop: Crop,
        load: impl FnOnce() -> Result<pdf::Image, String>,
    ) -> Result<Cropped, String> {
        let image = self.whole(id, load)?;
        let Some(pixels) = Pixels::left_by(crop, image.width(), image.height()) else {
            return Ok(Cropped::Nothing);
        };
        let entry = match self.parts.entry((id, pixels)) {
            Entry::Occupied(entry) => return Ok(Cropped::Part(entry.get().clone(), pixels)),
            Entry::Vacant(entry) => entry,
        };
        let Pixels {
            x,
            y,
            width,
            height,
            ..
        } = pixels;
        Ok(match image.part(x, y, width, height, &mut self.allowance) {
            Ok(part) => Cropped::Part(entry.insert(part).clone(), pixels),
            Err(why) => Cropped::Whole(image, why),
        })
    }
}

/// A part of an image in pixels from its upper left corner, and the size of the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Pixels {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    of: (u32, u32),
}

impl Pixels {
    /// The pixels of an image `width` by `height` that `crop` leaves, those it leaves in part
    /// included; `None` if it leaves only room it adds.
    fn left_by(crop: Crop, width: u32, height: u32) -> Option<Self> {
        let (x, right) = left_between(crop.left(), crop.right(), width)?;
        let (y, bottom) = left_between(crop.top(), crop.bottom(), height)?;
        Some(Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
            of: (width, height),
        })
    }

    /// The box of these pixels where the whole image has the box `whole`.
    pub(super) fn within(self, (left, bottom, width, height): Bounds) -> Bounds {
        let across = |pixels: u32| f64::from(pixels) / f64::from(self.of.0) * width.0;
        let up = |pixels: u32| f64::from(pixels) / f64::from(self.of.1) * height.0;
        (
            Pt(left.0 + across(self.x)),
            Pt(bottom.0 + up(self.of.1 - self.y - self.height)),
            Pt(across(self.width)),
            Pt(up(self.height)),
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
        fn crc(data: &[u8]) -> u32 {
            !data.iter().fold(!0u32, |crc, &byte| {
                (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                    (crc >> 1) ^ if crc & 1 == 1 { 0xEDB8_8320 } else { 0 }
                })
            })
        }
        let mut header = [width.to_be_bytes(), height.to_be_bytes()].concat();
        header.extend([8, 0, 0, 0, 0]);
        // The rows in one stored block of a zlib stream (RFC 1950 and 1951): the checksum of
        // `size` zeros is `size` in its upper half and 1 in its lower.
        let size = (width as u16 + 1) * height as u16;
        let mut data = vec![0x78, 0x01, 0x01];
        data.extend(size.to_le_bytes());
        data.extend((!size).to_le_bytes());
        data.resize(data.len() + usize::from(size), 0);
        data.extend((u32::from(size) << 16 | 1).to_be_bytes());
        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, body) in [(b"IHDR", header), (b"IDAT", data), (b"IEND", Vec::new())] {
            let chunk = [&kind[..], &body].concat();
            file.extend((body.len() as u32).to_be_bytes());
            file.extend(&chunk);
            file.extend(crc(&chunk).to_be_bytes());
        }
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
            Cropped::Whole(_, why) => Err(why),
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
        // A part of 18 by 10 pixels reads 210 bytes, undoes the filters of 57 and compresses
        // 190; one of 10 by 10 reads as many, undoes those of 129 and compresses 110: room for
        // both and 25 times their compressed bytes.
        let mut images = Images {
            allowance: pdf::ImageAllowance::default().with_cutting(2400),
            ..Images::default()
        };
        let read = Cell::new(0);
        let load = || {
            read.set(read.get() + 1);
            pdf::Image::from_bytes(png(20, 10)).map_err(|error| error.to_string())
        };
        let tenth = Crop::default().with_left(0.1);
        let half = Crop::default().with_left(0.5);
        for _ in 0..20 {
            assert_eq!(left(images.cropped(id, tenth, load)), Ok(18));
            assert_eq!(left(images.cropped(id, half, load)), Ok(10));
            assert_eq!(images.whole(id, load).map(|image| image.width()), Ok(20));
            // Crops that cut off nothing.
            let wider = Crop::default().with_left(-0.5);
            assert_eq!(left(images.cropped(id, wider, load)), Ok(20));
        }
        assert_eq!(read.get(), 1);
        // Another part is more than what is left.
        let third = half.with_top(0.3);
        assert_eq!(
            left(images.cropped(id, third, load)),
            Err(pdf::Uncut::Allowance)
        );
        assert_eq!(left(images.cropped(id, half, load)), Ok(10));
    }

    #[test]
    fn an_image_that_cannot_be_drawn_is_read_once_and_says_why_each_time() {
        let [id, other] = ids();
        let mut images = Images::default();
        let read = Cell::new(0);
        let load = || {
            read.set(read.get() + 1);
            Err("damaged".to_owned())
        };
        let half = Crop::default().with_left(0.5);
        for _ in 0..2 {
            for id in [id, other] {
                assert_eq!(images.cropped(id, half, load).err().unwrap(), "damaged");
                assert_eq!(images.whole(id, load), Err("damaged".to_owned()));
            }
        }
        assert_eq!(read.get(), 2);
    }
}
