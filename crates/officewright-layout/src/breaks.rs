//! Where a line may end: the Unicode line breaking algorithm (UAX #14) over a paragraph's
//! text, with Word's own rules on top.
//!
//! The text is the paragraph's text as it is drawn, with one character standing for
//! each piece that is not text (see [`PLACEHOLDER_OBJECT`] and the others), so that UAX
//! #14 sees what is around each break.

// reason: the layout itself uses this once pagination (plan PR 8) lays out pages; until
// then only the tests and the `fuzzing` module do.
#![cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]

use unicode_linebreak::{BreakOpportunity, linebreaks};

/// Stands for an inline object: UAX #14 class Contingent Break (CB), so a line may end
/// before and after it.
pub(crate) const PLACEHOLDER_OBJECT: char = '\u{FFFC}';
/// Stands for a line, page or column break: class Mandatory Break (BK), so the line ends
/// after it.
pub(crate) const PLACEHOLDER_BREAK: char = '\u{2028}';
/// Stands for a tab: class Break After, so a line may end after it but not before it.
pub(crate) const PLACEHOLDER_TAB: char = '\t';
/// Stands for a note reference or a note's own mark: class Word Joiner (WJ), so the mark
/// stays with the word before it.
pub(crate) const PLACEHOLDER_MARK: char = '\u{2060}';

/// Stands for a check box, the character that looks like one: class Alphabetic (AL), so a line
/// ends beside it where it would beside a letter. That Word's lines do is a hypothesis: no line
/// of the references ends beside a box (`E-form-fields.docx`, where each has a space on both
/// sides, and `E-row-break-fields.docx`, where each starts a line).
pub(crate) const PLACEHOLDER_CHECK_BOX: char = '\u{2610}';

/// How a line may end at a place in the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opportunity {
    /// The line may end here.
    Allowed,
    /// The line ends here.
    Mandatory,
}

/// The places where a line may end, by the byte offset in the text at which the next
/// line would start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BreakMap {
    breaks: Vec<(usize, Opportunity)>,
}

impl BreakMap {
    /// The places in `text` where a line may end. With `word_wrap` off (`w:wordWrap`),
    /// a line may also end between any two characters of a word, in the scripts that
    /// separate words by spaces only (MS-OI29500 2.1.67 b).
    pub(crate) fn new(text: &str, word_wrap: bool) -> Self {
        // Word keeps the words of Korean text whole, as it does Latin ones, where UAX #14
        // lets a line end between two syllables: `E-solidus-break.docx` and `-14`, case 20,
        // take «한국/조선» to the next line whole. So Hangul counts as Latin letters here.
        // Hypotheses until a Word render: that a line then ends beside a Chinese character
        // and not between a syllable and a letter, a digit or a comma, as beside Latin
        // letters; and that UAX #14's breaks stand with word wrap off.
        let latin: Option<String> = (word_wrap && text.chars().any(hangul)).then(|| {
            let letter = |ch| if hangul(ch) { LATIN_LETTER } else { ch };
            text.chars().map(letter).collect()
        });
        let mut breaks: Vec<(usize, Opportunity)> = linebreaks(latin.as_deref().unwrap_or(text))
            .map(|(at, opportunity)| {
                let opportunity = match opportunity {
                    BreakOpportunity::Mandatory => Opportunity::Mandatory,
                    BreakOpportunity::Allowed => Opportunity::Allowed,
                };
                (at, opportunity)
            })
            .collect();
        // Word ends no line right after a solidus before a letter, a digit or a dash, where
        // UAX #14 lets a line end before a letter: `E-solidus-break.docx` and `-14`, cases 01
        // to 09, 14 and 20, and the Word references of tests/corpus, where no line ends there
        // though 507 of their words hold one (contract-ec-data-processing-clauses-el takes
        // «της/των» to the next line whole, form-ec-state-aid-notification-de its URLs). It
        // ends one before an inline object (case 13), before Chinese text, its brackets and
        // fullwidth letters (cases 15 to 19), and with word wrap off (case 21). That Japanese
        // and the other scripts `spaced` leaves out are as Chinese is a hypothesis.
        breaks.retain(|&(at, opportunity)| {
            let after_solidus = text.get(..at).is_some_and(|before| before.ends_with('/'));
            let next = text.get(at..).and_then(|after| after.chars().next());
            opportunity == Opportunity::Mandatory
                || !word_wrap
                || !after_solidus
                || next.is_some_and(|ch| ch == PLACEHOLDER_OBJECT || !spaced(ch) || fullwidth(ch))
        });
        if !word_wrap {
            let mut extra = Vec::new();
            // The last character that is not a mark or joiner of the one before it.
            let mut base: Option<char> = None;
            for (at, ch) in text.char_indices() {
                // A word joiner (a note mark's placeholder among them) keeps the
                // characters on both sides together.
                if matches!(ch, '\u{2060}' | '\u{FEFF}') {
                    base = None;
                    continue;
                }
                if crate::itemize::attaches(ch) {
                    continue;
                }
                if base.is_some_and(|before| wordy(before) && wordy(ch)) {
                    extra.push((at, Opportunity::Allowed));
                }
                base = Some(ch);
            }
            breaks.extend(extra);
            breaks.sort_by_key(|&(at, _)| at);
            // A break the algorithm found wins over one added here.
            breaks.dedup_by(|later, earlier| {
                if later.0 == earlier.0 {
                    if later.1 == Opportunity::Mandatory {
                        earlier.1 = Opportunity::Mandatory;
                    }
                    true
                } else {
                    false
                }
            });
        }
        Self { breaks }
    }

