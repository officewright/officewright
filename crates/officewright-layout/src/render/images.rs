//! The PDF images of a document's pictures: whole, or cut to the pixels their crops leave, so
//! that the PDF does not hold what a crop cuts off, as Word's does not
//! (`word-rules/E-vml-crop-rotate.docx`: a tenth off an image of 200 by 100 pixels leaves one
//! of 180 by 100 in Word's PDF).

use std::collections::{HashMap, HashSet};

use officewright_core::Pt;
use officewright_pdf as pdf;

use super::Bounds;
use crate::ir::{Crop, ImageId};

/// The most pixels of images that are read again for crops after the first one of each: about
/// eleven more crops of a photo of 12 million pixels. Every crop reads its image anew, so a
/// document of a few kilobytes could otherwise ask for any amount of work.
const MAX_PIXELS_AGAIN: u64 = 1 << 27;

/// How far off a pixel's edge a side of a crop still counts as on it, in pixels: Word writes
/// crops in hundred thousandths of the image, and their shares are not exact in binary.
const ON_EDGE: f64 = 1e-6;

/// What is known of a picture's image.
enum Loaded {
    Whole(pdf::Image),
    /// Its width and height in pixels: only parts of it are drawn so far, so the whole, which
    /// may be large, is not kept.
    Size(u32, u32),
    /// Its format or its data cannot be drawn.
    Failed,
}

/// The images drawn so far.
#[derive(Default)]
pub(super) struct Images {
    loaded: HashMap<ImageId, Loaded>,
    parts: HashMap<(ImageId, Pixels), pdf::Image>,
    /// The images a crop has cut.
    cut: HashSet<ImageId>,
    /// The pixels read for crops after the first of their image.
    again: u64,
}

/// What a crop leaves of an image.
pub(super) enum Cropped {
    /// The pixels it leaves, and where in the image they are.
    Part(pdf::Image, Pixels),
    /// The whole image, which is to be clipped: the part cut off stays in it.
    Whole(pdf::Image, Uncut),
    /// None of its pixels, only room the crop adds.
    Nothing,
    /// The image cannot be drawn.
    Failed,
}

/// Why a cropped image is not cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Uncut {
    /// It is a JPEG file, which goes into the PDF without being decoded.
    Jpeg,
    /// The document crops its images in too many ways ([`MAX_PIXELS_AGAIN`]).
    TooMany,
}

impl Images {
    /// Image `id` whole, which `load` reads if it is not kept; `None` if it cannot be drawn.
    pub(super) fn whole(
        &mut self,
        id: ImageId,
        load: impl FnOnce() -> Option<pdf::Image>,
    ) -> Option<pdf::Image> {
        match self.loaded.get(&id) {
            Some(Loaded::Whole(image)) => return Some(image.clone()),
            Some(Loaded::Failed) => return None,
            Some(Loaded::Size(..)) | None => {}
        }
        let image = load();
        self.loaded
            .insert(id, image.clone().map_or(Loaded::Failed, Loaded::Whole));
        image
    }

