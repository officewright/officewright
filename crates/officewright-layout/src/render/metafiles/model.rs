//! Random EMF and WMF pictures with clips, drawn by this crate and by a model of the device
//! ([`device`]) that is written from the specifications and knows nothing of the code it checks.
//! What the PDF holds of each picture is compared with the model at points of its shapes: nothing
//! that a clip hides is in it, nothing that shows is missing, and a picture is a grey box only for
//! a reason, and always for one that leaves it open what a clip hides.
//!
//! What it covers is what [`Op`] lists: clips by rectangles, regions, paths and texts of their own,
//! each way of joining them, moving them and saving them, every record that places what is drawn,
//! values that the specifications do not allow, and records that end early. What it does not: more
//! than 64 clips at one time, clips and shapes with curves, paths whose records are mixed with
//! others, texts of more than one letter, fonts that do not say where their ink is, frames of
//! another shape than the picture and crops of it; other tests have these. Of a WMF picture that
//! moves what it draws by a distance nothing gives it is compared only whether a clip that is set
//! after that hides it.

mod device;
mod records;

use std::collections::BTreeMap;

use officewright_pdf as pdf;

use super::tests::{bounds, ids, outline, painted};
use super::{Metafiles, Omission, Refused, left_out_of_it};
use crate::fonts::Fonts;
use crate::render::Drawn;
use crate::testing::{book, minimal};
use device::{
    At, Device, Figures, Ink, Matrix, Op, Own, SIZE, Seen, Shape, Unit, distance, uncovers,
};
use records::{BLUE, GREEN, emf_of, wmf_of};

/// Numbers that are the same on every run (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut number = self.0;
        number = (number ^ number >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        number = (number ^ number >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        number ^ number >> 31
    }

    /// One of `count` numbers from 0 on.
    fn below(&mut self, count: u32) -> u32 {
        (self.next() >> 32) as u32 % count
    }

    fn one_in(&mut self, count: u32) -> bool {
        self.below(count) == 0
    }

    fn between(&mut self, least: f64, most: f64) -> f64 {
        least + f64::from(self.below(1 << 20)) / f64::from(1 << 20) * (most - least)
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len() as u32) as usize]
    }
}

/// Makes the records of a picture. Their numbers are chosen by where they are on the device, so
/// that shapes and clips meet in the picture whatever its mapping is.
struct Maker {
    random: Random,
    device: Device,
    /// Whether the picture has values that the specifications do not allow, and records that the
    /// reader does not follow.
    odd: bool,
}

impl Maker {
    /// `point` of the device in the units of a record.
    fn unit(&self, point: At) -> Unit {
        let (x, y) = self.device.map().back(point);
        [self.whole(x), self.whole(y)]
    }

    fn whole(&self, number: f64) -> i32 {
        let most = if self.device.wmf { 32_000.0 } else { 1e6 };
        number.round().clamp(-most, most) as i32
    }

    fn point(&mut self) -> At {
        let mut side = || self.random.between(-15.0, SIZE + 15.0);
        (side(), side())
    }

    /// `count` points around a place, at most `reach` from it each way.
    fn points(&mut self, count: usize, reach: f64) -> Vec<Unit> {
        let (x, y) = self.point();
        let points = (0..count).map(|_| {
            let mut by = || self.random.between(-reach, reach);
            (x + by(), y + by())
        });
        let points: Vec<At> = points.collect();
        points.into_iter().map(|point| self.unit(point)).collect()
    }

    /// The corners of a box of up to `most` each way, the upper left one first, or for `odd` in
    /// another order.
    fn corners(&mut self, most: f64, odd: bool) -> [i32; 4] {
        let at = self.point();
        let (x, y) = self.device.map().back(at);
        let Matrix([a, b, c, d, ..]) = self.device.map();
        let mut half = |along: f64| self.random.between(5.0, most / 2.0) / along;
        // By a root, which is the same on every machine.
        let (across, down) = (half((a * a + b * b).sqrt()), half((c * c + d * d).sqrt()));
        let [mut left, mut right] = [x - across, x + across].map(|x| self.whole(x));
        let [mut top, mut bottom] = [y - down, y + down].map(|y| self.whole(y));
        let Matrix([page_x, _, _, page_y, ..]) = self.device.page();
        if (page_x < 0.0) != (odd && self.random.one_in(2)) {
            std::mem::swap(&mut left, &mut right);
        }
        if (page_y < 0.0) != (odd && self.random.one_in(2)) {
            std::mem::swap(&mut top, &mut bottom);
        }
        [left, top, right, bottom]
    }

