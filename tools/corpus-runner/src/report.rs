//! Results, the report, expected errors and the baseline.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::child::{LayoutEntry, Opened};
use crate::metrics::Scores;

/// How one file ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Opened,
    ExpectedError,
    UnexpectedError,
    Panic,
    Timeout,
    Memory,
    Crash,
}

impl Status {
    /// Whether this is a robustness failure: the library must never do this on any input.
    pub fn is_robustness_failure(self) -> bool {
        matches!(
            self,
            Status::Panic | Status::Timeout | Status::Memory | Status::Crash
        )
    }

    /// Opened is best, then an expected error, then an unexpected one, then the rest.
    fn rank(self) -> u8 {
        match self {
            Status::Opened => 3,
            Status::ExpectedError => 2,
            Status::UnexpectedError => 1,
            Status::Panic | Status::Timeout | Status::Memory | Status::Crash => 0,
        }
    }
}

/// One file in the report.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FileResult {
    /// Relative to the run's root, with forward slashes.
    pub path: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Why the error is expected, from the expected-errors file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_reason: Option<String>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peak_rss_kb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chars: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<u64>,
    /// Our rendering against Word's reference, when the run has both.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scores: Option<Scores>,
    /// Why a document with a reference could not be scored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_error: Option<String>,
    /// With `--render`: why the opened document could not be rendered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_error: Option<String>,
    /// With `--render`: what the layout reported for the document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_report: Option<Vec<LayoutEntry>>,
    /// With `--render`: the kinds of content of the rendered document that the layout
    /// does not lay out, which its report should name (`content::KINDS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<String>>,
    /// With `--render`: why the rendered document's markup could not be read for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_error: Option<String>,
    /// With `--render`: the header and footer stories of Word's formatting export of a kind
    /// and type no section of the document shows, whose fonts row 11 does not check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stories_not_shown: Option<Vec<String>>,
    /// With `--render`: the messages of the layout's report about links to bookmarks the
    /// document itself lacks (`features::broken_links`), which row 12 leaves out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub broken_links: Vec<String>,
}

/// What a child process did: its exit, what it printed, and whether it was stopped.
#[derive(Debug, Default)]
pub struct ChildExit {
    pub success: bool,
    /// The exit code, `None` when a signal ended the child.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// The status of a file from its child's exit; `expected` is the reason the expected-errors
/// file gives for it, if it lists it.
pub fn classify(
    path: &str,
    exit: &ChildExit,
    expected: Option<&str>,
    duration_ms: u64,
) -> FileResult {
    let mut result = FileResult {
        path: path.to_owned(),
        status: Status::Crash,
        error: None,
        expected_reason: None,
        duration_ms,
        peak_rss_kb: None,
        chars: None,
        diagnostics: None,
        scores: None,
        score_error: None,
        render_error: None,
        layout_report: None,
        content: None,
        content_error: None,
        stories_not_shown: None,
        broken_links: Vec::new(),
    };
    let first_line = |text: &str| {
        text.lines()
            .find(|l| !l.trim().is_empty())
            .map(str::to_owned)
    };
    if exit.timed_out {
        result.status = Status::Timeout;
        result.error = Some("no result within the time-out".to_owned());
    } else if exit.stderr.contains("memory allocation of") {
        result.status = Status::Memory;
        result.error = first_line(&exit.stderr);
    } else if exit.stderr.contains("panicked at") {
        result.status = Status::Panic;
        let message = exit
            .stderr
            .lines()
            .skip_while(|l| !l.contains("panicked at"))
            .nth(1);
        result.error = message
            .map(str::to_owned)
            .or_else(|| first_line(&exit.stderr));
    } else if exit.success {
        match serde_json::from_str::<Opened>(exit.stdout.trim()) {
            Ok(opened) => {
                result.peak_rss_kb = opened.peak_rss_kb;
                if opened.status == "opened" {
                    result.status = Status::Opened;
                    result.chars = opened.chars;
                    result.diagnostics = opened.diagnostics;
                    result.render_error = opened.render_error;
                    result.layout_report = opened.layout_report;
                } else {
                    let kind = opened.error_kind.unwrap_or_default();
                    let message = opened.error.unwrap_or_default();
                    result.error = Some(format!("{kind}: {message}"));
                    result.status = Status::UnexpectedError;
                    if let Some(reason) = expected {
                        result.status = Status::ExpectedError;
                        result.expected_reason = Some(reason.to_owned());
                    }
                }
            }
            Err(error) => result.error = Some(format!("unreadable result: {error}")),
        }
    } else {
        result.error = Some(match exit.code {
            Some(code) => format!("exited with code {code}"),
            None => "ended by a signal".to_owned(),
        });
        if let Some(line) = first_line(&exit.stderr) {
            result.error = Some(line);
        }
    }
    result
}

/// Turns a result into `memory` when the child's peak memory exceeded the limit.
pub fn check_memory(result: &mut FileResult, limit_mb: u64) {
    if let Some(kb) = result.peak_rss_kb {
        if kb > limit_mb.saturating_mul(1024) && !result.status.is_robustness_failure() {
            result.status = Status::Memory;
            // Rounded up, so a peak just over the limit does not read as equal to it.
            result.error = Some(format!(
                "peak memory {} MiB, over the limit of {limit_mb} MiB",
                kb.div_ceil(1024)
            ));
            result.expected_reason = None;
        }
    }
}

/// The expected-errors file: one `path<TAB>reason` per line, `#` comments, paths relative
/// to the run's root.
pub fn parse_expected(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut expected = BTreeMap::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((path, reason)) = line.split_once('\t') else {
            return Err(format!("line {}: not `path<TAB>reason`", number + 1));
        };
        if path.is_empty() || reason.trim().is_empty() {
            return Err(format!(
                "line {}: a path and a reason are both needed",
                number + 1
            ));
        }
        if expected
            .insert(path.to_owned(), reason.trim().to_owned())
            .is_some()
        {
            return Err(format!("line {}: {path} is listed twice", number + 1));
        }
    }
    Ok(expected)
}