    /// How a line may end before byte `at`; `None` when it may not.
    pub(crate) fn at(&self, at: usize) -> Option<Opportunity> {
        self.breaks
            .binary_search_by_key(&at, |&(offset, _)| offset)
            .ok()
            .and_then(|index| self.breaks.get(index))
            .map(|&(_, opportunity)| opportunity)
    }

    /// The places, in order.
    #[cfg(test)]
    pub(crate) fn all(&self) -> &[(usize, Opportunity)] {
        &self.breaks
    }
}

/// Stands for a letter of Hangul in the text UAX #14 is asked about: a Latin letter (class
/// AL) of as many bytes in UTF-8, so that each break keeps its place.
const LATIN_LETTER: char = '\u{A730}';

/// Whether `ch` is a syllable or letter of Hangul. Each takes three bytes in UTF-8.
fn hangul(ch: char) -> bool {
    use unicode_script::{Script, UnicodeScript};
    ch.is_alphabetic() && ch.script() == Script::Hangul
}

/// Whether `ch` is punctuation of Chinese and Japanese text or a fullwidth form, which
/// [`spaced`] counts by its script among those of other text.
fn fullwidth(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{303F}'
            | '\u{FE30}'..='\u{FE4F}'
            | '\u{FF01}'..='\u{FF60}'
            | '\u{FFE0}'..='\u{FFE6}'
    )
}

/// Whether `ch` is a letter or digit of a script that separates words by spaces.
fn wordy(ch: char) -> bool {
    ch.is_alphanumeric() && spaced(ch)
}