    /// A length of about `length` on the device, in the units of a record.
    fn length(&self, length: f64) -> i32 {
        let (most, _) = self.device.map().scales();
        self.whole(length / most).max(1)
    }

    /// The next record, or none where the kind that was chosen does not fit.
    fn op(&mut self) -> Option<Op> {
        match self.random.below(20) {
            0..=8 => Some(self.shape()),
            9..=14 => self.clip(),
            15 | 16 => self.state(),
            _ => self.mapping(),
        }
    }

    fn shape(&mut self) -> Op {
        match self.random.below(4) {
            0 => {
                let reach = self.random.between(10.0, 60.0);
                Op::Fill(self.points(3, reach))
            }
            1 => {
                let odd = self.random.one_in(4);
                Op::Box(self.corners(90.0, odd))
            }
            2 => {
                let count = 2 + self.random.below(2) as usize;
                let width = self.random.between(0.0, 9.0);
                Op::Line(self.points(count, 60.0), self.length(width))
            }
            _ => {
                let at = self.point();
                let size = self.random.between(8.0, 20.0);
                let own = match self.random.below(8) {
                    0 | 1 => Own::Box(self.corners(120.0, false)),
                    2 if self.odd => Own::Box(self.corners(120.0, true)),
                    3 if self.odd && !self.device.wmf && self.random.one_in(2) => Own::Missing,
                    _ => Own::None,
                };
                Op::Letter {
                    at: self.unit(at),
                    size: self.length(size),
                    advanced: !self.device.wmf && self.random.one_in(2),
                    own,
                }
            }
        }
    }

    fn clip(&mut self) -> Option<Op> {
        let wmf = self.device.wmf;
        let most = 230.0;
        let kind = self.random.below(12);
        Some(match kind {
            0..=3 | 7 | 8 if wmf || kind < 4 => {
                let odd = self.random.one_in(6);
                Op::Intersect(self.corners(most, odd))
            }
            4 | 5 => {
                let odd = self.odd && self.random.one_in(3);
                Op::Exclude(self.corners(90.0, odd))
            }
            6 => {
                let (from, by) = (self.device.map(), self.random.between(0.0, 60.0));
                let turn = self
                    .random
                    .of(&[(1.0, 0.0), (-0.6, 0.8), (0.0, -1.0), (0.8, 0.6)]);
                let start = from.of((0.0, 0.0));
                Op::OffsetClip(self.unit((start.0 + turn.0 * by, start.1 + turn.1 * by)))
            }
            7 | 8 => {
                let mode = self.region_mode();
                let count = 3 + self.random.below(3) as usize;
                let none = self.odd && self.random.one_in(6);
                Op::ClipPath {
                    figure: self.points(if none { 0 } else { count }, 110.0),
                    winding: self.random.one_in(3),
                    mode,
                }
            }
            9 if !wmf || self.odd => {
                let count = 1 + self.random.below(3) as usize;
                let boxes = (0..if wmf { 1 } else { count }).map(|_| {
                    let (x, y) = self.point();
                    let mut size = || self.random.between(20.0, 180.0);
                    let sides = [x, y, x + size(), y + size()];
                    sides.map(|side| side.round() as i32)
                });
                let boxes: Vec<[i32; 4]> = boxes.collect();
                let all = 16 * boxes.len() as i32;
                let mut header = [32, 1, all];
                if self.odd && self.random.one_in(2) {
                    header = self
                        .random
                        .of(&[[36, 1, all], [0, 1, all], [32, 2, all], [32, 1, 8]]);
                } else if self.random.one_in(4) {
                    header[2] = 0;
                }
                Op::Region {
                    boxes,
                    mode: self.region_mode(),
                    header,
                }
            }
            10 if !wmf => Op::MetaRegion,
            _ => {
                let none = self.odd && !wmf && self.random.one_in(4);
                Op::NoRegion(if none {
                    self.random.of(&[0, 1, 2, 4])
                } else {
                    5
                })
            }
        })
    }