/// The run's report.
#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    pub format: u32,
    pub tool: String,
    pub summary: BTreeMap<Status, usize>,
    pub files: Vec<FileResult>,
}

impl Report {
    pub fn new(mut files: Vec<FileResult>) -> Self {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut summary = BTreeMap::new();
        for file in &files {
            *summary.entry(file.status).or_insert(0) += 1;
        }
        Report {
            format: 1,
            tool: format!("corpus-runner {}", env!("CARGO_PKG_VERSION")),
            summary,
            files,
        }
    }
}

/// The baseline: the status of every file, and the scores of every scored file, which is
/// what a later run must not get worse at. Durations, memory and positions in points vary
/// between machines or are gated otherwise, and are left out.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct Baseline {
    pub format: u32,
    pub files: BTreeMap<String, Status>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scores: BTreeMap<String, BTreeMap<String, f64>>,
}

/// How far a score may move before the run says it changed (CLAUDE.md: a drop of more than
/// 0.01 fails).
pub const SCORE_TOLERANCE: f64 = 0.01;

/// The scores the baseline keeps: fractions from 0 to 1, higher is better.
fn tracked(scores: &Scores) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    out.insert("text_score".to_owned(), scores.text_score);
    out.insert("line_agreement".to_owned(), scores.line_agreement);
    if let Some(agreement) = scores.page_break_agreement {
        out.insert("page_break_agreement".to_owned(), agreement);
    }
    out.insert("ssim_mean".to_owned(), scores.ssim_mean);
    out.insert("ssim_min".to_owned(), scores.ssim_min);
    out
}

impl Baseline {
    pub fn of(report: &Report) -> Self {
        Baseline {
            format: 1,
            files: report
                .files
                .iter()
                .map(|f| (f.path.clone(), f.status))
                .collect(),
            scores: report
                .files
                .iter()
                .filter_map(|f| Some((f.path.clone(), tracked(f.scores.as_ref()?))))
                .collect(),
        }
    }

    /// This baseline after the run of `report`: the run's statuses, and its scores but those
    /// within the tolerance of the recorded ones, which stay as recorded. So small losses add
    /// up against the recorded score, and the run that takes them past the tolerance fails,
    /// where a baseline that followed each of them would let any number pass. The mean of a
    /// document's SSIM and that of its lowest page are recorded together where one kept beside
    /// the other as measured would put the mean below the lowest page, which cannot be.
    pub fn updated(&self, report: &Report) -> Self {
        let mut new = Self::of(report);
        for (path, scores) in &mut new.scores {
            let Some(recorded) = self.scores.get(path) else {
                continue;
            };
            let measured = scores.clone();
            for (metric, score) in scores.iter_mut() {
                if let Some(&old) = recorded
                    .get(metric)
                    .filter(|&&old| movement(old, *score).is_eq())
                {
                    *score = old;
                }
            }
            if scores.get("ssim_mean") < scores.get("ssim_min") {
                for metric in ["ssim_mean", "ssim_min"] {
                    if let Some(&score) = measured.get(metric) {
                        scores.insert(metric.to_owned(), score);
                    }
                }
            }
        }
        new
    }
}

