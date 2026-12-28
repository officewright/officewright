//! The pixels of an image that is in no file format of its own, such as a bitmap in an EMF
//! picture.

/// The pixels of an image to be made with [`Image::from_pixels`](crate::Image::from_pixels):
/// rows from the top, pixels from the left, with 8 bits a sample and nothing between the
/// rows. Colours are sRGB, as those of the other images.
///
/// One of the drawing primitives the layout engine paints with: public, but exempt from
/// semantic versioning until officewright 1.0 (feature `unstable-drawing`).
#[derive(Clone, PartialEq, Eq)]
pub struct Pixels {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) samples: Vec<u8>,
    /// The samples of a pixel: 1 for grey, 3 for colours.
    pub(crate) channels: u8,
    pub(crate) alpha: Option<Vec<u8>>,
    pub(crate) source_len: Option<usize>,
}

impl Pixels {
    /// Grey pixels: a sample for each, 0 for black and 255 for white.
    pub fn gray(width: u32, height: u32, samples: Vec<u8>) -> Self {
        Self::new(width, height, samples, 1)
    }

    /// Colour pixels: the red, green and blue sample of each.
    pub fn rgb(width: u32, height: u32, samples: Vec<u8>) -> Self {
        Self::new(width, height, samples, 3)
    }

    fn new(width: u32, height: u32, samples: Vec<u8>, channels: u8) -> Self {
        Self {
            width,
            height,
            samples,
            channels,
            alpha: None,
            source_len: None,
        }
    }

    /// Gives each pixel its alpha, 0 for a transparent one and 255 for an opaque one, by
    /// which the colours are not multiplied.
    pub fn with_alpha(mut self, alpha: Vec<u8>) -> Self {
        self.alpha = Some(alpha);
        self
    }

    /// Says how many bytes of the document's data the pixels were read from, where that is
    /// not the number of the samples and alphas: fewer for a bitmap with a palette or with
    /// run lengths. An [`ImageAllowance`](crate::ImageAllowance) limits what a document takes
    /// over that.
    pub fn with_source_len(mut self, bytes: usize) -> Self {
        self.source_len = Some(bytes);
        self
    }
}

/// Shows the size and the kind of the image, not its samples.
impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pixels")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("channels", &self.channels)
            .field("alpha", &self.alpha.is_some())
            .finish_non_exhaustive()
    }
}