    fn region_mode(&mut self) -> u32 {
        match self.random.below(12) {
            0..=5 => 1,
            6 | 7 => 4,
            8 | 9 => 5,
            _ if self.odd => self.random.of(&[0, 2, 3, 6]),
            _ => 1,
        }
    }

    fn state(&mut self) -> Option<Op> {
        let count = self.device.saved.len() as i32;
        if self.odd && self.random.one_in(5) {
            return Some(Op::Restore(self.random.of(&[0, 1, 2, -count - 1])));
        }
        if count == 0 || self.random.one_in(2) {
            return Some(Op::Save);
        }
        let index = 1 + self.random.below(count as u32) as i32;
        Some(Op::Restore(if self.device.wmf && self.random.one_in(3) {
            index
        } else {
            -index
        }))
    }

    fn mapping(&mut self) -> Option<Op> {
        let wmf = self.device.wmf;
        if self.odd && self.random.one_in(4) {
            return Some(self.odd_mapping());
        }
        // An unknown device moves everything against the clips there are.
        let free = !wmf || !self.device.has_clip() || self.odd && self.random.one_in(2);
        let takes = self.device.takes_extents();
        let shift = |random: &mut Random| random.between(-40.0, 40.0).round() as i32;
        let kind = self.random.below(12);
        Some(match kind {
            0 => Op::WindowOrigin(self.shifted()),
            2 => {
                let mut side = || self.random.of(&[-400, -150, 100, 150, 200, 250, 400, 700]);
                Op::WindowExtent([side(), side()])
            }
            3 | 11 => {
                let mut part = || self.random.of(&[1, 2, 3, 4, -3]);
                let by = [part(), part(), part(), part()];
                if free && self.random.one_in(3) {
                    Op::ScaleViewport(by)
                } else {
                    Op::ScaleWindow(by)
                }
            }
            1 | 4 if free => {
                let mode = if takes || self.random.one_in(2) {
                    self.random.of(&[1, 2, 4, 5, 6, 7, 7, 8, 8, 8])
                } else {
                    8
                };
                if wmf && !self.device.is_placed() {
                    return None;
                }
                Op::MapMode(mode)
            }
            5 if free => Op::ViewportOrigin([shift(&mut self.random), shift(&mut self.random)]),
            6 if free => {
                let mut side = || self.random.of(&[-200, 100, 150, 200, 200, 300]);
                Op::ViewportExtent([side(), side()])
            }
            5 | 6 if !takes => return None,
            7..=9 if wmf && free => {
                let by = [shift(&mut self.random), shift(&mut self.random)];
                if self.random.one_in(3) {
                    Op::OffsetViewport(by)
                } else {
                    Op::OffsetWindow(by)
                }
            }
            7..=9 if !wmf => {
                let matrix = self.matrix();
                match self.random.below(6) {
                    0 => Op::Modify(matrix, 1),
                    1 => Op::Modify(matrix, 2),
                    2 => Op::Modify(matrix, 3),
                    3 => Op::Modify(matrix, 4),
                    _ => Op::World(matrix),
                }
            }
            10 => Op::Escape(self.random.of(&[0x1000, 0x1001, 0x1002, 15])),
            _ => Op::Layout(self.random.of(&[0, 8])),
        })
    }

    /// An origin of the window up to a quarter of the picture from the one that is there.
    fn shifted(&mut self) -> Unit {
        let (x, y) = self.device.page().back((SIZE / 2.0, SIZE / 2.0));
        let (left, top) = self.device.page().back((0.0, 0.0));
        let mut part = || self.random.between(-0.5, 0.5);
        let (across, down) = (part(), part());
        [
            self.whole(left + (x - left) * across),
            self.whole(top + (y - top) * down),
        ]
    }

