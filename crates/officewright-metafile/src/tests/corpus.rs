//! The barcodes of a corpus document that Word drew: `E-barcode-pictures`, whose
//! reference shows the same pictures as PNG, EMF and WMF.

use std::path::Path;

use officewright_opc::{Package, PartName};

use super::{left_out, number, steps};
use crate::{Limits, Metafile};

#[test]
fn barcodes_are_read_whole() {
    let path = "../../tests/corpus/word-rules/E-barcode-pictures.docx";
    let file =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).expect("the document");
    let package =
        Package::from_bytes(file, &officewright_opc::Limits::default()).expect("a DOCX file");
    let read = |name: &str| {
        let name = PartName::new(&format!("/word/media/{name}")).expect("a part name");
        let data = package
            .part(&name)
            .expect("the picture")
            .read()
            .expect("its bytes");
        Metafile::from_bytes(&data, &Limits::default()).expect("a picture")
    };
    // The size, the number of modules and the first of them. The frame of the EMF pictures
    // is in hundredths of a millimetre, so their sizes are not whole.
    for (name, width, height, modules, first) in [
        (
            "image3.emf",
            "3743.527",
            "801.947",
            1840,
            "M200,0 L241,0 L241,21 L200,21 Z",
        ),
        (
            "image4.emf",
            "580.729",
            "581.684",
            125,
            "M80,80 L221,80 L221,101 L80,101 Z",
        ),
        (
            "image5.wmf",
            "5610",
            "1200",
            1840,
            "M300,0 L351,0 L351,21 L300,21 Z",
        ),
        (
            "image6.wmf",
            "1740",
            "1740",
            125,
            "M240,240 L651,240 L651,291 L240,291 Z",
        ),
    ] {
        let picture = read(name);
        assert_eq!(
            (number(picture.width()), number(picture.height())),
            (width.into(), height.into()),
            "{name}"
        );
        assert_eq!(left_out(&picture), [""; 0], "{name}");
        let steps = steps(&picture);
        assert_eq!(steps.len(), modules, "{name}");
        assert_eq!(steps[0], format!("fill #000000: {first}"), "{name}");
        assert!(
            steps.iter().all(|step| step.starts_with("fill #000000: M")),
            "{name}"
        );
    }
}
