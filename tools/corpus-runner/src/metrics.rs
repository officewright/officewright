//! The render metrics of one document, our PDF against Word's reference: page counts, text,
//! line endings, word positions, page breaks and the SSIM of every page.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};

use crate::align;
use crate::geometry::{Geometry, Page};
use crate::raster::{self, Grey};
use crate::ssim;
use crate::text;

/// The distance, in points, of a word that is on another page than in Word's rendering:
/// more than any position criterion allows.
pub const OFF_PAGE: f64 = 1000.0;

/// The resolution of the reference rasters, and of ours.
const DPI: &str = "110";

/// The metrics of one document; fractions are 1 when there is nothing to count.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scores {
    pub pages: usize,
    pub ref_pages: usize,
    /// Per page, the Levenshtein similarity of the normalised text; the mean over the pages
    /// of the longer side, a page missing on one side scoring 0.
    pub text_score: f64,
    /// Reference lines whose first and last words begin and end one of our lines.
    pub lines: usize,
    pub lines_agreeing: usize,
    pub line_agreement: f64,
    /// Reference words, and those matched to ours in order by their text.
    pub words: usize,
    pub words_matched: usize,
    /// Differences of the matched words' left edges (dx) and bottoms (dy), in points. The
    /// bottom is the descent's side for text set upright only; turned text, which the layout
    /// reports as unsupported, has its bottom on another side.
    pub dx_median: Option<f64>,
    pub dx_p95: Option<f64>,
    pub dy_median: Option<f64>,
    pub dy_p95: Option<f64>,
    /// Word's page breaks (the first word of each page after the first), and those before
    /// which we break a page too.
    pub page_breaks: usize,
    pub page_breaks_agreeing: usize,
    pub page_break_agreement: Option<f64>,
    /// SSIM per page of the longer side, a page missing on one side scoring 0.
    pub ssim: Vec<f64>,
    pub ssim_mean: f64,
    pub ssim_min: f64,
    /// `qpdf --check` passed without warnings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_valid: Option<bool>,
    /// The fonts our PDF uses without embedding them, as `pdffonts` lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fonts_not_embedded: Option<Vec<String>>,
    /// The fonts Word used, from the reference's `formatting.json`; `(unresolved)` for a
    /// theme font make-reference.ps1 could not name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_fonts: Option<Vec<String>>,
    /// Whether `word_fonts` holds every font Word used: the export read the runs of
    /// formatting and was not cut short. Otherwise it lacks the runs, which leaves only the
    /// font of each paragraph's first character, or the paragraphs after its time budget ran
    /// out, so other fonts may be missing. A report written before this field existed counts
    /// as not complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_fonts_complete: Option<bool>,
    /// The characters of Word's text per font, from the runs that `word_text_fonts` takes
    /// its fonts from, in all the stories the export holds, those no page shows among
    /// them; `(unresolved)` for a font without a name. `None` unless the export holds the
    /// runs of every paragraph with text: a paragraph's first character says nothing of
    /// how much of it a font sets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_font_characters: Option<BTreeMap<String, u64>>,
    /// The fonts of Word's text, by the story they are in (`main`, `footnotes`,
    /// `primary-header`, ...): those of its runs of two or more characters, paragraph
    /// marks left out, or without the runs, of each first character of a paragraph with
    /// text. A run of one character can name a font Word does not draw it in, for it
    /// gives the characters of a `w:sym` their run's font, and a character that shows
    /// nothing (a soft hyphen inside a line) draws no font.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word_text_fonts: Option<BTreeMap<String, Vec<String>>>,
    /// The fonts our PDF embeds, as `pdffonts` names them, without their subset tags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_fonts: Option<Vec<String>>,
}

impl Scores {
    /// Sets the fonts Word used, and whether they are all of them, from the reference's
    /// formatting export; leaves both unset for a reference without one.
    pub fn read_word_fonts(&mut self, reference: &Path) -> Result<(), String> {
        if let Some(fonts) = word_fonts(reference)? {
            self.word_fonts = Some(fonts.all);
            self.word_fonts_complete = Some(fonts.complete);
            self.word_font_characters = fonts.characters;
            self.word_text_fonts = Some(fonts.text);
        }
        Ok(())
    }
}

/// The pages of one rendering: its words with their boxes, and its 110 dpi grey rasters.
#[derive(Debug)]
pub struct Rendering {
    pub geometry: Geometry,
    pub rasters: Vec<Grey>,
}