    /// A transformation: a turn, a scale, a mirror or a shear, and a shift.
    fn matrix(&mut self) -> [f32; 6] {
        let [a, b, c, d] = self.random.of(&[
            [1.0, 0.0, 0.0, 1.0],
            [0.8, 0.6, -0.6, 0.8],
            [0.6, -0.8, 0.8, 0.6],
            [-4.371_139e-8, 1.0, -1.0, -4.371_139e-8],
            [1.5, 0.0, 0.0, 0.75],
            [1.0, 0.0, 0.0, -1.0],
            [0.5, 0.25, 0.0, 1.0],
        ]);
        let mut shift = || self.random.below(80) as f32 - 40.0;
        [a, b, c, d, shift(), shift()]
    }

    /// A value that no record of its kind can have, or a record that ends early.
    fn odd_mapping(&mut self) -> Op {
        let wmf = self.device.wmf;
        let short: &[u32] = if wmf {
            &[
                0x020B, 0x020C, 0x020D, 0x020E, 0x020F, 0x0211, 0x0410, 0x0412, 0x0103, 0x0127,
                0x0149, 0x0220, 0x0415, 0x0416, 0x012C,
            ]
        } else {
            &[
                9, 10, 11, 12, 17, 31, 32, 34, 35, 36, 115, 26, 29, 30, 67, 75,
            ]
        };
        let nothing = self.random.of(&[[0, 100], [100, 0], [0, 0]]);
        match self.random.below(8) {
            0 => Op::Short(self.random.of(short)),
            1 if !self.device.takes_extents() => Op::MapMode(8),
            1 | 2 if self.random.one_in(2) => Op::WindowExtent(nothing),
            1 | 2 => Op::ViewportExtent(nothing),
            3 => {
                let mut by = [2, 1, 1, 2];
                by[self.random.below(4) as usize] = 0;
                if self.random.one_in(2) {
                    Op::ScaleWindow(by)
                } else {
                    Op::ScaleViewport(by)
                }
            }
            4 => Op::MapMode(self.random.of(&[0, 9, 0xFFFF])),
            5 => Op::Layout(self.random.of(&[1, 2, 4, 9])),
            6 if !wmf => {
                let singular = self.random.of(&[
                    [0.0; 6],
                    [1.0, 2.0, 2.0, 4.0, 0.0, 0.0],
                    [f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0, 1.0, f32::INFINITY, 0.0],
                ]);
                match self.random.below(3) {
                    0 => Op::World(singular),
                    1 => Op::Modify(singular, 2),
                    _ => Op::Modify(self.matrix(), 5),
                }
            }
            _ => Op::Layout(0),
        }
    }
}

/// A picture: its records, its file and what the model says of it.
struct Picture {
    ops: Vec<Op>,
    file: Vec<u8>,
    device: Device,
    random: Random,
}

/// Picture `seed`, the same one on every run.
fn picture(seed: u64, wmf: bool) -> Picture {
    let mut random = Random(seed << 1 | u64::from(wmf));
    // One in four WMF pictures has no header that places it.
    let placed = !wmf || !random.one_in(4);
    let odd = random.one_in(3);
    let mut maker = Maker {
        device: if wmf {
            Device::wmf(placed)
        } else {
            Device::emf()
        },
        random,
        odd,
    };
    let count = 5 + maker.random.below(12) as usize;
    let first = maker.random.below(4) as usize;
    let mut ops = Vec::new();
    if !wmf && maker.random.one_in(2) {
        // As most real pictures begin.
        ops.push(Op::MapMode(maker.random.of(&[7, 8, 8])));
        let window = maker.random.of(&[[200, 200], [300, 100], [-90, 400]]);
        ops.push(Op::WindowExtent(window));
        let viewport = maker.random.of(&[[200, 200], [150, 250]]);
        ops.push(Op::ViewportExtent(viewport));
    } else if wmf && placed && maker.random.one_in(4) {
        // With extents that are not those of the header.
        ops.push(Op::MapMode(maker.random.of(&[1, 2, 7])));
        ops.push(Op::MapMode(8));
    }
    ops.iter().for_each(|op| maker.device.play(op));
    while ops.len() < count {
        let op = if !placed && ops.len() == first {
            // Its first window is the picture.
            Some(Op::WindowExtent([200, 200]))
        } else {
            maker.op()
        };
        let Some(op) = op else {
            continue;
        };
        if !placed && ops.len() < first && matches!(op, Op::WindowExtent(_) | Op::MapMode(_)) {
            continue;
        }
        maker.device.play(&op);
        ops.push(op);
    }
    Picture {
        file: if wmf {
            wmf_of(&ops, placed)
        } else {
            emf_of(&ops)
        },
        ops,
        device: maker.device,
        random: maker.random,
    }
}

