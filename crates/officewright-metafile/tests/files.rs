//! The tests that read files of the repository outside the crate, which leaves them out of what
//! it publishes: the barcodes of a corpus document that Word drew, `E-barcode-pictures`, whose
//! reference shows the same pictures as PNG, EMF and WMF, and the fuzz seeds of the target
//! `metafile`, one picture of each format with every record the reader knows.

#[cfg(test)]
#[path = "../src/tests/build.rs"]
mod build;

use std::path::Path;

use build::{bytes, emf, i16s, i32s, left_out, number, steps, wmf};
// `build.rs` names these as items of its crate.
use officewright_metafile::{
    FillRule, FontSize, Limits, LineCap, LineJoin, Metafile, Path as Outline, Point, Segment, Step,
    Text,
};
use officewright_opc::{Package, PartName};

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

fn every_emf_record() -> Vec<u8> {
    let bounds = [0_i32; 4];
    let points = |kind: u32| {
        (
            kind,
            bytes().i32(&bounds).i32(&[4, 1, 2, 30, 4, 50, 60, 7, 80]).0,
        )
    };
    let short = |kind: u32| {
        let data = bytes()
            .i32(&bounds)
            .i32(&[4])
            .i16(&[1, 2, 30, 4, 50, 60, 7, 80]);
        (kind, data.0)
    };
    let many = |kind: u32| {
        let data = bytes().i32(&bounds).i32(&[2, 4, 2, 2]);
        let points = [1, 2, 30, 4, 50, 60, 7, 80];
        let data = if kind >= 90 {
            data.i16(&points)
        } else {
            data.i32(&points.map(i32::from))
        };
        (kind, data.0)
    };
    let drawn = |kind: u32| {
        let data = bytes().i32(&bounds).i32(&[4]);
        let points = [1, 2, 30, 4, 50, 60, 7, 80];
        let data = if kind == 92 {
            data.i16(&points)
        } else {
            data.i32(&points.map(i32::from))
        };
        (kind, data.raw(&[6, 4, 4, 5]).0)
    };
    let region = bytes()
        .i32(&[32, 1, 2, 32, 0, 0, 90, 90])
        .i32(&[0, 0, 40, 40, 50, 50, 90, 90])
        .0;
    let quarter = |kind: u32| (kind, i32s(&[10, 10, 60, 60, 60, 30, 30, 10]));
    let turn = [0.9_f32, 0.1, -0.1, 0.9, 1.0, 2.0];
    let empty = |kind: u32| (kind, Vec::new());
    let path = [
        empty(59),
        (27, i32s(&[5, 5])),
        (54, i32s(&[50, 5])),
        (54, i32s(&[50, 50])),
    ];
    let mut records = vec![
        (17, i32s(&[8])),
        (9, i32s(&[200, 100])),
        (10, i32s(&[0, 0])),
        (11, i32s(&[200, 100])),
        (12, i32s(&[0, 0])),
        (31, i32s(&[1, 1, 1, 1])),
        (32, i32s(&[1, 1, 1, 1])),
        (115, i32s(&[8])),
        (105, i32s(&[0x1001, 4, 0])),
        (38, i32s(&[1, 1, 1, 0, 0xFF])),
        (39, i32s(&[2, 0, 0xFF00, 0])),
        (
            95,
            i32s(&[3, 0, 0, 0, 0, 0x1_2107, 3, 0, 0xFF_0000, 0, 2, 4, 2]),
        ),
        (58, i32s(&[8])),
        (37, i32s(&[1])),
        (37, i32s(&[2])),
        empty(33),
        (35, bytes().f32(&turn).0),
        (36, bytes().f32(&turn).i32(&[2]).0),
        // All of it inside of the picture once it is turned, so that it can be moved.
        (30, i32s(&[30, 0, 190, 60])),
        (29, i32s(&[20, 20, 30, 30])),
        (26, i32s(&[1, 1])),
    ];
    records.extend((2..=6).map(points));
    records.extend((85..=89).map(short));
    records.extend([7, 8, 90, 91].map(many));
    records.extend([56, 92].map(drawn));
    records.extend([
        (37, i32s(&[3])),
        (15, i32s(&[9, 9, 0xFF])),
        (41, bytes().i32(&[50, 50, 20]).f32(&[30.0, 100.0]).0),
        (42, i32s(&[10, 10, 60, 40])),
        (43, i32s(&[10, 10, 60, 40])),
        (44, i32s(&[10, 10, 60, 40, 8, 6])),
        quarter(45),
        quarter(46),
        (57, i32s(&[2])),
        quarter(47),
        quarter(55),
        (19, i32s(&[2])),
    ]);
    for end in [62, 63, 64] {
        records.extend(path.clone());
        records.extend([empty(61), empty(60), (end, i32s(&bounds))]);
    }
    records.extend(path);
    records.extend([empty(60), (67, i32s(&[1]))]);
    records.extend(emf_texts());
    records.extend([empty(28), (34, i32s(&[-1]))]);
    records.extend([
        (75, bytes().i32(&[64, 5]).raw(&region).0),
        (71, bytes().i32(&bounds).i32(&[64, 2]).raw(&region).0),
        (74, bytes().i32(&bounds).i32(&[64]).raw(&region).0),
        (75, i32s(&[0, 5])),
        (20, i32s(&[7])),
        (18, i32s(&[1])),
        (25, i32s(&[0xFFFF])),
        (
            84,
            bytes()
                .i32(&bounds)
                .i32(&[1, 0, 0, 5, 5, 0, 76, 2, 5, 5, 40, 20, 0])
                .0,
        ),
        (
            76,
            bytes()
                .i32(&bounds)
                .i32(&[5, 5, 40, 20, 0xF0_0021])
                .raw(&[0; 56])
                .0,
        ),
        (
            70,
            bytes()
                .i32(&[16, 0x2B46_4D45])
                .i16(&[0x4001, 1])
                .i32(&[28, 16])
                .0,
        ),
        (40, i32s(&[1])),
    ]);
    emf((0, 0), (200, 100), &records)
}