impl Rendering {
    /// A reference folder of `tests/corpus/reference/`: `geometry.json` and
    /// `page-001.png`, `page-002.png` and so on, one per page.
    pub fn reference(folder: &Path) -> Result<Self, String> {
        let read = |name: &str| {
            std::fs::read(folder.join(name))
                .map_err(|error| format!("{}: {error}", folder.join(name).display()))
        };
        let json = read("geometry.json")?;
        let geometry = Geometry::from_reference(&String::from_utf8_lossy(&json))?;
        let rasters = (1..=geometry.pages.len())
            .map(|page| {
                let name = format!("page-{page:03}.png");
                raster::read_png(&read(&name)?).map_err(|error| format!("{name}: {error}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Rendering { geometry, rasters })
    }

    /// A PDF, through `pdftotext -bbox-layout` and `pdftoppm -gray -r 110`, as the
    /// references were made.
    pub fn pdf(pdf: &Path) -> Result<Self, String> {
        let bbox = tool(
            Command::new("pdftotext")
                .arg("-bbox-layout")
                .arg(pdf)
                .arg("-"),
        )?;
        let geometry = Geometry::from_bbox(&String::from_utf8_lossy(&bbox))?;
        let folder = Scratch::new()?;
        let prefix = folder.path.join("page");
        tool(
            Command::new("pdftoppm")
                .args(["-gray", "-r", DPI])
                .arg(pdf)
                .arg(&prefix),
        )?;
        // pdftoppm numbers the pages page-1.pgm or page-01.pgm, after the page count.
        let mut pages: Vec<(usize, PathBuf)> = std::fs::read_dir(&folder.path)
            .map_err(|error| format!("{}: {error}", folder.path.display()))?
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let number = name
                    .strip_prefix("page-")?
                    .strip_suffix(".pgm")?
                    .parse()
                    .ok()?;
                Some((number, entry.path()))
            })
            .collect();
        pages.sort();
        let rasters = pages
            .iter()
            .map(|(_, path)| {
                let data =
                    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
                raster::read_pgm(&data)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Rendering { geometry, rasters })
    }
}

/// Runs a poppler tool and returns what it printed.
fn tool(command: &mut Command) -> Result<Vec<u8>, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command
        .output()
        .map_err(|error| format!("cannot run {program}: {error} (poppler-utils)"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{program} failed: {}", stderr.trim()));
    }
    Ok(output.stdout)
}

/// A temporary folder, removed when dropped.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    /// A new, empty folder: one left by a killed run with the same process id is skipped,
    /// so its files cannot be read as ours.
    fn new() -> Result<Self, String> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "corpus-runner-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Scratch { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("{}: {error}", path.display())),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Failing to remove a temporary folder loses nothing.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A word of a rendering in reading order: its page, its line (numbered through the
/// document), whether it begins its page or begins or ends its line, and its edges.
struct Placed {
    page: usize,
    line: usize,
    first_on_page: bool,
    first: bool,
    last: bool,
    x: f64,
    y: f64,
    text: String,
}

fn placed(pages: &[Page]) -> Vec<Placed> {
    let mut out = Vec::new();
    let mut line_number = 0;
    for (page, content) in pages.iter().enumerate() {
        let mut first_on_page = true;
        for line in &content.lines {
            let count = line.words.len();
            for (index, word) in line.words.iter().enumerate() {
                out.push(Placed {
                    page,
                    line: line_number,
                    first_on_page,
                    first: index == 0,
                    last: index + 1 == count,
                    x: word.x_min,
                    // The bottom: the top moves with the ascent the PDF gives the font (#491).
                    y: word.y_max,
                    text: text::normalise(&word.text),
                });
                first_on_page = false;
            }
            line_number += 1;
        }
    }
    out
}

fn page_text(page: Option<&Page>) -> Option<String> {
    let page = page?;
    let words: Vec<&str> = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter().map(|word| word.text.as_str()))
        .collect();
    Some(text::normalise(&words.join(" ")))
}

/// Our rendering against the reference.
pub fn score(ours: &Rendering, reference: &Rendering) -> Scores {
    let (pages, ref_pages) = (ours.geometry.pages.len(), reference.geometry.pages.len());
    let longer = pages.max(ref_pages);

    let text_score = mean((0..longer).map(|page| {
        match (
            page_text(reference.geometry.pages.get(page)),
            page_text(ours.geometry.pages.get(page)),
        ) {
            (Some(a), Some(b)) => text::similarity(&a, &b),
            _ => 0.0,
        }
    }));

    let theirs = placed(&reference.geometry.pages);
    let mine = placed(&ours.geometry.pages);
    let theirs_text: Vec<&str> = theirs.iter().map(|word| word.text.as_str()).collect();
    let mine_text: Vec<&str> = mine.iter().map(|word| word.text.as_str()).collect();
    let mut matched: Vec<Option<&Placed>> = (0..theirs.len()).map(|_| None).collect();
    for (i, j) in align::matches(&theirs_text, &mine_text) {
        if let Some(slot) = matched.get_mut(i) {
            *slot = mine.get(j);
        }
    }

    // A reference line agrees when its first word begins one of our lines and its last word
    // ends the same line.
    let mut lines = 0;
    let mut lines_agreeing = 0;
    let mut first_of_line: Option<Option<&Placed>> = None;
    for (word, ours) in theirs.iter().zip(&matched) {
        if word.first {
            first_of_line = Some(*ours);
        }
        if word.last {
            lines += 1;
            if let (Some(Some(start)), Some(end)) = (first_of_line, ours) {
                if start.first && end.last && start.line == end.line {
                    lines_agreeing += 1;
                }
            }
        }
    }

    let (mut dx, mut dy) = (Vec::new(), Vec::new());
    for (word, ours) in theirs.iter().zip(&matched) {
        if let Some(ours) = ours {
            if ours.page == word.page {
                dx.push((ours.x - word.x).abs());
                dy.push((ours.y - word.y).abs());
            } else {
                dx.push(OFF_PAGE);
                dy.push(OFF_PAGE);
            }
        }
    }

    // Word's page breaks: the first word of every page after the first that has words.
    let mut page_breaks = 0;
    let mut page_breaks_agreeing = 0;
    let mut previous_page = None;
    for (word, ours) in theirs.iter().zip(&matched) {
        if previous_page != Some(word.page) {
            if previous_page.is_some() {
                page_breaks += 1;
                if ours.is_some_and(|ours| ours.page > 0 && ours.first_on_page) {
                    page_breaks_agreeing += 1;
                }
            }
            previous_page = Some(word.page);
        }
    }

    let ssim: Vec<f64> = (0..longer)
        .map(
            |page| match (reference.rasters.get(page), ours.rasters.get(page)) {
                (Some(a), Some(b)) => round(ssim::ssim(a, b)),
                _ => 0.0,
            },
        )
        .collect();

    let fraction = |part: usize, whole: usize| {
        if whole == 0 {
            1.0
        } else {
            round(part as f64 / whole as f64)
        }
    };
    Scores {
        pages,
        ref_pages,
        text_score: round(text_score),
        lines,
        lines_agreeing,
        line_agreement: fraction(lines_agreeing, lines),
        words: theirs.len(),
        words_matched: dx.len(),
        dx_median: percentile(&mut dx.clone(), 50),
        dx_p95: percentile(&mut dx, 95),
        dy_median: percentile(&mut dy.clone(), 50),
        dy_p95: percentile(&mut dy, 95),
        page_breaks,
        page_breaks_agreeing,
        page_break_agreement: (page_breaks > 0)
            .then(|| fraction(page_breaks_agreeing, page_breaks)),
        ssim_mean: round(mean(ssim.iter().copied())),
        ssim_min: ssim.iter().copied().reduce(f64::min).unwrap_or(1.0),
        ssim,
        pdf_valid: None,
        fonts_not_embedded: None,
        word_fonts: None,
        word_fonts_complete: None,
        word_font_characters: None,
        word_text_fonts: None,
        pdf_fonts: None,
    }
}

/// What `qpdf --check` and `pdffonts` say of a PDF.
#[derive(Debug, PartialEq)]
pub struct PdfCheck {
    /// `qpdf --check` passes without warnings.
    pub valid: bool,
    /// The fonts `pdffonts` lists as not embedded.
    pub not_embedded: Vec<String>,
    /// The fonts it lists as embedded, without their subset tags, sorted, each once.
    pub embedded: Vec<String>,
}

/// Whether `qpdf --check` passes without warnings, and the fonts `pdffonts` lists as
/// embedded and as not embedded.
pub fn check_pdf(pdf: &Path) -> Result<PdfCheck, String> {
    let output = Command::new("qpdf")
        .arg("--check")
        .arg(pdf)
        .output()
        .map_err(|error| format!("cannot run qpdf: {error}"))?;
    // qpdf exits with 3 when it warned and 2 on errors. Its output echoes the file's path,
    // so searching it for "WARNING" would also fail a clean file in such a folder.
    let valid = output.status.success();
    let listing = tool(Command::new("pdffonts").arg(pdf))?;
    let listing = String::from_utf8_lossy(&listing);
    Ok(PdfCheck {
        valid,
        not_embedded: listed(&listing, "no"),
        embedded: embedded(&listing),
    })
}

/// The names in the rows of a `pdffonts` listing whose `emb` column says `emb`. The
/// columns are counted from the right (`emb sub uni object ID`), since a long font name
/// shifts them and the type may hold spaces.
fn listed(listing: &str, emb: &str) -> Vec<String> {
    listing
        .lines()
        .skip(2)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let column = fields.len().checked_sub(5).and_then(|at| fields.get(at))?;
            (*column == emb)
                .then(|| fields.first().map(|name| (*name).to_owned()))
                .flatten()
        })
        .collect()
}

