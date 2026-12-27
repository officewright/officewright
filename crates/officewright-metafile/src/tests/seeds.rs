//! The fuzz seeds of the target `metafile`: one picture of each format with every record the
//! reader knows.

use std::path::Path;

use super::{bytes, emf, i16s, i32s, wmf};
use crate::{Limits, Metafile};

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
        (30, i32s(&[0, 0, 190, 95])),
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
    records.extend([empty(28), (34, i32s(&[-1]))]);
    records.extend([
        (75, bytes().i32(&[64, 5]).raw(&region).0),
        (71, bytes().i32(&bounds).i32(&[64, 2]).raw(&region).0),
        (74, bytes().i32(&bounds).i32(&[64]).raw(&region).0),
        (75, i32s(&[0, 5])),
        (20, i32s(&[7])),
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

fn every_wmf_record() -> Vec<u8> {
    let quarter = i16s(&[10, 30, 30, 60, 60, 60, 10, 10]);
    let copy = bytes().u32(&[0x00F0_0021]);
    let place = [20, 40, 5, 5];
    let records = [
        (0x0103, i16s(&[8])),
        (0x020B, i16s(&[0, 0])),
        (0x020C, i16s(&[100, 200])),
        (0x020F, i16s(&[1, 1])),
        (0x0410, i16s(&[1, 1, 1, 1])),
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
        (0x012C, i16s(&[2])),
        (0x0104, i16s(&[7])),
        (0x0201, bytes().u32(&[0xFFFF]).0),
        (0x061D, copy.clone().i16(&place).0),
        (0x0940, copy.clone().i16(&[0, 0, 0]).i16(&place).0),
        (0x0B41, copy.i16(&[0; 5]).i16(&place).0),
        (0x0A32, i16s(&[5, 5, 0, 2, 5, 5, 40, 20])),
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
        // No record is damaged; what is named are the mix and the clip that is not read.
        let named: Vec<_> = read.omissions().map(|what| what.to_string()).collect();
        let mixed = "colours mixed with what lies under them";
        let clips = "clips joined out of several areas";
        assert_eq!(
            named,
            if name == "records.emf" {
                vec![mixed]
            } else {
                vec![clips, mixed]
            }
        );
        assert!(read.steps().len() > 20, "{} steps", read.steps().len());
    }
}