/// Something that the PDF holds, in the units of the device.
enum Held {
    Fill(Figures),
    /// The parts of a line, and how wide it is.
    Line(Vec<Vec<At>>, f64),
    Letter,
}

/// An item of the PDF with the clips it is in.
struct Item {
    held: Held,
    clips: Vec<Figures>,
}

/// The figures of a path of the PDF.
fn figures(path: &pdf::GraphicsPath) -> Figures {
    let mut all: Vec<Vec<At>> = Vec::new();
    let mut numbers = Vec::new();
    let text = outline(path);
    for word in text.split_whitespace() {
        // The page has its origin below.
        let at = |n: usize| (numbers[n], SIZE - numbers[n + 1]);
        match word {
            "m" => all.push(vec![at(0)]),
            "l" => all.last_mut().expect("a start").push(at(0)),
            "re" => {
                let ((x, y), (width, down)) = (at(0), at(2));
                let height = SIZE - down;
                all.push(vec![
                    (x, y),
                    (x + width, y),
                    (x + width, y - height),
                    (x, y - height),
                ]);
            }
            "h" => {}
            number => {
                let number: f64 = number.parse().expect("a number: there are no curves");
                numbers.push(number);
                continue;
            }
        }
        numbers.clear();
    }
    Figures {
        all,
        winding: path.fill_rule() == pdf::FillRule::Nonzero,
    }
}

/// What the PDF holds of each shape, by its number.
fn items(drawn: Vec<Drawn>) -> BTreeMap<u8, Vec<Item>> {
    let mut items: BTreeMap<u8, Vec<Item>> = BTreeMap::new();
    let mut clips: Vec<Figures> = Vec::new();
    for item in drawn {
        let (color, held) = match item {
            Drawn::PushClip(path) => {
                clips.push(figures(&path));
                continue;
            }
            Drawn::PopClip => {
                clips.pop();
                continue;
            }
            Drawn::Fill(path, color) => (color, Held::Fill(figures(&path))),
            Drawn::Stroke(path, stroke) => (
                stroke.color(),
                Held::Line(figures(&path).all, stroke.width().0),
            ),
            Drawn::Glyphs(run) => (run.color(), Held::Letter),
            _ => panic!("a picture draws paths and text only"),
        };
        assert_eq!((color.green(), color.blue()), (GREEN, BLUE));
        let clips = clips.clone();
        let item = Item { held, clips };
        items.entry(color.red()).or_default().push(item);
    }
    items
}

/// How far a point may be off: the last pixel of a box, which GDI leaves out, and the rounding.
const OFF: f64 = 2.5;

/// What was found of the shapes that stand where the model says.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Count {
    /// Those a clip hides, none of which is in the PDF; those it leaves whole; those it cuts.
    hidden: usize,
    whole: usize,
    cut: usize,
}

/// Whether an item holds a point of its shape.
type Found = dyn Fn(&Item, At) -> bool;

/// Whether `figures` hold `p`, their edge included.
fn holds(figures: &Figures, p: At) -> bool {
    figures.hold(p) || figures.edge_distance(p) < 0.01
}

/// How far `p` is from the nearest of these lines.
fn from_lines<'l>(lines: impl IntoIterator<Item = &'l Vec<At>>, p: At) -> f64 {
    let parts = lines.into_iter().flat_map(|line| line.windows(2));
    let far = parts.map(|part| distance(p, part[0], part[1]));
    far.fold(f64::INFINITY, f64::min)
}

/// `along` from `a` to `b`.
fn between(a: At, b: At, along: f64) -> At {
    (a.0 + along * (b.0 - a.0), a.1 + along * (b.1 - a.1))
}

