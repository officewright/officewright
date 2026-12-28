//! Draws JPEG and PNG files on a page, to look at by hand:
//!
//! ```text
//! cargo run -p officewright-pdf --example images -- OUT.pdf IMAGE...
//! ```
//!
//! Each image is drawn 100 pt square over a green square, so that its transparent parts
//! show green, in a grid of four columns: image `i` (from 0) has its lower-left corner at
//! x = 40 + 130 × (i mod 4), y = 680 − 130 × (i div 4). An image that cannot be read is
//! reported and left out, its square stays green. `IMAGE@X,Y,WIDTH,HEIGHT` draws only that
//! part of an image, in pixels from its upper left corner. tests/pdf-output/test_images.py
//! checks the page at these positions.

use std::error::Error;

use officewright_pdf::{
    Color, Document, GraphicsPath, Image, ImageAllowance, ImagePart, PageSize, Pt,
};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let out = args.next().ok_or("usage: images OUT.pdf IMAGE...")?;
    let mut doc = Document::new();
    let mut allowance = ImageAllowance::default();
    let page = doc.add_page(PageSize::A4)?;
    for (i, path) in args.enumerate() {
        let x = 40.0 + 130.0 * (i % 4) as f64;
        let y = 680.0 - 130.0 * (i / 4) as f64;
        page.fill_path(
            &GraphicsPath::rect(Pt(x), Pt(y), Pt(100.0), Pt(100.0)),
            Color::rgb(0, 128, 0),
        )?;
        let text = path.to_string_lossy();
        let (path, part) = match text.rsplit_once('@') {
            Some((path, part)) => (path.into(), Some(numbers(part)?)),
            None => (path, None),
        };
        let mut draw = |image: &Image| page.draw_image(image, Pt(x), Pt(y), Pt(100.0), Pt(100.0));
        let Some([left, top, width, height]) = part else {
            match Image::from_file(&path) {
                Ok(image) => draw(&image)?,
                Err(err) => eprintln!("error: {err}"),
            }
            continue;
        };
        let part = ImagePart::new(left, top, width, height);
        let (_, parts) =
            Image::from_bytes_with_parts(std::fs::read(&path)?, &mut allowance, |_, _| vec![part])?;
        for part in parts {
            draw(&part?)?;
        }
    }
    doc.save(out)?;
    Ok(())
}

/// The four numbers of `text`, between commas.
fn numbers(text: &str) -> Result<[u32; 4], Box<dyn Error>> {
    let numbers = text
        .split(',')
        .map(str::parse)
        .collect::<Result<Vec<u32>, _>>()?;
    numbers
        .try_into()
        .map_err(|_| "a part is X,Y,WIDTH,HEIGHT".into())
}