/// A font, how texts are set, and a text of each kind of record.
fn emf_texts() -> Vec<(u32, Vec<u8>)> {
    let family: Vec<u8> = "Arial".bytes().flat_map(|letter| [letter, 0]).collect();
    let font = bytes()
        .i32(&[4, -12, 5, 300, 300, 700])
        .raw(&[1, 1, 1, 204, 0, 0, 0, 0x22])
        .raw(&family)
        .raw(&[0; 54]);
    let start = bytes().i32(&[0, 0, 99, 99, 1]).f32(&[1.0, 1.0]);
    let place = |count: i32, at: i32, options: i32, distances: i32| {
        [5, 5, count, at, options, 5, 5, 40, 20, distances]
    };
    let one = start.clone().i32(&place(2, 76, 6, 80));
    let two = |letters: &[u8]| {
        let both = [place(2, 120, 0, 0), place(1, 120, 0x80, 0)].concat();
        start.clone().i32(&[2]).i32(&both).raw(letters).0
    };
    let small = bytes().i32(&[5, 5, 2, 0x300, 2]).f32(&[1.0, 1.0]);
    vec![
        (82, font.0),
        (37, i32s(&[4])),
        (22, i32s(&[24])),
        (24, i32s(&[0xFF])),
        (120, i32s(&[8, 2])),
        (83, one.clone().raw(b"a\xE0\0\0").i32(&[6, 7]).0),
        (22, i32s(&[1])),
        (84, one.raw(b"a\0\x31\x04").i32(&[6, 7]).0),
        (96, two(b"ab\0\0")),
        (97, two(b"a\0b\0")),
        (108, small.raw(b"ab\0\0").0),
    ]
}