    /// What `crop` leaves of image `id`: all its pixels when it only adds room.
    pub(super) fn cropped(
        &mut self,
        id: ImageId,
        crop: Crop,
        mut load: impl FnMut() -> Option<pdf::Image>,
    ) -> Cropped {
        let (image, (width, height)) = match self.loaded.get(&id) {
            Some(Loaded::Failed) => return Cropped::Failed,
            Some(Loaded::Whole(image)) => (Some(image.clone()), (image.width(), image.height())),
            Some(Loaded::Size(width, height)) => (None, (*width, *height)),
            None => {
                let Some(image) = load() else {
                    self.loaded.insert(id, Loaded::Failed);
                    return Cropped::Failed;
                };
                let size = (image.width(), image.height());
                (Some(image), size)
            }
        };
        let Some(pixels) = Pixels::left_by(crop, width, height) else {
            // The image itself is dropped: nothing needs it yet.
            self.loaded.entry(id).or_insert(Loaded::Size(width, height));
            return Cropped::Nothing;
        };
        if (pixels.width, pixels.height) == (width, height) {
            if let Some(image) = image {
                self.loaded.insert(id, Loaded::Whole(image));
            }
            return match self.whole(id, load) {
                Some(image) => Cropped::Part(image, pixels),
                None => Cropped::Failed,
            };
        }
        if let Some(part) = self.parts.get(&(id, pixels)) {
            return Cropped::Part(part.clone(), pixels);
        }
        if self.cut.contains(&id) {
            let again = self.again + u64::from(width) * u64::from(height);
            if again > MAX_PIXELS_AGAIN {
                return match image.or_else(|| self.whole(id, &mut load)) {
                    Some(image) => {
                        self.loaded.insert(id, Loaded::Whole(image.clone()));
                        Cropped::Whole(image, Uncut::TooMany)
                    }
                    None => Cropped::Failed,
                };
            }
            self.again = again;
        }
        let Some(image) = image.or_else(load) else {
            self.loaded.insert(id, Loaded::Failed);
            return Cropped::Failed;
        };
        match image.part(pixels.x, pixels.y, pixels.width, pixels.height) {
            Some(part) => {
                self.loaded.entry(id).or_insert(Loaded::Size(width, height));
                self.cut.insert(id);
                self.parts.insert((id, pixels), part.clone());
                Cropped::Part(part, pixels)
            }
            None => {
                self.loaded.insert(id, Loaded::Whole(image.clone()));
                Cropped::Whole(image, Uncut::Jpeg)
            }
        }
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

    /// The width of what `left` cut off leaves, or why it is not cut.
    fn left(cropped: &Cropped) -> Result<u32, Option<Uncut>> {
        match cropped {
            Cropped::Part(image, _) => Ok(image.width()),
            Cropped::Whole(_, why) => Err(Some(*why)),
            Cropped::Nothing | Cropped::Failed => Err(None),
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
    fn reads_an_image_once_for_each_part_of_it_and_keeps_no_whole_that_is_not_drawn() {
        let [id, other] = ids();
        let mut images = Images::default();
        let read = Cell::new(0);
        let load = || {
            read.set(read.get() + 1);
            pdf::Image::from_bytes(png(20, 10)).ok()
        };
        let tenth = Crop::default().with_left(0.1);
        let half = Crop::default().with_left(0.5);
        assert_eq!(left(&images.cropped(id, tenth, load)), Ok(18));
        assert_eq!(left(&images.cropped(id, tenth, load)), Ok(18));
        assert_eq!(read.get(), 1);
        assert!(matches!(images.loaded.get(&id), Some(Loaded::Size(20, 10))));
        assert_eq!(left(&images.cropped(id, half, load)), Ok(10));
        assert_eq!((read.get(), images.again), (2, 200));
        // Drawn whole, it is kept, and later crops cut it without reading it again.
        assert_eq!(images.whole(id, load).map(|image| image.width()), Some(20));
        assert_eq!(images.whole(id, load).map(|image| image.width()), Some(20));
        assert_eq!(left(&images.cropped(id, half.with_top(0.5), load)), Ok(10));
        assert!(matches!(images.loaded.get(&id), Some(Loaded::Whole(_))));
        assert_eq!(read.get(), 3);
        // So is one whose crop cuts off nothing.
        let wider = Crop::default().with_left(-0.5);
        assert_eq!(left(&images.cropped(other, wider, load)), Ok(20));
        assert_eq!(
            images.whole(other, load).map(|image| image.width()),
            Some(20)
        );
        assert_eq!(read.get(), 4);
    }

    #[test]
    fn crops_an_image_only_so_often() {
        let [id, other] = ids();
        let mut images = Images::default();
        let load = || pdf::Image::from_bytes(png(20, 10)).ok();
        let cut = |share: f64| Crop::default().with_left(share);
        assert_eq!(left(&images.cropped(id, cut(0.1), load)), Ok(18));
        images.again = MAX_PIXELS_AGAIN - 200;
        assert_eq!(left(&images.cropped(id, cut(0.2), load)), Ok(16));
        assert_eq!(
            left(&images.cropped(id, cut(0.3), load)),
            Err(Some(Uncut::TooMany))
        );
        // A crop that cuts off nothing leaves nothing to hide.
        assert_eq!(left(&images.cropped(id, cut(-0.5), load)), Ok(20));
        assert_eq!(left(&images.cropped(id, cut(1e-9), load)), Ok(20));
        // What is cut already stays cut, and so does the first part of another image.
        assert_eq!(left(&images.cropped(id, cut(0.2), load)), Ok(16));
        assert_eq!(left(&images.cropped(other, cut(0.3), load)), Ok(14));
    }

    #[test]
    fn an_image_that_cannot_be_drawn_is_read_once() {
        let [id, other] = ids();
        let mut images = Images::default();
        let read = Cell::new(0);
        let load = || {
            read.set(read.get() + 1);
            None
        };
        let half = Crop::default().with_left(0.5);
        for _ in 0..2 {
            assert!(matches!(images.cropped(id, half, load), Cropped::Failed));
            assert!(images.whole(id, load).is_none());
            assert!(images.whole(other, load).is_none());
            assert!(matches!(images.cropped(other, half, load), Cropped::Failed));
        }
        assert_eq!(read.get(), 2);
    }
}