/// The box around the ink of a shape.
fn around(ink: &Ink) -> (At, At) {
    let (all, by) = match ink {
        Ink::Fill(figures) => (figures.around(), 0.0),
        Ink::Line(points, (_, most)) => (Figures::one(points.clone()).around(), most * 0.75),
        Ink::Letter(at, reach) => ((*at, *at), *reach),
    };
    let ((left, top), (right, bottom)) = all;
    ((left - by, top - by), (right + by, bottom + by))
}

/// Compares `shape` with what the PDF holds of it.
fn compare(
    shape: &Shape,
    held: &[Item],
    random: &mut Random,
    count: &mut Count,
) -> Result<(), String> {
    const HIDDEN: &str = "a clip hides it, and the PDF holds it";
    const ELSEWHERE: &str = "the PDF holds it where it is not";
    const LOST: &str = "it shows, and the PDF does not hold it";
    let is = |p: At, margin: f64, what: Seen| shape.at(p, margin) == what;
    let fail = |why: &str, p: At| Err(format!("{why} at {:.1}, {:.1}: {:?}", p.0, p.1, shape.ink));
    let (least, most) = around(&shape.ink);
    let middle = between(least, most, 0.5);
    let reach = (most.0 - middle.0).hypot(most.1 - middle.1);
    if is(middle, reach, Seen::HIDDEN) {
        count.hidden += 1;
        return if held.is_empty() {
            Ok(())
        } else {
            fail(HIDDEN, middle)
        };
    }
    // Where it is, nothing says.
    if shape.adrift {
        return Ok(());
    }
    // Points of the shape, how near they may be to its own edge and to that of a clip, and whether
    // an item holds one.
    let mut points: Vec<At> = Vec::new();
    let mut margin = OFF;
    let mut found: Box<Found> = Box::new(|_, _| true);
    match &shape.ink {
        Ink::Fill(raw) => {
            for item in held {
                let Held::Fill(figures) = &item.held else {
                    return fail(ELSEWHERE, middle);
                };
                for (a, b) in figures.edges() {
                    for p in [a, between(a, b, 0.5)] {
                        if is(p, 1.0, Seen::HIDDEN) {
                            return fail(HIDDEN, p);
                        }
                        if !raw.hold(p) && raw.edge_distance(p) > 1.0 {
                            return fail(ELSEWHERE, p);
                        }
                    }
                }
            }
            let corners = &raw.all[0];
            for _ in 0..16 {
                let side = random.below(corners.len() as u32) as usize;
                let edge = (corners[side], corners[(side + 1) % corners.len()]);
                let far = corners[(side + 2) % corners.len()];
                let on_edge = between(edge.0, edge.1, random.between(0.0, 1.0));
                let p = between(far, on_edge, random.between(0.0, 1.0).sqrt());
                let inside = |item: &Item| matches!(&item.held, Held::Fill(all) if all.hold(p));
                if held.iter().any(inside) && is(p, 1.0, Seen::HIDDEN) {
                    return fail(HIDDEN, p);
                }
                if raw.edge_distance(p) > OFF {
                    points.push(p);
                }
            }
            found = Box::new(|item, p| matches!(&item.held, Held::Fill(all) if holds(all, p)));
        }
        Ink::Line(raw, (least, most)) => {
            for item in held {
                let Held::Line(lines, width) = &item.held else {
                    return fail(ELSEWHERE, middle);
                };
                // GDI draws no line thinner than a pixel.
                if *width < least - 0.01 || *width > most.max(1.0) + 0.01 {
                    return Err(format!("a line {width} wide: {:?}", shape.ink));
                }
                for part in lines.iter().flat_map(|line| line.windows(2)) {
                    for along in [0.0, 0.5, 1.0] {
                        let p = between(part[0], part[1], along);
                        // Its end is up to half of its width past the edge, and 1.4 times that
                        // where it is square.
                        if is(p, width * 0.75 + 1.0, Seen::HIDDEN) {
                            return fail(HIDDEN, p);
                        }
                        if from_lines([raw], p) > 1.0 {
                            return fail(ELSEWHERE, p);
                        }
                    }
                }
            }
            for part in raw.windows(2) {
                let along = (0..6).map(|_| random.between(0.0, 1.0));
                points.extend(along.map(|along| between(part[0], part[1], along)));
            }
            found = Box::new(
                |item, p| matches!(&item.held, Held::Line(lines, _) if from_lines(lines, p) < 1.0),
            );
        }
        Ink::Letter(at, reach) => {
            points.push(*at);
            margin = *reach;
        }
    }
    let (mut shown, mut hidden) = (false, false);
    for &p in &points {
        if is(p, margin, Seen::OPEN) {
            return fail("nothing says whether it shows, and the picture is drawn", p);
        }
        hidden |= is(p, margin, Seen::HIDDEN);
        if is(p, margin, Seen::SHOWN) {
            shown = true;
            let whole = |item: &Item| item.clips.iter().all(|clip| holds(clip, p));
            if !held.iter().any(|item| found(item, p) && whole(item)) {
                return fail(LOST, p);
            }
        }
    }
    count.whole += usize::from(shown && !hidden);
    count.cut += usize::from(shown && hidden);
    Ok(())
}