fn every_wmf_record() -> Vec<u8> {
    let quarter = i16s(&[10, 30, 30, 60, 60, 60, 10, 10]);
    let copy = bytes().u32(&[0x00F0_0021]);
    let place = [20, 40, 5, 5];
    let font = bytes()
        .i16(&[-12, 5, 300, 300, 700])
        .raw(&[1, 1, 1, 204, 0, 0, 0, 0x22]);
    let box_and_text = bytes().i16(&[5, 5, 2, 6, 5, 5, 40, 20]);
    let records = [
        (0x0103, i16s(&[8])),
        (0x020B, i16s(&[0, 0])),
        (0x020C, i16s(&[100, 200])),
        (0x0410, i16s(&[1, 1, 1, 1])),
        (0x0149, i16s(&[8, 0])),
        (0x02FA, bytes().i16(&[2, 0, 0]).u32(&[0xFF]).0),
        (0x02FC, bytes().i16(&[0]).u32(&[0xFF00]).i16(&[0]).0),
        (0x06FF, vec![0; 20]),
        (0x012D, i16s(&[0])),
        (0x012D, i16s(&[1])),
        (0x001E, Vec::new()),
        (0x0416, i16s(&[95, 190, 0, 0])),
        (0x0415, i16s(&[30, 30, 20, 20])),
        (0x0220, i16s(&[1, 1])),
        (0x0214, i16s(&[5, 5])),
        (0x0213, i16s(&[50, 5])),
        (0x0324, i16s(&[3, 1, 2, 30, 4, 50, 60])),
        (0x0325, i16s(&[3, 1, 2, 30, 4, 50, 60])),
        (0x0106, i16s(&[2])),
        (0x0538, i16s(&[2, 2, 2, 1, 2, 30, 4, 50, 60, 7, 80])),
        (0x0418, i16s(&[40, 60, 10, 10])),
        (0x041B, i16s(&[40, 60, 10, 10])),
        (0x061C, i16s(&[6, 8, 40, 60, 10, 10])),
        (0x0817, quarter.clone()),
        (0x081A, quarter.clone()),
        (0x0830, quarter),
        (0x041F, bytes().u32(&[0xFF]).i16(&[9, 9]).0),
        (0x0127, i16s(&[-1])),
        // Without a region at that place, so that the layout draws the picture.
        (0x012C, i16s(&[0])),
        // Those after which a clip that is set is not followed.
        (0x020F, i16s(&[1, 1])),
        (0x020D, i16s(&[1, 1])),
        (0x020E, i16s(&[100, 200])),
        (0x0211, i16s(&[1, 1])),
        (0x0412, i16s(&[1, 1, 1, 1])),
        // A message to a PostScript printer that saves its clip.
        (0x0626, i16s(&[0x1001, 4, 0, 0])),
        (0x0102, i16s(&[1])),
        (0x0104, i16s(&[7])),
        (0x0201, bytes().u32(&[0xFFFF]).0),
        (0x061D, copy.clone().i16(&place).0),
        (0x0940, copy.clone().i16(&[0, 0, 0]).i16(&place).0),
        (0x0B41, copy.i16(&[0; 5]).i16(&place).0),
        (0x0A32, i16s(&[5, 5, 0, 2, 5, 5, 40, 20])),
        (0x02FB, font.raw(b"Arial\0").0),
        (0x012D, i16s(&[3])),
        (0x012E, i16s(&[24])),
        (0x0209, bytes().u32(&[0xFF]).0),
        (0x0108, i16s(&[1])),
        (0x020A, i16s(&[2, 8])),
        (0x0521, bytes().i16(&[3]).raw(b"a \xE0\0").i16(&[5, 5]).0),
        (0x0A32, box_and_text.raw(b"a\xE0").i16(&[6, 7]).0),
        (0x01F0, i16s(&[0])),
    ];
    wmf([0, 0, 200, 100], 1440, &records)
}

#[test]
fn the_seeds_hold_every_record() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds/metafile");
    for (name, picture) in [
        ("records.emf", every_emf_record()),
        ("records.wmf", every_wmf_record()),
    ] {
        let path = folder.join(name);
        // To write them anew: OFFICEWRIGHT_WRITE_SEEDS=1 cargo test -p officewright-metafile
        if std::env::var_os("OFFICEWRIGHT_WRITE_SEEDS").is_some() {
            std::fs::write(&path, &picture).expect("the folder of the seeds");
        }
        assert!(
            std::fs::read(&path).expect("a seed") == picture,
            "{name} is not what this test writes"
        );
        let read = Metafile::from_bytes(&picture, &Limits::default()).expect("a picture");
        // No record is damaged and every clip is followed; what is named is the mix.
        let named: Vec<_> = read.omissions().map(|what| what.to_string()).collect();
        assert_eq!(named, ["colours mixed with what lies under them"]);
        assert!(read.steps().len() > 20, "{} steps", read.steps().len());
    }
}