/// The embedded fonts of a `pdffonts` listing, without the six capitals and `+` of a
/// subset tag, sorted, each once.
fn embedded(listing: &str) -> Vec<String> {
    let mut names: Vec<String> = listed(listing, "yes")
        .into_iter()
        .map(|name| match name.split_once('+') {
            Some((tag, base)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => {
                base.to_owned()
            }
            _ => name,
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The fonts Word used for a document, from its reference's `formatting.json`.
#[derive(Debug, PartialEq)]
pub struct WordFonts {
    /// Every font of the export's table, sorted, each once; `(unresolved)` for a font
    /// without a name.
    pub all: Vec<String>,
    /// Whether they are all of them: true only when the export holds the runs of
    /// formatting and is complete.
    pub complete: bool,
    /// The characters of the text per font, as [`Scores::word_font_characters`] says.
    pub characters: Option<BTreeMap<String, u64>>,
    /// The fonts of the text by story, as [`Scores::word_text_fonts`] says, sorted, each
    /// once.
    pub text: BTreeMap<String, Vec<String>>,
}

/// The fonts Word used for the document, from its reference's `formatting.json` (written
/// by make-reference.ps1 format 3 on); `None` for an older reference.
pub fn word_fonts(reference: &Path) -> Result<Option<WordFonts>, String> {
    let path = reference.join("formatting.json");
    if !path.is_file() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let fonts = value
        .get("fonts")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| format!("{}: no fonts table", path.display()))?;
    let mut all: Vec<String> = fonts
        .iter()
        .map(|font| font_name(font).unwrap_or("(unresolved)").to_owned())
        .collect();
    all.sort();
    all.dedup();
    let mut text: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut characters: BTreeMap<String, u64> = BTreeMap::new();
    let mut counted = true;
    for (story, index, length) in text_font_indices(&value) {
        let name = fonts.get(index).and_then(font_name);
        match length {
            Some(length) => {
                let total = characters
                    .entry(name.unwrap_or("(unresolved)").to_owned())
                    .or_default();
                *total = total.saturating_add(length);
            }
            None => counted = false,
        }
        if let Some(name) = name {
            text.entry(story).or_default().push(name.to_owned());
        }
    }
    for names in text.values_mut() {
        names.sort();
        names.dedup();
    }
    let flag = |key: &str| value.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    let complete = flag("runs") && flag("complete");
    Ok(Some(WordFonts {
        all,
        complete,
        characters: (complete && counted).then_some(characters),
        text,
    }))
}

/// The indices into the fonts table of the fonts of Word's text, with the stories they are
/// in: of each run of a paragraph that has two or more characters, without the paragraph's
/// mark, which is its last character; for a paragraph without runs, of its first character
/// when it has text. With each run its characters, those of the mark left out; `None` for
/// a paragraph without runs.
fn text_font_indices(export: &serde_json::Value) -> Vec<(String, usize, Option<u64>)> {
    let as_index =
        |value: &serde_json::Value| value.as_u64().and_then(|index| usize::try_from(index).ok());
    let paragraphs = export
        .get("stories")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|story| {
            let name = story.get("story").and_then(serde_json::Value::as_str)?;
            let paragraphs = story
                .get("paragraphs")
                .and_then(serde_json::Value::as_array)?;
            Some(paragraphs.iter().map(move |paragraph| (name, paragraph)))
        })
        .flatten();
    let mut indices = Vec::new();
    for (story, paragraph) in paragraphs {
        let runs = paragraph.get("runs").and_then(serde_json::Value::as_array);
        match runs {
            Some(runs) if !runs.is_empty() => {
                let last = runs.len() - 1;
                for (at, run) in runs.iter().enumerate() {
                    let pair = run.as_array();
                    let length = pair.and_then(|pair| pair.first()).and_then(as_index);
                    let font = pair.and_then(|pair| pair.get(1)).and_then(as_index);
                    let (Some(length), Some(font)) = (length, font) else {
                        continue;
                    };
                    let characters = if at == last {
                        length.saturating_sub(1)
                    } else {
                        length
                    };
                    if characters >= 2 {
                        indices.push((story.to_owned(), font, u64::try_from(characters).ok()));
                    }
                }
            }
            _ => {
                let has_text = paragraph
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|text| !text.is_empty());
                if let Some(font) = paragraph.get("font").and_then(as_index) {
                    if has_text {
                        indices.push((story.to_owned(), font, None));
                    }
                }
            }
        }
    }
    indices
}

/// The name of a font of the export's table.
fn font_name(font: &serde_json::Value) -> Option<&str> {
    font.get("name").and_then(serde_json::Value::as_str)
}

/// The mean, 1 for no values.
fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let (sum, count) = values.fold((0.0, 0usize), |(sum, count), value| {
        (sum + value, count + 1)
    });
    if count == 0 { 1.0 } else { sum / count as f64 }
}