/// Whether the outline of a clip that is no upright rectangle may run through `shape`.
fn is_crossed(shape: &Shape) -> bool {
    // A letter takes the room of its line.
    let by = match &shape.ink {
        Ink::Letter(_, reach) => reach / 2.0 + 1.0,
        _ => 1.0,
    };
    let (least, most) = around(&shape.ink);
    let sides = [(least.0 - by, most.0 + by), (least.1 - by, most.1 + by)];
    shape.outlines().into_iter().any(|(a, b)| {
        let (mut from, mut to) = (0.0_f64, 1.0_f64);
        for ((start, end), (least, most)) in [(a.0, b.0), (a.1, b.1)].into_iter().zip(sides) {
            if start == end {
                if start < least || start > most {
                    return false;
                }
                continue;
            }
            let (first, last) = (
                (least - start) / (end - start),
                (most - start) / (end - start),
            );
            from = from.max(first.min(last));
            to = to.min(first.max(last));
        }
        from <= to
    })
}

/// How a picture came out.
enum Outcome {
    Drawn(Count),
    /// For this reason.
    GreyBox(&'static str),
    /// Without a clip, after a value that no record can have: what it looks like is open.
    Anywhere,
}

/// Draws a picture and compares it with what the model says of it.
fn check(picture: Picture) -> Result<Outcome, String> {
    let Picture {
        file,
        device,
        mut random,
        ..
    } = picture;
    let book = book(vec![minimal()]);
    let frame = bounds(0.0, 0.0, SIZE, SIZE);
    let [id] = ids();
    let mut metafiles = Metafiles::default();
    let (drawn, notes) = painted(
        &mut Fonts::new(&book),
        &mut metafiles,
        id,
        &file,
        (frame, frame),
    );
    let says = |message: String| notes.contains(&message);
    let must = device.must.or(device.doubt.filter(|_| device.clipped));
    if device.doubt.is_some() && must.is_none() {
        return Ok(Outcome::Anywhere);
    }
    let Some(drawn) = drawn else {
        let named = says(left_out_of_it(Omission::Clips));
        let why = if named {
            let uncovered = || uncovers(&device.moved).then_some("a clip whose edge is not known");
            must.or(device.may.first().copied()).or_else(uncovered)
        } else if says(left_out_of_it(Omission::Text)) {
            (device.mirrors || must.is_some()).then_some("a mirrored text")
        } else if must.is_some() {
            None
        } else if says(Refused::Clip.message()) {
            let crossed = device.shapes.iter().any(is_crossed);
            crossed.then_some("a shape that a clip of another form may cut")
        } else {
            None
        };
        return match why {
            Some(why) => Ok(Outcome::GreyBox(why)),
            None => Err(format!("a grey box for no reason: {notes:?}, {must:?}")),
        };
    };
    let mut items = items(drawn);
    let mut count = Count::default();
    let mut all = device.shapes.iter().zip(1..).map(|(shape, number)| {
        let held = items.remove(&number).unwrap_or_default();
        compare(shape, &held, &mut random, &mut count)
            .map_err(|why| format!("shape {number}: {why}"))
    });
    let compared = all.try_for_each(|compared| compared);
    drop(all);
    match (compared, must) {
        (Ok(()), None) => Ok(Outcome::Drawn(count)),
        (Ok(()), Some(must)) => Err(format!("drawn in spite of {must}")),
        (Err(why), None) => Err(why),
        (Err(why), Some(must)) => Err(format!("{why}; drawn in spite of {must}")),
    }
}

/// How many pictures of each format are compared: enough for each of the reasons below to come, and
/// several times those that found each fault put into the reader on purpose.
const PICTURES: u64 = 1500;

/// The pictures of a format: how many are drawn and what of their shapes, how many are not
/// compared, and how many are grey boxes and why.
fn compare_all(wmf: bool) -> (usize, Count, usize, BTreeMap<&'static str, usize>) {
    let (mut drawn, mut all, mut anywhere) = (0, Count::default(), 0);
    let mut boxes = BTreeMap::new();
    for seed in 0..PICTURES {
        let picture = picture(seed, wmf);
        let ops = picture.ops.clone();
        match check(picture) {
            Ok(Outcome::Drawn(count)) => {
                drawn += 1;
                all.hidden += count.hidden;
                all.whole += count.whole;
                all.cut += count.cut;
            }
            Ok(Outcome::Anywhere) => anywhere += 1,
            Ok(Outcome::GreyBox(why)) => *boxes.entry(why).or_default() += 1,
            Err(why) => {
                let kind = if wmf { "WMF" } else { "EMF" };
                let ops: Vec<String> = ops.iter().map(|op| format!("{op:?}")).collect();
                panic!("{kind} picture {seed}: {why}\n{}", ops.join("\n"));
            }
        }
    }
    (drawn, all, anywhere, boxes)
}

/// The reasons for a grey box that the pictures of both formats give, and those of one alone.
const REASONS: [&str; 11] = [
    "a box cut out whose corners are in another order",
    "a clip that ends early",
    "a clip whose edge is not known",
    "a layout other than from left to right",
    "a mapping mode that there is none of",
    "a record that ends early",
    "a scale of nothing",
    "a shape that a clip of another form may cut",
    "a state that was not saved",
    "a text cut to a box whose corners are in another order",
    "an extent of nothing",
];
const EMF_REASONS: [&str; 11] = [
    "a clip by a path that is not there",
    "a mirrored text",
    "a path cut out by the winding rule",
    "a region with another header",
    "a state by a number that is not below 0",
    "a text cut to a box that is not there",
    "a transformation that leaves nothing",
    "a way to change the transformation that there is none of",
    "a way to join clips that there is none of",
    "clips joined out of several areas",
    "no region joined with the clip",
];
const WMF_REASONS: [&str; 10] = [
    "a box on a device whose axes are not known",
    "a clip moved where the picture's edge is not known",
    "a mapping mode of an unknown device",
    "a region of a WMF picture",
    "a viewport of an unknown device",
    "a viewport that mirrors a WMF picture",
    "a window moved by units that two documents name differently",
    "a window of an unknown scale",
    "a window scaled around an unknown point",
    "a window that moves by an unknown distance",
];

#[test]
fn random_pictures_show_what_a_model_of_the_device_shows() {
    for (wmf, own) in [(false, &EMF_REASONS[..]), (true, &WMF_REASONS[..])] {
        let (drawn, count, anywhere, boxes) = compare_all(wmf);
        // Every reason comes, and most pictures have none, so that a reader that made each a grey
        // box, or one that hid or showed every shape, would not pass.
        let mut reasons = [&REASONS, own].concat();
        reasons.sort_unstable();
        assert_eq!(boxes.keys().copied().collect::<Vec<_>>(), reasons);
        let pictures = PICTURES as usize;
        assert_eq!(drawn + anywhere + boxes.values().sum::<usize>(), pictures);
        assert!(drawn >= pictures / 2, "{drawn}");
        let Count { hidden, whole, cut } = count;
        assert!(hidden > 800 && whole > 500 && cut > 250, "{count:?}");
    }
}