/// Whether a score dropped, stayed within the tolerance or rose from `old` to `new`. The
/// difference is rounded to the four decimals scores have, so that a move by just the
/// tolerance is within it wherever it starts, here and in `scripts/merge-main.py`.
fn movement(old: f64, new: f64) -> Ordering {
    let moved = ((new - old) * 1e4).round() / 1e4;
    if moved < -SCORE_TOLERANCE {
        Ordering::Less
    } else if moved > SCORE_TOLERANCE {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// How a run differs from its baseline: one line per change, and the files changed. A file
/// can change in its status and in several scores.
#[derive(Debug, Default)]
pub struct Changes {
    /// Statuses that got worse, or changed between two failures, scores that dropped, and
    /// files missing from the run or from the baseline.
    pub worse: Vec<String>,
    /// Statuses and scores that got better.
    pub better: Vec<String>,
    /// The paths of the files with a line in `worse`.
    pub worse_files: BTreeSet<String>,
    /// The paths of the files with a line in `better`.
    pub better_files: BTreeSet<String>,
}

impl Changes {
    fn worse(&mut self, path: &str, line: String) {
        self.worse_files.insert(path.to_owned());
        self.worse.push(line);
    }

    fn better(&mut self, path: &str, line: String) {
        self.better_files.insert(path.to_owned());
        self.better.push(line);
    }

    /// How many files got worse, and in how many changes.
    pub fn worse_count(&self) -> String {
        files_and_changes(self.worse_files.len(), self.worse.len())
    }

    /// How many files got better, and in how many changes.
    pub fn better_count(&self) -> String {
        files_and_changes(self.better_files.len(), self.better.len())
    }
}

/// "1 file", "3 files", or "2 files (5 changes)" when some file changed more than once.
pub fn files_and_changes(files: usize, changes: usize) -> String {
    let mut text = format!("{files} file{}", if files == 1 { "" } else { "s" });
    if changes > files {
        text.push_str(&format!(" ({changes} changes)"));
    }
    text
}

/// How `report` differs from `baseline`, in the files' statuses and in the scores.
pub fn compare(baseline: &Baseline, report: &Report) -> Changes {
    let mut changes = compare_statuses(baseline, report);
    let now: BTreeMap<&str, &FileResult> = report
        .files
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    compare_scores(baseline, &now, &mut changes);
    changes
}

/// How `report` differs from `baseline` in the files' statuses only, for a run that
/// cannot score (`--statuses-only`).
pub fn compare_statuses(baseline: &Baseline, report: &Report) -> Changes {
    let mut changes = Changes::default();
    let now: BTreeMap<&str, &FileResult> = report
        .files
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    for (path, &before) in &baseline.files {
        let Some(file) = now.get(path.as_str()) else {
            changes.worse(path, format!("{path}: in the baseline but not in this run"));
            continue;
        };
        if file.status == before {
            continue;
        }
        let line = format!(
            "{path}: {} in the baseline, now {}{}",
            name(before),
            name(file.status),
            file.error
                .as_deref()
                .map(|error| format!(": {error}"))
                .unwrap_or_default()
        );
        if file.status.rank() > before.rank() {
            changes.better(path, line);
        } else {
            changes.worse(path, line);
        }
    }
    let known: BTreeSet<&str> = baseline.files.keys().map(String::as_str).collect();
    for file in &report.files {
        if !known.contains(file.path.as_str()) {
            let line = format!(
                "{}: not in the baseline ({}); run with --update-baseline and commit it",
                file.path,
                name(file.status)
            );
            changes.worse(&file.path, line);
        }
    }
    changes
}

fn compare_scores(baseline: &Baseline, now: &BTreeMap<&str, &FileResult>, changes: &mut Changes) {
    for (path, before) in &baseline.scores {
        let Some(scores) = now.get(path.as_str()).and_then(|file| file.scores.as_ref()) else {
            let why = now
                .get(path.as_str())
                .and_then(|file| file.score_error.as_deref())
                .unwrap_or("not scored in this run");
            changes.worse(path, format!("{path}: scored in the baseline, now {why}"));
            continue;
        };
        let after = tracked(scores);
        for (metric, &old) in before {
            let Some(&new) = after.get(metric) else {
                changes.worse(
                    path,
                    format!("{path}: {metric} {old} in the baseline, now none"),
                );
                continue;
            };
            let line = format!("{path}: {metric} {old} in the baseline, now {new}");
            match movement(old, new) {
                Ordering::Less => changes.worse(path, line),
                Ordering::Greater => changes.better(path, line),
                Ordering::Equal => {}
            }
        }
    }
    for (path, file) in now {
        if file.scores.is_some() && !baseline.scores.contains_key(*path) {
            changes.worse(
                path,
                format!(
                    "{path}: scored, but the baseline has no scores for it; run with --update-baseline and commit it"
                ),
            );
        }
    }
}

pub fn name(status: Status) -> &'static str {
    match status {
        Status::Opened => "opened",
        Status::ExpectedError => "expected-error",
        Status::UnexpectedError => "unexpected-error",
        Status::Panic => "panic",
        Status::Timeout => "timeout",
        Status::Memory => "memory",
        Status::Crash => "crash",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit(stdout: &str, stderr: &str, success: bool) -> ChildExit {
        ChildExit {
            success,
            code: Some(if success { 0 } else { 101 }),
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            timed_out: false,
        }
    }

    #[test]
    fn an_opened_document_carries_its_counts() {
        let line = r#"{"status":"opened","error_kind":null,"error":null,"chars":42,"diagnostics":1,"peak_rss_kb":2048}"#;
        let result = classify("a.docx", &exit(line, "", true), None, 7);
        assert_eq!(result.status, Status::Opened);
        assert_eq!(
            (result.chars, result.diagnostics, result.peak_rss_kb),
            (Some(42), Some(1), Some(2048))
        );
        assert_eq!(result.duration_ms, 7);
    }

    #[test]
    fn errors_are_expected_only_when_listed() {
        let line = r#"{"status":"error","error_kind":"unsupported","error":"encrypted","chars":null,"diagnostics":null,"peak_rss_kb":null}"#;
        let unlisted = classify("a.docx", &exit(line, "", true), None, 0);
        assert_eq!(unlisted.status, Status::UnexpectedError);
        assert_eq!(unlisted.error.as_deref(), Some("unsupported: encrypted"));
        let listed = classify(
            "a.docx",
            &exit(line, "", true),
            Some("encrypted test file"),
            0,
        );
        assert_eq!(listed.status, Status::ExpectedError);
        assert_eq!(
            listed.expected_reason.as_deref(),
            Some("encrypted test file")
        );
    }

    #[test]
    fn failures_of_the_child_are_told_apart() {
        let panic = "\nthread 'main' panicked at src/x.rs:1:1:\nindex out of bounds\nnote: ...";
        let result = classify("a", &exit("", panic, false), None, 0);
        assert_eq!(
            (result.status, result.error.as_deref()),
            (Status::Panic, Some("index out of bounds"))
        );
        let memory = classify(
            "a",
            &exit("", "memory allocation of 8 bytes failed\n", false),
            None,
            0,
        );
        assert_eq!(memory.status, Status::Memory);
        let timeout = ChildExit {
            timed_out: true,
            ..ChildExit::default()
        };
        assert_eq!(classify("a", &timeout, None, 0).status, Status::Timeout);
        let signal = ChildExit {
            code: None,
            ..ChildExit::default()
        };
        let crash = classify("a", &signal, None, 0);
        assert_eq!(
            (crash.status, crash.error.as_deref()),
            (Status::Crash, Some("ended by a signal"))
        );
        let garbage = classify("a", &exit("not json", "", true), None, 0);
        assert_eq!(garbage.status, Status::Crash);
    }

    #[test]
    fn the_expected_errors_file_is_strict() {
        let text = "# comment\n\ncorpus/a.docx\tencrypted\ncorpus/b.docx\t binary Word file \n";
        let expected = parse_expected(text).unwrap();
        assert_eq!(
            expected.get("corpus/b.docx").map(String::as_str),
            Some("binary Word file")
        );
        assert!(parse_expected("a.docx encrypted").is_err());
        assert!(parse_expected("a.docx\t").is_err());
        assert!(parse_expected("a.docx\tx\na.docx\ty").is_err());
    }

    fn file(path: &str, status: Status) -> FileResult {
        FileResult {
            path: path.to_owned(),
            status,
            error: None,
            expected_reason: None,
            duration_ms: 0,
            peak_rss_kb: None,
            chars: None,
            diagnostics: None,
            scores: None,
            score_error: None,
            render_error: None,
            layout_report: None,
            content: None,
            content_error: None,
            stories_not_shown: None,
            broken_links: Vec::new(),
        }
    }

    #[test]
    fn changes_against_the_baseline() {
        let before = Report::new(vec![
            file("a", Status::Opened),
            file("b", Status::ExpectedError),
            file("c", Status::UnexpectedError),
            file("d", Status::Opened),
            file("f", Status::Opened),
            file("g", Status::Panic),
        ]);
        let baseline = Baseline::of(&before);
        let after = Report::new(vec![
            file("a", Status::Panic),
            file("b", Status::ExpectedError),
            file("c", Status::Opened),
            file("e", Status::Opened),
            file("f", Status::ExpectedError),
            file("g", Status::Timeout),
        ]);
        let changes = compare(&baseline, &after);
        assert_eq!(changes.worse.len(), 5, "{:?}", changes.worse);
        assert_eq!(changes.worse_files.len(), 5);
        assert!(changes.worse[0].starts_with("a: opened in the baseline, now panic"));
        assert!(changes.worse[1].starts_with("d: in the baseline but not in this run"));
        assert!(changes.worse[2].starts_with("f: opened in the baseline, now expected-error"));
        assert!(changes.worse[3].starts_with("g: panic in the baseline, now timeout"));
        assert!(changes.worse[4].starts_with("e: not in the baseline"));
        assert_eq!(
            changes.better,
            ["c: unexpected-error in the baseline, now opened"]
        );
        let same = compare(&baseline, &before);
        assert!(same.worse.is_empty() && same.better.is_empty());
    }

    fn scored(path: &str, text_score: f64, ssim_mean: f64) -> FileResult {
        let mut result = file(path, Status::Opened);
        result.scores = Some(Scores {
            pages: 1,
            ref_pages: 1,
            text_score,
            lines: 1,
            lines_agreeing: 1,
            line_agreement: 1.0,
            words: 1,
            words_matched: 1,
            dx_median: Some(0.0),
            dx_p95: Some(0.0),
            dy_median: Some(0.0),
            dy_p95: Some(0.0),
            page_breaks: 0,
            page_breaks_agreeing: 0,
            page_break_agreement: None,
            ssim: vec![ssim_mean],
            ssim_mean,
            ssim_min: ssim_mean,
            pdf_valid: None,
            fonts_not_embedded: None,
            word_fonts: None,
            word_fonts_complete: None,
            word_font_characters: None,
            word_text_fonts: None,
            pdf_fonts: None,
        });
        result
    }

    #[test]
    fn scores_move_beyond_the_tolerance_only() {
        let before = Report::new(vec![
            scored("a", 0.99, 0.95),
            scored("b", 0.99, 0.95),
            scored("c", 0.99, 0.95),
            scored("d", 0.99, 0.95),
        ]);
        let baseline = Baseline::of(&before);
        assert_eq!(baseline.scores["a"]["ssim_mean"], 0.95);
        assert!(!baseline.scores["a"].contains_key("page_break_agreement"));
        let mut lost = file("d", Status::Opened);
        lost.score_error = Some("pdftoppm failed".to_owned());
        let after = Report::new(vec![
            scored("a", 0.985, 0.955),
            scored("b", 0.97, 0.95),
            scored("c", 0.99, 0.97),
            lost,
            scored("e", 1.0, 1.0),
        ]);
        let changes = compare(&baseline, &after);
        assert_eq!(
            changes.better,
            [
                "c: ssim_mean 0.95 in the baseline, now 0.97",
                "c: ssim_min 0.95 in the baseline, now 0.97"
            ]
        );
        assert!(
            changes
                .worse
                .contains(&"b: text_score 0.99 in the baseline, now 0.97".to_owned()),
            "{:?}",
            changes.worse
        );
        assert!(
            changes
                .worse
                .contains(&"d: scored in the baseline, now pdftoppm failed".to_owned()),
            "{:?}",
            changes.worse
        );
        assert!(
            changes
                .worse
                .iter()
                .any(|line| line.starts_with("e: scored, but the baseline has no scores")),
            "{:?}",
            changes.worse
        );
        assert!(
            !changes
                .worse
                .iter()
                .chain(&changes.better)
                .any(|line| line.starts_with("a:")),
            "a moved by less than 0.01"
        );
        let json =
            serde_json::to_string(&Baseline::of(&Report::new(vec![file("x", Status::Opened)])))
                .unwrap();
        assert!(!json.contains("scores"), "no scores, no key: {json}");
    }

    /// Three changes that each take 0.006 from a score: the baseline accepted after the first
    /// keeps the recorded score, so the second fails, 0.012 below it, and so does the third.
    #[test]
    fn small_losses_add_up_against_the_recorded_score() {
        let mut baseline = Baseline::of(&Report::new(vec![scored("a", 0.99, 0.95)]));
        let mut passed = Vec::new();
        for ssim in [0.944, 0.938, 0.932] {
            let run = Report::new(vec![scored("a", 0.99, ssim)]);
            let changes = compare(&baseline, &run);
            passed.push(changes.worse.is_empty());
            if changes.worse.is_empty() {
                baseline = baseline.updated(&run);
            } else {
                let line = format!("a: ssim_mean 0.95 in the baseline, now {ssim}");
                assert!(changes.worse.contains(&line), "{:?}", changes.worse);
            }
        }
        assert_eq!(passed, [true, false, false]);
        assert_eq!(baseline.scores["a"]["ssim_mean"], 0.95);
    }

    #[test]
    fn a_move_by_just_the_tolerance_is_within_it_wherever_it_starts() {
        for score in 0..=9900 {
            let (low, high) = (f64::from(score) / 1e4, f64::from(score + 100) / 1e4);
            let more = f64::from(score + 101) / 1e4;
            assert!(
                movement(high, low).is_eq() && movement(low, high).is_eq(),
                "{low}"
            );
            assert!(
                movement(more, low).is_lt() && movement(low, more).is_gt(),
                "{low}"
            );
        }
    }

    #[test]
    fn an_update_records_the_scores_that_moved_beyond_the_tolerance() {
        let baseline = Baseline::of(&Report::new(vec![
            scored("falls", 0.99, 0.95),
            scored("gone", 0.99, 0.95),
            scored("no longer scored", 0.99, 0.95),
            scored("rises", 0.97, 0.95),
            scored("stays", 0.99, 0.95),
        ]));
        let mut breaks = scored("stays", 0.981, 0.959);
        if let Some(scores) = &mut breaks.scores {
            scores.page_break_agreement = Some(0.5);
        }
        let run = Report::new(vec![
            scored("falls", 0.985, 0.93),
            scored("new", 0.8, 0.7),
            file("no longer scored", Status::UnexpectedError),
            scored("rises", 0.975, 0.97),
            breaks,
        ]);
        let updated = baseline.updated(&run);
        // Each score for itself: `falls` keeps its text score, `rises` too. A score the
        // baseline did not have is recorded as measured.
        let scores = |path: &str, metric: &str| updated.scores.get(path)?.get(metric).copied();
        assert_eq!(scores("falls", "text_score"), Some(0.99));
        assert_eq!(scores("falls", "ssim_mean"), Some(0.93));
        assert_eq!(scores("rises", "text_score"), Some(0.97));
        assert_eq!(scores("rises", "ssim_mean"), Some(0.97));
        assert_eq!(scores("stays", "text_score"), Some(0.99));
        assert_eq!(scores("stays", "ssim_mean"), Some(0.95));
        assert_eq!(scores("stays", "page_break_agreement"), Some(0.5));
        assert_eq!(scores("new", "text_score"), Some(0.8));
        assert_eq!(updated.scores.len(), 4, "{:?}", updated.scores);
        // The statuses are the run's, and the run passes against what it wrote.
        assert_eq!(updated.files, Baseline::of(&run).files);
        let changes = compare(&updated, &run);
        assert!(
            changes.worse.is_empty() && changes.better.is_empty(),
            "{changes:?}"
        );
    }

    /// #883: a mean SSIM is never recorded below the SSIM of the lowest page: of a pair that
    /// would come out so, both are recorded as measured, whichever of the two moved.
    #[test]
    fn an_update_keeps_the_mean_ssim_at_or_above_the_lowest_page() {
        let pages = |path: &str, text: f64, mean: f64, lowest: f64| {
            let mut result = scored(path, text, mean);
            if let Some(scores) = &mut result.scores {
                scores.ssim_min = lowest;
            }
            result
        };
        let baseline = Baseline::of(&Report::new(vec![
            pages("the lowest page rises", 0.99, 0.9925, 0.981),
            pages("the mean falls", 0.99, 0.95, 0.945),
            pages("the lowest page rises to the mean", 0.99, 0.95, 0.93),
            pages("the lowest page rises, but not as far", 0.99, 0.95, 0.9),
            pages("the mean falls, but not as far", 0.99, 0.95, 0.9),
        ]));
        let updated = baseline.updated(&Report::new(vec![
            pages("the lowest page rises", 0.985, 0.9981, 0.9945),
            pages("the mean falls", 0.985, 0.939, 0.938),
            pages("the lowest page rises to the mean", 0.985, 0.955, 0.95),
            pages("the lowest page rises, but not as far", 0.985, 0.955, 0.94),
            pages("the mean falls, but not as far", 0.985, 0.93, 0.895),
        ]));
        let recorded = |path: &str| {
            let scores = &updated.scores[path];
            (scores["ssim_mean"], scores["ssim_min"])
        };
        assert_eq!(recorded("the lowest page rises"), (0.9981, 0.9945));
        assert_eq!(recorded("the mean falls"), (0.939, 0.938));
        // A pair that can be keeps the score that moved by no more than the tolerance.
        assert_eq!(recorded("the lowest page rises to the mean"), (0.95, 0.95));
        assert_eq!(
            recorded("the lowest page rises, but not as far"),
            (0.95, 0.94)
        );
        assert_eq!(recorded("the mean falls, but not as far"), (0.93, 0.9));
        // The other scores stay each for itself.
        for scores in updated.scores.values() {
            assert_eq!(scores["text_score"], 0.99);
        }
    }

    /// A file that regressed in two scores, or in its status and its scores, is one file
    /// with several changes (#129).
    #[test]
    fn changes_count_files_apart_from_lines() {
        let baseline = Baseline::of(&Report::new(vec![
            scored("a", 0.99, 0.95),
            scored("b", 0.99, 0.95),
        ]));
        let mut panicked = scored("b", 0.99, 0.95);
        (panicked.status, panicked.scores) = (Status::Panic, None);
        let changes = compare(
            &baseline,
            &Report::new(vec![scored("a", 0.5, 0.5), panicked]),
        );
        // a: three scores dropped (ssim_min moves with ssim_mean here); b: its status and its
        // scores.
        assert_eq!(changes.worse.len(), 5, "{:?}", changes.worse);
        assert_eq!(
            changes
                .worse_files
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(files_and_changes(2, 5), "2 files (5 changes)");
        assert_eq!(files_and_changes(1, 1), "1 file");
        assert_eq!(files_and_changes(3, 3), "3 files");
        let better = compare(
            &baseline,
            &Report::new(vec![scored("a", 1.0, 1.0), scored("b", 0.99, 0.95)]),
        );
        assert_eq!((better.better.len(), better.better_files.len()), (2, 1));
        assert_eq!(better.better_count(), "1 file (2 changes)");
        assert_eq!(changes.worse_count(), "2 files (5 changes)");
    }

    #[test]
    fn memory_over_the_limit_fails_the_file() {
        let mut result = file("a", Status::Opened);
        result.peak_rss_kb = Some(1024 * 1024);
        check_memory(&mut result, 1024);
        assert_eq!(result.status, Status::Opened);
        result.peak_rss_kb = Some(1024 * 1024 + 1);
        result.expected_reason = Some("listed".to_owned());
        check_memory(&mut result, 1024);
        assert_eq!(result.status, Status::Memory);
        assert_eq!(result.expected_reason, None);
        assert_eq!(
            result.error.as_deref(),
            Some("peak memory 1025 MiB, over the limit of 1024 MiB")
        );
    }

    #[test]
    fn the_report_is_sorted_and_counted() {
        let report = Report::new(vec![
            file("b", Status::Opened),
            file("a", Status::Opened),
            file("c", Status::Panic),
        ]);
        assert_eq!(report.files[0].path, "a");
        assert_eq!(report.summary.get(&Status::Opened), Some(&2));
        let json = serde_json::to_string(&Baseline::of(&report)).unwrap();
        assert_eq!(
            json,
            r#"{"format":1,"files":{"a":"opened","b":"opened","c":"panic"}}"#
        );
    }
}