/// Whether `ch` is of a script that separates words by spaces, unlike Chinese, Japanese,
/// Thai, Lao, Khmer and Myanmar, which a line may break inside anyway or which need a
/// dictionary.
fn spaced(ch: char) -> bool {
    use unicode_script::{Script, UnicodeScript};
    !matches!(
        ch.script(),
        Script::Han
            | Script::Hiragana
            | Script::Katakana
            | Script::Bopomofo
            | Script::Thai
            | Script::Lao
            | Script::Khmer
            | Script::Myanmar
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(map: &BreakMap) -> Vec<usize> {
        map.all()
            .iter()
            .filter(|(_, opportunity)| *opportunity == Opportunity::Allowed)
            .map(|&(at, _)| at)
            .collect()
    }

    #[test]
    fn a_line_ends_after_spaces_and_at_the_end() {
        let map = BreakMap::new("one two  three", true);
        assert_eq!(allowed(&map), [4, 9]);
        assert_eq!(map.at(14), Some(Opportunity::Mandatory));
        assert_eq!(map.at(3), None);
        assert_eq!(map.at(4), Some(Opportunity::Allowed));
    }

    #[test]
    fn placeholders_break_as_the_pieces_they_stand_for() {
        // A line may end before and after an object.
        let text = format!("a{PLACEHOLDER_OBJECT}b");
        let map = BreakMap::new(&text, true);
        assert_eq!(allowed(&map), [1, 1 + PLACEHOLDER_OBJECT.len_utf8()]);
        // A line ends after a break.
        let text = format!("a{PLACEHOLDER_BREAK}b");
        let map = BreakMap::new(&text, true);
        assert_eq!(
            map.at(1 + PLACEHOLDER_BREAK.len_utf8()),
            Some(Opportunity::Mandatory)
        );
        // After a tab, not before it.
        let map = BreakMap::new("a\tb", true);
        assert_eq!(allowed(&map), [2]);
        // A note mark stays with the word before it and the word after it.
        let text = format!("word{PLACEHOLDER_MARK}more");
        assert!(allowed(&BreakMap::new(&text, true)).is_empty());
        let text = format!("word{PLACEHOLDER_MARK} more");
        assert_eq!(
            allowed(&BreakMap::new(&text, true)),
            [4 + PLACEHOLDER_MARK.len_utf8() + 1]
        );
        // A check box is a letter of the word it stands in, also with word wrap off.
        let text =
            format!("a{PLACEHOLDER_CHECK_BOX}{PLACEHOLDER_CHECK_BOX}b {PLACEHOLDER_CHECK_BOX} c");
        let words = [text.find(' ').unwrap_or(0) + 1, text.len() - 1];
        assert_eq!(allowed(&BreakMap::new(&text, true)), words);
        assert_eq!(allowed(&BreakMap::new(&text, false)), words);
    }

    #[test]
    fn a_line_does_not_end_right_after_a_solidus() {
        // Only after the spaces, also in a URL and after digits.
        let text = "της/των and/or http://a.b/c 2016/679/EU x";
        let spaces: Vec<usize> = text.match_indices(' ').map(|(at, _)| at + 1).collect();
        assert_eq!(allowed(&BreakMap::new(text, true)), spaces);
        // Not before a dash, after which one ends (case 14).
        assert_eq!(allowed(&BreakMap::new("and/—or", true)), [7]);
        // A line still ends after the space after one, and with word wrap off, where it may
        // end between the letters too (`E-solidus-break.docx`, case 21).
        assert_eq!(allowed(&BreakMap::new("a/ b", true)), [3]);
        assert_eq!(allowed(&BreakMap::new("ab/cd", false)), [1, 3, 4]);
        // And before an object and Chinese text, whatever it starts with (cases 13 and 15 to
        // 19), but not before a closing bracket.
        let object = PLACEHOLDER_OBJECT.to_string();
        for after in [
            object.as_str(),
            "京",
            "「京」",
            "（京）",
            "︵京︶",
            "Ａ",
            "１",
            "￥",
        ] {
            let text = format!("東/{after}");
            assert_eq!(
                allowed(&BreakMap::new(&text, true)).first(),
                Some(&4),
                "{text}"
            );
        }
        assert!(allowed(&BreakMap::new("（a/）", true)).is_empty());
    }

    #[test]
    fn a_line_ends_in_no_word_of_hangul() {
        // `E-solidus-break.docx`, case 20: Word takes the whole of «한국/조선» to the next
        // line. A line ends after the space, and beside a Chinese character.
        assert_eq!(allowed(&BreakMap::new("20 한국/조선", true)), [3]);
        assert_eq!(allowed(&BreakMap::new("한국어 문서", true)), [10]);
        assert_eq!(allowed(&BreakMap::new("한국人", true)), [6]);
        // Conjoining, compatibility and halfwidth letters, and a syllable beside a letter, a
        // digit and a comma.
        for word in ["\u{1112}\u{1161}\u{1100}", "ㄱㄴ", "ﾡﾢ", "한a1국,조"] {
            assert!(allowed(&BreakMap::new(word, true)).is_empty(), "{word}");
        }
        // A sign of the Hangul script that is no letter is not taken for one: a line ends
        // between two circled letters, as UAX #14 has it (a hypothesis).
        assert_eq!(allowed(&BreakMap::new("㉠㉡", true)), [3]);
        // With word wrap off, between any two syllables, after the solidus and after a comma.
        assert_eq!(allowed(&BreakMap::new("한국/조선", false)), [3, 7, 10]);
        assert_eq!(allowed(&BreakMap::new("국,조", false)), [4]);
    }

    #[test]
    fn soft_hyphens_and_no_break_spaces() {
        // After a soft hyphen, not at a no-break space or a no-break hyphen.
        let map = BreakMap::new("ab\u{00AD}cd e\u{00A0}f g\u{2011}h", true);
        assert_eq!(allowed(&map), [4, 7, 12]);
    }

    #[test]
    fn without_word_wrap_words_break_between_any_two_characters() {
        let map = BreakMap::new("ab cd", false);
        assert_eq!(allowed(&map), [1, 3, 4]);
        // Not before a mark, and not inside Chinese, which UAX #14 breaks anyway.
        let map = BreakMap::new("a\u{0301}b", false);
        assert_eq!(allowed(&map), [3]);
        let map = BreakMap::new("中文字", false);
        assert_eq!(allowed(&map), [3, 6]);
        // Thai needs a dictionary: no breaks inside its words either way.
        assert!(allowed(&BreakMap::new("ภาษาไทย", false)).is_empty());
        // A note mark stays with the words on both sides.
        let text = format!("word{PLACEHOLDER_MARK}more");
        assert_eq!(
            allowed(&BreakMap::new(&text, false)),
            [
                1,
                2,
                3,
                5 + PLACEHOLDER_MARK.len_utf8(),
                6 + PLACEHOLDER_MARK.len_utf8(),
                7 + PLACEHOLDER_MARK.len_utf8()
            ]
        );
    }
}