/// The nearest-rank percentile, rounded to 0.001 pt; `None` for no values.
fn percentile(values: &mut [f64], rank: usize) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let index = (rank * values.len()).div_ceil(100).max(1) - 1;
    values
        .get(index)
        .map(|value| (value * 1000.0).round() / 1000.0)
}

fn round(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Line, Word};

    /// A line of (word, x, y).
    type Words<'a> = &'a [(&'a str, f64, f64)];

    /// A rendering from pages of lines of words.
    fn rendering(pages: &[&[Words]]) -> Rendering {
        let geometry = Geometry {
            pages: pages
                .iter()
                .map(|lines| Page {
                    lines: lines
                        .iter()
                        .map(|words| Line {
                            words: words
                                .iter()
                                .map(|&(text, x, y)| Word {
                                    text: text.to_owned(),
                                    x_min: x,
                                    y_max: y,
                                })
                                .collect(),
                        })
                        .collect(),
                })
                .collect(),
        };
        let blank = Grey {
            width: 20,
            height: 20,
            pixels: vec![255; 400],
        };
        Rendering {
            rasters: vec![blank; pages.len()],
            geometry,
        }
    }

    const WORD: &[(&str, f64, f64)] = &[("Lorem", 72.0, 100.0), ("ipsum", 110.0, 100.0)];
    const LINE_2: &[(&str, f64, f64)] = &[
        ("dolor", 72.0, 114.0),
        ("sit", 105.0, 114.0),
        ("amet.", 125.0, 114.0),
    ];
    const PAGE_2: &[(&str, f64, f64)] = &[("Second", 72.0, 72.0), ("page", 120.0, 72.0)];

    #[test]
    fn the_same_rendering_scores_perfectly() {
        let word = rendering(&[&[WORD, LINE_2], &[PAGE_2]]);
        let scores = score(&word, &word);
        assert_eq!((scores.pages, scores.ref_pages), (2, 2));
        assert_eq!(scores.text_score, 1.0);
        assert_eq!(
            (scores.lines, scores.lines_agreeing, scores.line_agreement),
            (3, 3, 1.0)
        );
        assert_eq!((scores.words, scores.words_matched), (7, 7));
        assert_eq!((scores.dx_median, scores.dy_p95), (Some(0.0), Some(0.0)));
        assert_eq!(
            (scores.page_breaks, scores.page_break_agreement),
            (1, Some(1.0))
        );
        assert_eq!(
            (scores.ssim.clone(), scores.ssim_mean, scores.ssim_min),
            (vec![1.0, 1.0], 1.0, 1.0)
        );
    }

    /// Word's reference draws a font it did not embed, which pdftotext gives a standard
    /// font's ascent; our PDF draws the same text 1 pt lower in an embedded font whose
    /// ascent is 2.3 pt taller at its size (#491). The tops of the words differ by 1.3 pt,
    /// the bottoms by the shift.
    #[test]
    fn a_shift_of_1_pt_measures_1_pt_whatever_ascent_the_pdfs_give_the_font() {
        let word = Geometry::from_reference(
            r#"{"format": 1, "pages": [{"number": 1, "lines": [
                {"text": "Lorem ipsum", "box": [72.0, 92.5, 130.0, 103.0], "words": [
                    {"text": "Lorem", "box": [72.0, 92.5, 100.0, 103.0]},
                    {"text": "ipsum", "box": [104.0, 92.5, 130.0, 103.0]}]}]}]}"#,
        )
        .unwrap();
        let ours = Geometry::from_bbox(
            r#"<page><line>
                <word xMin="72" yMin="91.2" xMax="100" yMax="104">Lorem</word>
                <word xMin="104" yMin="91.2" xMax="130" yMax="104">ipsum</word>
            </line></page>"#,
        )
        .unwrap();
        let page = |geometry| Rendering {
            rasters: vec![Grey {
                width: 20,
                height: 20,
                pixels: vec![255; 400],
            }],
            geometry,
        };
        let scores = score(&page(ours), &page(word));
        assert_eq!(scores.words_matched, 2);
        assert_eq!((scores.dy_median, scores.dy_p95), (Some(1.0), Some(1.0)));
        assert_eq!(scores.dx_median, Some(0.0));
        // Our text 1 pt higher measures 1 pt too.
        let higher = Geometry::from_bbox(
            r#"<page><line>
                <word xMin="72" yMin="89.2" xMax="100" yMax="102">Lorem</word>
                <word xMin="104" yMin="89.2" xMax="130" yMax="102">ipsum</word>
            </line></page>"#,
        )
        .unwrap();
        let word = Geometry::from_reference(
            r#"{"format": 1, "pages": [{"number": 1, "lines": [
                {"text": "Lorem ipsum", "box": [72.0, 92.5, 130.0, 103.0], "words": [
                    {"text": "Lorem", "box": [72.0, 92.5, 100.0, 103.0]},
                    {"text": "ipsum", "box": [104.0, 92.5, 130.0, 103.0]}]}]}]}"#,
        )
        .unwrap();
        let scores = score(&page(higher), &page(word));
        assert_eq!((scores.dy_median, scores.dy_p95), (Some(1.0), Some(1.0)));
    }

    #[test]
    fn a_line_broken_elsewhere_and_a_page_break_moved() {
        let word = rendering(&[&[WORD, LINE_2], &[PAGE_2]]);
        // "dolor" moved up to the first line; the second page starts one line earlier.
        let ours = rendering(&[
            &[&[
                ("Lorem", 72.0, 100.5),
                ("ipsum", 110.0, 100.5),
                ("dolor", 150.0, 100.5),
            ]],
            &[&[("sit", 72.0, 72.0), ("amet.", 92.0, 72.0)], PAGE_2],
        ]);
        let scores = score(&ours, &word);
        assert_eq!(
            (scores.lines, scores.lines_agreeing),
            (3, 1),
            "only the last line agrees"
        );
        assert_eq!(scores.words_matched, 7);
        // "sit" and "amet." moved to another page: off by OFF_PAGE.
        assert_eq!(scores.dy_p95, Some(OFF_PAGE));
        assert_eq!(scores.dy_median, Some(0.5));
        assert_eq!((scores.page_breaks, scores.page_breaks_agreeing), (1, 0));
        assert!(
            scores.text_score < 1.0 && scores.text_score > 0.5,
            "{}",
            scores.text_score
        );
    }

    #[test]
    fn a_line_split_or_joined_does_not_agree() {
        let word = rendering(&[&[WORD, LINE_2]]);
        // Word's second line split in two: it starts and ends a line of ours, not the same.
        let split = rendering(&[&[
            WORD,
            &[("dolor", 72.0, 114.0), ("sit", 105.0, 114.0)],
            &[("amet.", 72.0, 128.0)],
        ]]);
        let scores = score(&split, &word);
        assert_eq!((scores.lines, scores.lines_agreeing), (2, 1));
        // Word's two lines joined: the second ends our line, but does not start it.
        let joined = rendering(&[&[&[
            ("Lorem", 72.0, 100.0),
            ("ipsum", 110.0, 100.0),
            ("dolor", 150.0, 100.0),
            ("sit", 183.0, 100.0),
            ("amet.", 203.0, 100.0),
        ]]]);
        let scores = score(&joined, &word);
        assert_eq!((scores.lines, scores.lines_agreeing), (2, 0));
    }

    #[test]
    fn missing_pages_score_zero() {
        let word = rendering(&[&[WORD], &[PAGE_2]]);
        let ours = rendering(&[&[WORD]]);
        let scores = score(&ours, &word);
        assert_eq!((scores.pages, scores.ref_pages), (1, 2));
        assert_eq!(scores.text_score, 0.5);
        assert_eq!(scores.ssim, vec![1.0, 0.0]);
        assert_eq!((scores.ssim_mean, scores.ssim_min), (0.5, 0.0));
        assert_eq!((scores.words, scores.words_matched), (4, 2));
        assert_eq!(scores.page_breaks_agreeing, 0);
    }

    #[test]
    fn nothing_to_count_is_not_a_failure() {
        let empty = rendering(&[&[]]);
        let scores = score(&empty, &empty);
        assert_eq!(
            (scores.line_agreement, scores.text_score, scores.ssim_mean),
            (1.0, 1.0, 1.0)
        );
        assert_eq!(
            (scores.dx_median, scores.page_break_agreement),
            (None, None)
        );
    }

    /// A two-page PDF of ours, its lines `shift` points lower than in the reference's.
    #[cfg(unix)]
    fn pdf(path: &Path, shift: f64) {
        use officewright_pdf::{Document, Font, PageSize, Pt, StandardFont};
        let helvetica = Font::standard(StandardFont::Helvetica);
        let mut doc = Document::new();
        let page = doc.add_page(PageSize::A4).unwrap();
        for (line, text) in [
            "Lorem ipsum dolor sit amet,",
            "consectetur adipiscing elit.",
        ]
        .iter()
        .enumerate()
        {
            page.add_text(
                Pt(72.0),
                Pt(770.0 - 14.0 * line as f64 - shift),
                &helvetica,
                Pt(12.0),
                text,
            )
            .unwrap();
        }
        doc.add_page(PageSize::A4)
            .unwrap()
            .add_text(
                Pt(72.0),
                Pt(770.0 - shift),
                &helvetica,
                Pt(12.0),
                "Second page",
            )
            .unwrap();
        std::fs::write(path, doc.to_bytes().unwrap()).unwrap();
    }

    /// A reference folder of the rendering, laid out as `scripts/corpus-import.py` does.
    #[cfg(unix)]
    fn reference_folder(folder: &Path, rendering: &Rendering) {
        std::fs::create_dir_all(folder).unwrap();
        let pages: Vec<serde_json::Value> = rendering
            .geometry
            .pages
            .iter()
            .map(|page| {
                let lines: Vec<serde_json::Value> = page
                    .lines
                    .iter()
                    .map(|line| {
                        let words: Vec<serde_json::Value> = line
                            .words
                            .iter()
                            .map(|w| serde_json::json!({"text": w.text, "box": [w.x_min, w.y_max - 1.0, w.x_min + 1.0, w.y_max]}))
                            .collect();
                        serde_json::json!({"text": "", "box": [0, 0, 0, 0], "words": words})
                    })
                    .collect();
                serde_json::json!({"width": 595.28, "height": 841.89, "lines": lines})
            })
            .collect();
        let json = serde_json::json!({"format": 1, "document": "x.docx", "page_count": pages.len(), "pages": pages});
        std::fs::write(folder.join("geometry.json"), json.to_string()).unwrap();
        for (index, raster) in rendering.rasters.iter().enumerate() {
            std::fs::write(
                folder.join(format!("page-{:03}.png", index + 1)),
                raster::encode_png(raster),
            )
            .unwrap();
        }
    }

    /// qpdf's exit status decides, not its output, which names the file: a clean PDF in a
    /// folder named WARNING is valid, a damaged one is not (#132).
    #[cfg(unix)]
    #[test]
    fn qpdf_s_exit_status_decides_validity() {
        let scratch = Scratch::new().unwrap();
        let folder = scratch.path.join("WARNING");
        std::fs::create_dir_all(&folder).unwrap();
        let clean = folder.join("clean.pdf");
        pdf(&clean, 0.0);
        assert!(
            check_pdf(&clean).unwrap().valid,
            "a clean PDF in a folder named WARNING"
        );
        // A wrong startxref offset: qpdf reconstructs the cross-reference table and warns.
        let bytes = std::fs::read(&clean).unwrap();
        let at = bytes
            .windows(b"startxref".len())
            .rposition(|window| window == b"startxref")
            .unwrap();
        let mut damaged = bytes[..at].to_vec();
        damaged.extend_from_slice(b"startxref\n9\n%%EOF\n");
        let damaged_path = folder.join("damaged.pdf");
        std::fs::write(&damaged_path, damaged).unwrap();
        assert!(!check_pdf(&damaged_path).unwrap().valid, "qpdf warned");
    }

    /// Through pdftotext and pdftoppm, which check.sh requires on Linux and macOS.
    #[cfg(unix)]
    #[test]
    fn a_pdf_is_scored_against_a_reference_folder() {
        let scratch = Scratch::new().unwrap();
        let (word_pdf, ours_pdf) = (scratch.path.join("word.pdf"), scratch.path.join("ours.pdf"));
        pdf(&word_pdf, 0.0);
        pdf(&ours_pdf, 3.0);
        let word = Rendering::pdf(&word_pdf).unwrap();
        assert_eq!((word.geometry.pages.len(), word.rasters.len()), (2, 2));
        assert_eq!(word.geometry.pages[0].lines[1].words[0].text, "consectetur");
        // A4 at 110 dpi.
        assert!(
            (909..=910).contains(&word.rasters[0].width)
                && (1286..=1287).contains(&word.rasters[0].height)
        );
        reference_folder(&scratch.path.join("reference"), &word);
        let reference = Rendering::reference(&scratch.path.join("reference")).unwrap();
        assert_eq!(reference.geometry, word.geometry);

        let same = score(&Rendering::pdf(&word_pdf).unwrap(), &reference);
        assert_eq!(
            (same.text_score, same.line_agreement, same.ssim_mean),
            (1.0, 1.0, 1.0)
        );
        assert_eq!(
            (same.dy_p95, same.page_break_agreement),
            (Some(0.0), Some(1.0))
        );

        let shifted = score(&Rendering::pdf(&ours_pdf).unwrap(), &reference);
        assert_eq!((shifted.text_score, shifted.line_agreement), (1.0, 1.0));
        assert_eq!((shifted.dy_median, shifted.dx_p95), (Some(3.0), Some(0.0)));
        // A shift of 1 pt measures 1 pt.
        let one_pdf = scratch.path.join("one.pdf");
        pdf(&one_pdf, 1.0);
        let one = score(&Rendering::pdf(&one_pdf).unwrap(), &reference);
        assert_eq!((one.dy_median, one.dy_p95), (Some(1.0), Some(1.0)));
        // Two lines on a white page: a shift of 3 pt costs SSIM little; positions show it.
        assert!(shifted.ssim_min < 0.999, "{:?}", shifted.ssim);

        std::fs::remove_file(scratch.path.join("reference/page-002.png")).unwrap();
        assert!(
            Rendering::reference(&scratch.path.join("reference"))
                .unwrap_err()
                .contains("page-002.png")
        );
        assert!(
            Rendering::pdf(&scratch.path.join("missing.pdf"))
                .unwrap_err()
                .contains("pdftotext failed")
        );
    }

    #[test]
    fn fonts_not_embedded_come_from_the_emb_column() {
        let listing = "name                                 type              encoding         emb sub uni object ID\n\
------------------------------------ ----------------- ---------------- --- --- --- ---------\n\
ABCDEF+Carlito                       CID TrueType      Identity-H       yes yes yes      9  0\n\
Helvetica                            Type 1            WinAnsi          no  no  no       5  0\n\
TimesNewRomanPSMT                    TrueType          WinAnsi          no  no  yes     12  0\n\
ABCDEF+AVeryLongFontNameThatPushesTheColumns-BoldItalic TrueType WinAnsi no  no  yes     14  0\n";
        assert_eq!(
            listed(listing, "no"),
            [
                "Helvetica",
                "TimesNewRomanPSMT",
                "ABCDEF+AVeryLongFontNameThatPushesTheColumns-BoldItalic"
            ]
        );
        assert!(listed("", "no").is_empty());
        assert_eq!(embedded(listing), ["Carlito"]);
        let tagged = "name type encoding emb sub uni object ID\n---\n\
ABCDEF+Carlito CID TrueType Identity-H yes yes yes 9 0\n\
GHIJKL+Carlito CID TrueType Identity-H yes yes yes 11 0\n\
Abcdef+Odd CID TrueType Identity-H yes yes yes 13 0\n\
ABC+Short CID TrueType Identity-H yes yes yes 15 0\n";
        assert_eq!(
            embedded(tagged),
            ["ABC+Short", "Abcdef+Odd", "Carlito"],
            "only six capitals and a plus make a subset tag"
        );
    }

    #[test]
    fn word_fonts_come_from_the_formatting_export() {
        let scratch = Scratch::new().unwrap();
        assert_eq!(word_fonts(&scratch.path).unwrap(), None);
        let mut scores = score(&rendering(&[]), &rendering(&[]));
        scores.read_word_fonts(&scratch.path).unwrap();
        assert_eq!(
            (&scores.word_fonts, scores.word_fonts_complete),
            (&None, None)
        );
        std::fs::write(
            scratch.path.join("formatting.json"),
            r#"{"fonts": [{"name": "Calibri"}, {"name": null, "theme": "unresolved"}, {"name": "Calibri", "bold": true}]}"#,
        )
        .unwrap();
        assert_eq!(
            word_fonts(&scratch.path).unwrap(),
            Some(WordFonts {
                all: vec!["(unresolved)".to_owned(), "Calibri".to_owned()],
                complete: false,
                characters: None,
                text: BTreeMap::new(),
            }),
            "without runs, the table has only the first characters' fonts"
        );
        let export = |runs: bool, complete: bool| {
            std::fs::write(
                scratch.path.join("formatting.json"),
                format!(r#"{{"complete": {complete}, "runs": {runs}, "fonts": [{{"name": "Carlito"}}]}}"#),
            )
            .unwrap();
            word_fonts(&scratch.path)
                .unwrap()
                .map(|fonts| fonts.complete)
        };
        assert_eq!(export(true, true), Some(true));
        scores.read_word_fonts(&scratch.path).unwrap();
        assert_eq!(
            (&scores.word_fonts, scores.word_fonts_complete),
            (&Some(vec!["Carlito".to_owned()]), Some(true))
        );
        // The report keeps an incomplete export as incomplete.
        for (runs, complete) in [(false, true), (true, false)] {
            assert_eq!(export(runs, complete), Some(false));
            scores.read_word_fonts(&scratch.path).unwrap();
            assert_eq!(
                scores.word_fonts_complete,
                Some(false),
                "runs {runs}, complete {complete}"
            );
        }
        std::fs::write(scratch.path.join("formatting.json"), "{}").unwrap();
        assert!(word_fonts(&scratch.path).is_err());
    }

    /// The fonts of the text leave out paragraph marks and runs of one character, which
    /// can name a font Word does not draw them in (the characters of a `w:sym` take their
    /// run's font in the export).
    #[test]
    fn word_text_fonts_are_those_of_runs_of_two_or_more_characters() {
        let scratch = Scratch::new().unwrap();
        std::fs::write(
            scratch.path.join("formatting.json"),
            r#"{"complete": true, "runs": true,
                "fonts": [{"name": "Liberation Sans"}, {"name": "Calibri"}, {"name": "Noto Sans"},
                          {"name": "Carlito"}, {"name": null}, {"name": "Liberation Serif"},
                          {"name": "Liberation Mono"}],
                "stories": [
                  {"story": "main", "paragraphs": [
                    {"text": "Case 04", "font": 0, "runs": [[70, 0], [1, 1], [1, 1], [1, 1]]},
                    {"text": "ab", "font": 2, "runs": [[2, 2], [1, 3]]},
                    {"text": "a", "font": 3, "runs": [[2, 3]]},
                    {"text": "", "font": 5, "runs": [[1, 5]]},
                    {"text": "x y", "font": 4, "runs": [[3, 4], [1, 1]]}]},
                  {"story": "primary-footer", "paragraphs": [
                    {"text": "Page", "font": 6},
                    {"text": "", "font": 1}]}]}"#,
        )
        .unwrap();
        let fonts = word_fonts(&scratch.path).unwrap().unwrap();
        let by_story = |story: &str, names: &[&str]| {
            (
                story.to_owned(),
                names
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            fonts.text,
            BTreeMap::from([
                by_story("main", &["Liberation Sans", "Noto Sans"]),
                by_story("primary-footer", &["Liberation Mono"]),
            ]),
            "Calibri only for one-character runs and marks, Carlito for one character and \
             the mark, Liberation Serif for an empty paragraph's mark, a font without a name \
             left out; Liberation Mono from a paragraph without runs"
        );
        assert_eq!(fonts.all.len(), 7);
        assert_eq!(
            fonts.characters, None,
            "a paragraph with text and without runs leaves the count unknown"
        );
        let mut scores = score(&rendering(&[]), &rendering(&[]));
        scores.read_word_fonts(&scratch.path).unwrap();
        assert_eq!(scores.word_text_fonts.as_ref(), Some(&fonts.text));
    }

    /// Characters are counted from the runs whose fonts are the text's, and only when the
    /// export has the runs of all of them.
    #[test]
    fn characters_of_word_s_text_are_counted_by_font() {
        let scratch = Scratch::new().unwrap();
        let characters = |runs: bool, complete: bool| {
            std::fs::write(
                scratch.path.join("formatting.json"),
                format!(
                    r#"{{"complete": {complete}, "runs": {runs},
                        "fonts": [{{"name": "Carlito"}}, {{"name": "Cambria"}}, {{"name": null}}],
                        "stories": [
                          {{"story": "main", "paragraphs": [
                            {{"text": "a", "font": 0, "runs": [[70, 0], [1, 1], [5, 2], [4, 1]]}},
                            {{"text": "", "font": 1, "runs": [[1, 1]]}}]}},
                          {{"story": "primary-footer", "paragraphs": [
                            {{"text": "b", "font": 0, "runs": [[6, 0]]}}]}}]}}"#
                ),
            )
            .unwrap();
            let mut scores = score(&rendering(&[]), &rendering(&[]));
            scores.read_word_fonts(&scratch.path).unwrap();
            scores.word_font_characters
        };
        let by_font = |counts: [(&str, u64); 3]| {
            Some(BTreeMap::from(
                counts.map(|(name, count)| (name.to_owned(), count)),
            ))
        };
        assert_eq!(
            characters(true, true),
            by_font([("(unresolved)", 5), ("Cambria", 3), ("Carlito", 75)]),
            "the last run without the mark, a run of one character left out"
        );
        assert_eq!(characters(false, true), None);
        assert_eq!(characters(true, false), None);
    }

    #[test]
    fn percentiles_are_nearest_rank() {
        let mut values: Vec<f64> = (1..=20).map(f64::from).collect();
        assert_eq!(percentile(&mut values.clone(), 50), Some(10.0));
        assert_eq!(percentile(&mut values, 95), Some(19.0));
        // An odd count: the rank rounds up.
        let mut seven: Vec<f64> = (1..=7).map(f64::from).collect();
        assert_eq!(percentile(&mut seven.clone(), 50), Some(4.0));
        assert_eq!(percentile(&mut seven, 95), Some(7.0));
        assert_eq!(percentile(&mut [0.12345], 95), Some(0.123));
        assert_eq!(percentile(&mut [], 50), None);
    }
}
