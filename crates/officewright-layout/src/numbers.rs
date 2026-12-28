//! Numbers as text, in the formats of page numbers, fields and list labels.

use crate::ir::{FieldCase, NumberFormat};

/// The marks of [`NumberFormat::Chicago`], in order; after the last they start again,
/// doubled, then tripled, up to [`CHICAGO_REPEATS`] times.
const CHICAGO: [char; 4] = ['*', '\u{2020}', '\u{2021}', '\u{00A7}'];

/// The most times a Chicago mark is repeated: after 120, thirty `§`, Word starts again at
/// one `*`, so that 121 is `*`, 200 twenty `§`, 257 five `*` and 1000 ten `§`, as Word's
/// reference `E-number-formats-limits` shows (#708). MS-OI29500 2.1.548 k says Word
/// writes no sequence number past 116, but its references show the marks go on.
const CHICAGO_REPEATS: u32 = 30;

/// The longest a letter number is written: Word repeats one letter for each 26 past the
/// first round, up to 30 letters (780 is `ZZZ…Z`, 781 cannot be represented, as Word's
/// references `E-number-formats` and `E-number-formats-letters` show).
const MAX_LETTERS: u32 = 30;

/// The largest number written as a Roman numeral, its thousands as repeated `M`: Word
/// writes 32767 as thirty-two `M` and `DCCLXVII`, and gives its error text from 32768 on,
/// in capitals and small letters alike (`E-number-formats-roman`, cases 11 and 12, #707).
/// The references show it for the switches `\* ROMAN` and `\* roman` only: that a page
/// number in the format of its section stops at the same number, with the same text, is a
/// hypothesis. No numeral is longer than 43 letters (31888).
const MAX_ROMAN: u32 = 32_767;

/// The largest number written in hex. Word writes 32768 as `8000` and 65536 as its error
/// text (`E-number-formats-limits`, #707); that it stops after `FFFF`, the largest number
/// of four hex digits, is a hypothesis until a reference shows a number between them.
const MAX_HEX: u32 = 0xFFFF;

/// The largest number written in words. A hypothesis from Microsoft's knowledge base
/// article Q97591 (Word 97), whose limits for letters and Roman numerals Word's
/// references show to be out of date, until a reference shows this one.
const MAX_WORDS: u32 = 999_999;

/// What Word writes for a number its format cannot represent.
pub(crate) const UNREPRESENTABLE: &str = "Error! Number cannot be represented in specified format.";

/// The language of numbers in words and of ordinals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Words {
    /// English, which the layout also writes for every language it has no words for.
    #[default]
    English,
    /// German.
    German,
}

impl Words {
    /// The language of a BCP 47 tag, and whether the layout has words for it: English
    /// for `en` and for no tag, German for `de`.
    pub(crate) fn of(tag: Option<&str>) -> (Self, bool) {
        let primary = tag.map(|tag| {
            tag.split(['-', '_'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
        });
        match primary.as_deref() {
            None | Some("en" | "") => (Self::English, true),
            Some("de") => (Self::German, true),
            Some(_) => (Self::English, false),
        }
    }
}

/// A number as its format writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Written {
    /// As the format says.
    Text(String),
    /// In decimal, since the layout does not write the format.
    Decimal(String),
    /// Not at all: the format cannot represent the number, and Word writes
    /// [`UNREPRESENTABLE`] in a field.
    Unrepresentable,
}

/// How a list label's or a note's number is written otherwise than its format says, for
/// the report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Departures {
    /// In decimal, since the layout does not write the format.
    pub(crate) unsupported: bool,
    /// In decimal, since the format cannot represent the number.
    pub(crate) unrepresentable: bool,
    /// In English words or with an English suffix, since the layout has no words for the
    /// language.
    pub(crate) language: bool,
}

impl Departures {
    /// Adds the departures of `other`.
    pub(crate) fn add(&mut self, other: Self) {
        self.unsupported |= other.unsupported;
        self.unrepresentable |= other.unrepresentable;
        self.language |= other.language;
    }
}

/// `number` written in `format` for a list label or a note, with words and ordinals in
/// the language of the BCP 47 tag `language`; a number the format cannot represent in
/// decimal. How it departs from the format goes to the report. Unlike a field, a label or
/// note starts its letters again at `a` past [`MAX_LETTERS`] letters and starts its
/// English words with a capital, as Word's reference `E-number-formats-labels` shows
/// (cases 02, 05, 06, 11, 13, 14 and 18); that capital letters start again as small ones
/// do is a hypothesis.
pub(crate) fn number_text(
    number: u32,
    format: &NumberFormat,
    language: Option<&str>,
) -> (String, Departures) {
    let (words, known) = Words::of(language);
    let mut departures = Departures {
        language: !known && in_language(format),
        ..Departures::default()
    };
    let number = match format {
        NumberFormat::LowerLetter | NumberFormat::UpperLetter if number > 0 => {
            (number - 1) % (26 * MAX_LETTERS) + 1
        }
        _ => number,
    };
    let text = match written(number, format, words) {
        Written::Text(text)
            if words == Words::English
                && matches!(
                    format,
                    NumberFormat::CardinalText | NumberFormat::OrdinalText
                ) =>
        {
            cased(text, FieldCase::FirstCap)
        }
        Written::Text(text) => text,
        Written::Decimal(text) => {
            departures.unsupported = true;
            text
        }
        Written::Unrepresentable => {
            departures.unrepresentable = true;
            number.to_string()
        }
    };
    (text, departures)
}

/// Whether `format` writes words or suffixes of a language.
pub(crate) fn in_language(format: &NumberFormat) -> bool {
    matches!(
        format,
        NumberFormat::Ordinal
            | NumberFormat::CardinalText
            | NumberFormat::OrdinalText
            | NumberFormat::DollarText
    )
}

/// `number` written in `format`, with words and ordinals in the language `words`.
pub(crate) fn written(number: u32, format: &NumberFormat, words: Words) -> Written {
    let text = match format {
        NumberFormat::Decimal => number.to_string(),
        NumberFormat::DecimalZero => format!("{number:02}"),
        NumberFormat::NumberInDash => format!("- {number} -"),
        NumberFormat::LowerLetter => return letters(number, false),
        NumberFormat::UpperLetter => return letters(number, true),
        NumberFormat::LowerRoman | NumberFormat::UpperRoman if number > MAX_ROMAN => {
            return Written::Unrepresentable;
        }
        NumberFormat::LowerRoman => roman(number).to_lowercase(),
        NumberFormat::UpperRoman => roman(number),
        NumberFormat::Ordinal => match words {
            Words::English => ordinal(number),
            Words::German => format!("{number}."),
        },
        NumberFormat::CardinalText | NumberFormat::OrdinalText | NumberFormat::DollarText
            if number > MAX_WORDS =>
        {
            return Written::Unrepresentable;
        }
        NumberFormat::CardinalText => in_words(number, false, words),
        NumberFormat::OrdinalText => in_words(number, true, words),
        NumberFormat::DollarText => {
            let and = match words {
                Words::English => "and",
                // A hypothesis until a Word reference shows German dollar text.
                Words::German => "und",
            };
            format!("{} {and} 00/100", in_words(number, false, words))
        }
        NumberFormat::Hex if number > MAX_HEX => return Written::Unrepresentable,
        NumberFormat::Hex => format!("{number:X}"),
        NumberFormat::Chicago => chicago(number),
        NumberFormat::Bullet | NumberFormat::None => String::new(),
        NumberFormat::Other(_) => return Written::Decimal(number.to_string()),
    };
    Written::Text(text)
}

/// `text`, a field's computed value, in the case of its `\*` case switches. Word writes 27
/// in CardText with `\* Caps` as "Twenty-Seven" and in OrdText with `\* Upper` as
/// "TWENTY-SEVENTH" (`word-rules/E-number-formats-limits.docx`, page 16, #700): a word
/// starts at a letter that follows no letter or digit, as after the hyphen. That a digit is
/// part of a word (27 in Ordinal with `\* Caps` stays "27th"), `Lower` and `FirstCap`, that
/// `Caps` and `FirstCap` leave a word's other letters as they are, and the case of letters
/// other than English ones are hypotheses until a reference shows them.
pub(crate) fn cased(text: String, case: FieldCase) -> String {
    let caps = match case {
        FieldCase::AsWritten => return text,
        FieldCase::Upper => return text.to_uppercase(),
        FieldCase::Lower => return text.to_lowercase(),
        FieldCase::LowerCaps => return cased(text.to_lowercase(), FieldCase::Caps),
        FieldCase::LowerFirstCap => return cased(text.to_lowercase(), FieldCase::FirstCap),
        FieldCase::Caps => true,
        FieldCase::FirstCap => false,
    };
    let mut out = String::with_capacity(text.len());
    // Whether the character before is a letter or a digit, and whether the first word
    // has started.
    let (mut in_word, mut started) = (false, false);
    for ch in text.chars() {
        if ch.is_alphabetic() && !in_word && (caps || !started) {
            out.extend(ch.to_uppercase());
        } else {
            out.push(ch);
        }
        in_word = ch.is_alphanumeric();
        started |= in_word;
    }
    out
}

/// `number` as letters: a to z, then aa to zz, then aaa, one letter repeated once more
/// for each round of 26, up to [`MAX_LETTERS`]; 0 as nothing, as Word writes it.
fn letters(number: u32, upper: bool) -> Written {
    if number == 0 {
        return Written::Text(String::new());
    }
    let index = (number - 1) % 26;
    let repeats = (number - 1) / 26 + 1;
    if repeats > MAX_LETTERS {
        return Written::Unrepresentable;
    }
    let base = if upper { b'A' } else { b'a' };
    let letter = char::from(base + index as u8);
    Written::Text(std::iter::repeat_n(letter, repeats as usize).collect())
}

/// `number`, at most [`MAX_ROMAN`], in capital Roman numerals, thousands as repeated `M`;
/// 0 as nothing, as Word writes it.
fn roman(number: u32) -> String {
    const PARTS: [(u32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut rest = number;
    let mut text = String::new();
    for (value, part) in PARTS {
        while rest >= value {
            text.push_str(part);
            rest -= value;
        }
    }
    text
}

/// `number` with its English ordinal suffix: 0th, 1st, 2nd, 3rd, 4th, 11th, 12th, 13th,
/// 21st.
fn ordinal(number: u32) -> String {
    // Each suffix after a digit that takes it, as it is read: the digit is left out.
    let example = match (number % 10, number % 100) {
        (_, 11..=13) => "4th",
        (1, _) => "1st",
        (2, _) => "2nd",
        (3, _) => "3rd",
        _ => "4th",
    };
    format!("{number}{}", example.get(1..).unwrap_or_default())
}

/// `number` in Chicago marks: *, †, ‡, §, then the same doubled, tripled, up to
/// [`CHICAGO_REPEATS`] times, and from one `*` again after that; 0 as decimal.
fn chicago(number: u32) -> String {
    if number == 0 {
        return number.to_string();
    }
    let cycle = CHICAGO.len() as u32 * CHICAGO_REPEATS;
    let place = (number - 1) % cycle;
    let index = (place % 4) as usize;
    let repeats = place / 4 + 1;
    let mark = CHICAGO.get(index).copied().unwrap_or('*');
    std::iter::repeat_n(mark, repeats as usize).collect()
}

/// The English words of 0 to 19.
const ENGLISH_ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];

/// The English words of the tens from 20 to 90, from index 2.
const ENGLISH_TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

/// The German words of 0 to 19.
const GERMAN_ONES: [&str; 20] = [
    "null",
    "eins",
    "zwei",
    "drei",
    "vier",
    "fünf",
    "sechs",
    "sieben",
    "acht",
    "neun",
    "zehn",
    "elf",
    "zwölf",
    "dreizehn",
    "vierzehn",
    "fünfzehn",
    "sechzehn",
    "siebzehn",
    "achtzehn",
    "neunzehn",
];

/// The German words of the tens from 20 to 90, from index 2.
const GERMAN_TENS: [&str; 10] = [
    "", "", "zwanzig", "dreißig", "vierzig", "fünfzig", "sechzig", "siebzig", "achtzig", "neunzig",
];

/// `number`, at most [`MAX_WORDS`], in words, as a cardinal (`twenty-seven`) or an
/// ordinal (`twenty-seventh`).
fn in_words(number: u32, ordinal: bool, words: Words) -> String {
    match words {
        Words::English => english(number, ordinal),
        Words::German => german(number, ordinal),
    }
}

/// `number` in English words as Word writes them: `one thousand six hundred sixty-five`,
/// with no `and`, and the ordinal by its last word (`sixty-fifth`, `four thousandth`).
fn english(number: u32, ordinal: bool) -> String {
    fn below_thousand(number: u32, parts: &mut Vec<String>) {
        let (hundreds, rest) = (number / 100, number % 100);
        if hundreds > 0 {
            parts.push(english_one(hundreds).to_owned());
            parts.push("hundred".to_owned());
        }
        if rest >= 20 {
            let tens = ENGLISH_TENS
                .get((rest / 10) as usize)
                .copied()
                .unwrap_or_default();
            match rest % 10 {
                0 => parts.push(tens.to_owned()),
                one => parts.push(format!("{tens}-{}", english_one(one))),
            }
        } else if rest > 0 {
            parts.push(english_one(rest).to_owned());
        }
    }
    let mut parts = Vec::new();
    if number == 0 {
        parts.push(english_one(0).to_owned());
    }
    let (thousands, rest) = (number / 1000, number % 1000);
    if thousands > 0 {
        below_thousand(thousands, &mut parts);
        parts.push("thousand".to_owned());
    }
    below_thousand(rest, &mut parts);
    if ordinal {
        if let Some(last) = parts.last_mut() {
            // The last word, or the last of a hyphenated pair, becomes the ordinal.
            let cut = last.rfind('-').map_or(0, |at| at + 1);
            let word = last.split_off(cut);
            last.push_str(&english_ordinal(&word));
        }
    }
    parts.join(" ")
}

/// The English word of 0 to 19.
fn english_one(number: u32) -> &'static str {
    ENGLISH_ONES
        .get(number as usize)
        .copied()
        .unwrap_or_default()
}

/// The ordinal of one English number word: `first`, `twelfth`, `twentieth`, `hundredth`.
fn english_ordinal(word: &str) -> String {
    match word {
        "one" => "first".to_owned(),
        "two" => "second".to_owned(),
        "three" => "third".to_owned(),
        "five" => "fifth".to_owned(),
        "eight" => "eighth".to_owned(),
        "nine" => "ninth".to_owned(),
        "twelve" => "twelfth".to_owned(),
        _ => match word.strip_suffix('y') {
            Some(stem) => format!("{stem}ieth"),
            None => format!("{word}th"),
        },
    }
}

/// The German word of 0 to 19 inside a longer number: 1 is `eins` without its `s`.
fn german_inner(number: u32) -> &'static str {
    let word = GERMAN_ONES
        .get(number as usize)
        .copied()
        .unwrap_or_default();
    if number == 1 {
        word.strip_suffix('s').unwrap_or(word)
    } else {
        word
    }
}

/// `number` in German words as one word with a capital, as Word writes them
/// (`Siebenundzwanzig`, `Siebenundzwanzigste`). Word's references `E-number-formats` and
/// `E-number-formats-languages` show 0, 1, 3, 7, 8, 16, 17, 21, 27, 100, 101, 1000, 1001,
/// 1665 and 999999: 100 and 101 as `Hundert` and `Hunderteins`, not `Einhundert…`, but
/// 1000 as `Eintausend`, and the ordinal of 7 as `Siebente` (#709). The rest follows
/// German grammar, a hypothesis until a reference shows Word's: the other numbers from 100
/// to 199 as `Hundert…` too (`Hundertsieben`); a hundred after thousands and a hundred
/// thousand as `einhundert` (`Eintausendeinhundert`, `Einhunderttausend`); the ordinals of
/// 2, 4 to 6, 9 to 15, 18 and 19, and of 7 at the end of a longer number
/// (`Hundertsiebente`).
fn german(number: u32, ordinal: bool) -> String {
    fn below_hundred(number: u32, text: &mut String) {
        if number < 20 {
            text.push_str(german_inner(number));
            return;
        }
        let one = number % 10;
        if one > 0 {
            text.push_str(german_inner(one));
            text.push_str("und");
        }
        text.push_str(
            GERMAN_TENS
                .get((number / 10) as usize)
                .copied()
                .unwrap_or_default(),
        );
    }
    /// `number` below 1000; `alone` when it is the whole number, not the thousands of a
    /// larger one: one hundred is then `hundert`, not `einhundert`, as Word writes it
    /// (`E-number-formats-languages`, #709). In the thousands, as in 100 000, it stays
    /// `einhundert`: a hypothesis until a reference shows one.
    fn below_thousand(number: u32, alone: bool, text: &mut String) {
        let (hundreds, rest) = (number / 100, number % 100);
        if hundreds > 0 {
            if !(alone && hundreds == 1) {
                below_hundred(hundreds, text);
            }
            text.push_str("hundert");
        }
        if rest > 0 {
            below_hundred(rest, text);
        }
    }
    let mut text = String::new();
    let (thousands, rest) = (number / 1000, number % 1000);
    if thousands > 0 {
        below_thousand(thousands, false, &mut text);
        text.push_str("tausend");
    }
    below_thousand(rest, thousands == 0, &mut text);
    let last = number % 100;
    if number == 0 {
        text.push_str(if ordinal { "nullte" } else { "null" });
    } else if ordinal {
        match last {
            // 1 to 19 take -te, four of them with a stem of their own; the rest -ste.
            1..=19 => {
                let one = german_inner(last);
                if let Some(stem) = text.strip_suffix(one) {
                    text = stem.to_owned();
                }
                match last {
                    1 => text.push_str("erste"),
                    3 => text.push_str("dritte"),
                    7 => text.push_str("siebente"),
                    8 => text.push_str("achte"),
                    _ => {
                        text.push_str(one);
                        text.push_str("te");
                    }
                }
            }
            _ => text.push_str("ste"),
        }
    } else if last == 1 {
        // 1 at the end is `eins`.
        text.push('s');
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(number: u32, format: NumberFormat) -> String {
        number_text(number, &format, None).0
    }

    /// Word's `\* Caps` and `\* Upper` of E-number-formats-limits, case 16 (#700).
    #[test]
    fn case_switches_write_the_value_as_word_writes_it() {
        assert_eq!(
            cased(text(27, NumberFormat::CardinalText), FieldCase::Caps),
            "Twenty-Seven"
        );
        assert_eq!(
            cased(text(27, NumberFormat::OrdinalText), FieldCase::Upper),
            "TWENTY-SEVENTH"
        );
    }

    /// The case switches no reference shows yet: hypotheses until one does.
    #[test]
    fn case_switches_change_letters_only_where_their_words_start() {
        let cases = [
            (
                "twenty-seven and 00/100",
                FieldCase::Caps,
                "Twenty-Seven And 00/100",
            ),
            (
                "twenty-seven and 00/100",
                FieldCase::FirstCap,
                "Twenty-seven and 00/100",
            ),
            ("27th", FieldCase::Caps, "27th"),
            ("27th", FieldCase::FirstCap, "27th"),
            ("- 27 -", FieldCase::FirstCap, "- 27 -"),
            ("xxvii", FieldCase::Caps, "Xxvii"),
            ("XXVII", FieldCase::Caps, "XXVII"),
            ("XXVII", FieldCase::Lower, "xxvii"),
            ("1b", FieldCase::Upper, "1B"),
            ("Siebenundzwanzig", FieldCase::Lower, "siebenundzwanzig"),
            ("Dreißigste", FieldCase::Upper, "DREISSIGSTE"),
            ("", FieldCase::Caps, ""),
            ("Twenty-Seven", FieldCase::AsWritten, "Twenty-Seven"),
            ("XXVII", FieldCase::LowerFirstCap, "Xxvii"),
            ("ONE AND TWO", FieldCase::LowerFirstCap, "One and two"),
            ("ONE AND TWO", FieldCase::LowerCaps, "One And Two"),
        ];
        for (value, case, expected) in cases {
            assert_eq!(cased(value.into(), case), expected, "{value} in {case:?}");
        }
    }

    /// Microsoft's knowledge base (Q118481, Q196724) turns RICHARD into Richard with
    /// `\*lower \*firstcap`: the switches apply in turn.
    #[test]
    fn case_switches_apply_in_turn() {
        use FieldCase::{AsWritten, Caps, FirstCap, Lower, LowerCaps, LowerFirstCap, Upper};
        let all = [
            AsWritten,
            Upper,
            Lower,
            FirstCap,
            Caps,
            LowerFirstCap,
            LowerCaps,
        ];
        for first in all {
            for next in all {
                for text in ["RICHARD the Third", "one TWO", "twenty-seven and 00/100"] {
                    assert_eq!(
                        cased(text.into(), first.then(next)),
                        cased(cased(text.into(), first), next),
                        "{text} in {first:?}, then {next:?}"
                    );
                }
            }
        }
        assert_eq!(cased("RICHARD".into(), Lower.then(FirstCap)), "Richard");
    }

    #[test]
    fn numbers_are_written_in_each_format() {
        assert_eq!(text(7, NumberFormat::Decimal), "7");
        assert_eq!(text(7, NumberFormat::DecimalZero), "07");
        assert_eq!(text(123, NumberFormat::DecimalZero), "123");
        let letters: Vec<String> = [1, 26, 27, 52, 53]
            .into_iter()
            .map(|n| text(n, NumberFormat::LowerLetter))
            .collect();
        assert_eq!(letters, ["a", "z", "aa", "zz", "aaa"]);
        assert_eq!(text(28, NumberFormat::UpperLetter), "BB");
        let romans: Vec<String> = [1, 4, 9, 14, 40, 90, 400, 1994, 3999, 4000]
            .into_iter()
            .map(|n| text(n, NumberFormat::UpperRoman))
            .collect();
        assert_eq!(
            romans,
            [
                "I",
                "IV",
                "IX",
                "XIV",
                "XL",
                "XC",
                "CD",
                "MCMXCIV",
                "MMMCMXCIX",
                "MMMM"
            ]
        );
        assert_eq!(text(12, NumberFormat::LowerRoman), "xii");
        let ordinals: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 101, 111]
            .into_iter()
            .map(|n| text(n, NumberFormat::Ordinal))
            .collect();
        assert_eq!(
            ordinals,
            [
                "1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "101st",
                "111th"
            ]
        );
        let marks: Vec<String> = [1, 2, 3, 4, 5, 8]
            .into_iter()
            .map(|n| text(n, NumberFormat::Chicago))
            .collect();
        assert_eq!(
            marks,
            ["*", "\u{2020}", "\u{2021}", "\u{a7}", "**", "\u{a7}\u{a7}"]
        );
        assert_eq!(text(3, NumberFormat::None), "");
        assert_eq!(text(3, NumberFormat::Bullet), "");
        // Zero has no letter or numeral (E-number-formats, case 01).
        assert_eq!(text(0, NumberFormat::UpperRoman), "");
        assert_eq!(text(0, NumberFormat::LowerRoman), "");
        assert_eq!(text(0, NumberFormat::UpperLetter), "");
        assert_eq!(text(0, NumberFormat::LowerLetter), "");
        assert_eq!(text(0, NumberFormat::Chicago), "0");
    }

    #[test]
    fn labels_and_notes_say_how_their_numbers_depart_from_the_format() {
        let none = Departures::default();
        let hebrew = NumberFormat::Other("hebrew1".into());
        assert_eq!(
            number_text(5, &hebrew, None),
            (
                "5".to_owned(),
                Departures {
                    unsupported: true,
                    ..none
                }
            )
        );
        assert_eq!(
            number_text(5, &NumberFormat::Decimal, None),
            ("5".to_owned(), none)
        );
        // Letters of labels and notes start again after 780, `zzz…z` (30 times).
        for (number, format, text) in [
            (780, NumberFormat::LowerLetter, "z".repeat(30)),
            (781, NumberFormat::LowerLetter, "a".to_owned()),
            (783, NumberFormat::LowerLetter, "c".to_owned()),
            (1561, NumberFormat::UpperLetter, "A".to_owned()),
            (0, NumberFormat::LowerLetter, String::new()),
        ] {
            assert_eq!(number_text(number, &format, None), (text, none), "{number}");
        }
        // Their English words start with a capital, and so does English for a language
        // without words.
        for (format, language, text) in [
            (NumberFormat::CardinalText, None, "Twenty-seven"),
            (NumberFormat::OrdinalText, Some("en-GB"), "Twenty-seventh"),
        ] {
            assert_eq!(
                number_text(27, &format, language),
                (text.to_owned(), none),
                "{format:?}"
            );
        }
        // Words in the language of the label or note, English for one without words.
        assert_eq!(
            number_text(27, &NumberFormat::CardinalText, Some("de-DE")),
            ("Siebenundzwanzig".to_owned(), none)
        );
        assert_eq!(
            number_text(27, &NumberFormat::Ordinal, Some("fr-FR")),
            (
                "27th".to_owned(),
                Departures {
                    language: true,
                    ..none
                }
            )
        );
        // A format without words has no language to depart from.
        assert_eq!(
            number_text(27, &NumberFormat::Hex, Some("fr-FR")),
            ("1B".to_owned(), none)
        );
    }

    #[test]
    fn only_words_and_ordinals_have_a_language() {
        use NumberFormat::*;
        let formats = [
            Decimal,
            DecimalZero,
            NumberInDash,
            LowerLetter,
            UpperLetter,
            LowerRoman,
            UpperRoman,
            Ordinal,
            CardinalText,
            OrdinalText,
            DollarText,
            Hex,
            Chicago,
            Bullet,
            None,
            Other("hebrew1".into()),
        ];
        let with: Vec<&NumberFormat> = formats.iter().filter(|f| in_language(f)).collect();
        assert_eq!(with, [&Ordinal, &CardinalText, &OrdinalText, &DollarText]);
    }

    #[test]
    fn large_numbers_stay_short() {
        // 30 marks at most: 4294967295 is the 15th place of the 120 marks.
        assert_eq!(text(u32::MAX, NumberFormat::Chicago), "\u{2021}".repeat(4));
        assert_eq!(
            written(u32::MAX, &NumberFormat::UpperRoman, Words::English),
            Written::Unrepresentable
        );
        assert_eq!(
            written(u32::MAX, &NumberFormat::Hex, Words::English),
            Written::Unrepresentable
        );
        assert_eq!(
            written(u32::MAX, &NumberFormat::UpperLetter, Words::English),
            Written::Unrepresentable
        );
    }

    /// Each line of Word's references `E-number-formats` and `E-number-formats-letters`:
    /// a number and what Word writes for it in each format, words and ordinals in English.
    #[test]
    fn numbers_are_written_as_word_writes_them() {
        use NumberFormat::*;
        let error = UNREPRESENTABLE;
        let cases: [(u32, NumberFormat, &str); 67] = [
            (0, Decimal, "0"),
            (0, NumberInDash, "- 0 -"),
            (0, UpperLetter, ""),
            (0, LowerRoman, ""),
            (0, Ordinal, "0th"),
            (0, CardinalText, "zero"),
            (0, OrdinalText, "zeroth"),
            (0, Hex, "0"),
            (0, DollarText, "zero and 00/100"),
            (27, NumberInDash, "- 27 -"),
            (27, UpperLetter, "AA"),
            (27, LowerLetter, "aa"),
            (27, UpperRoman, "XXVII"),
            (27, LowerRoman, "xxvii"),
            (27, Ordinal, "27th"),
            (27, CardinalText, "twenty-seven"),
            (27, OrdinalText, "twenty-seventh"),
            (27, Hex, "1B"),
            (27, DollarText, "twenty-seven and 00/100"),
            (53, UpperLetter, "AAA"),
            (53, UpperRoman, "LIII"),
            (53, Ordinal, "53rd"),
            (53, CardinalText, "fifty-three"),
            (53, OrdinalText, "fifty-third"),
            (53, Hex, "35"),
            (53, DollarText, "fifty-three and 00/100"),
            (1665, NumberInDash, "- 1665 -"),
            (1665, UpperLetter, error),
            (1665, LowerLetter, error),
            (1665, UpperRoman, "MDCLXV"),
            (1665, Ordinal, "1665th"),
            (1665, CardinalText, "one thousand six hundred sixty-five"),
            (1665, OrdinalText, "one thousand six hundred sixty-fifth"),
            (1665, Hex, "681"),
            (
                1665,
                DollarText,
                "one thousand six hundred sixty-five and 00/100",
            ),
            (4000, UpperRoman, "MMMM"),
            (4000, CardinalText, "four thousand"),
            (4000, OrdinalText, "four thousandth"),
            (4000, Hex, "FA0"),
            (4000, DollarText, "four thousand and 00/100"),
            (4999, UpperRoman, "MMMMCMXCIX"),
            (4999, LowerRoman, "mmmmcmxcix"),
            (4999, CardinalText, "four thousand nine hundred ninety-nine"),
            (4999, OrdinalText, "four thousand nine hundred ninety-ninth"),
            (4999, Hex, "1387"),
            (116, Chicago, &"\u{a7}".repeat(29)),
            (117, Chicago, &"*".repeat(30)),
            (9, UpperRoman, "IX"),
            (9, LowerLetter, "i"),
            (9, CardinalText, "nine"),
            (520, UpperLetter, &"Z".repeat(20)),
            (520, LowerRoman, "dxx"),
            (780, LowerLetter, &"z".repeat(30)),
            (780, UpperRoman, "DCCLXXX"),
            (781, UpperLetter, error),
            (781, LowerLetter, error),
            (781, LowerRoman, "dcclxxxi"),
            (1040, UpperLetter, error),
            (1040, UpperRoman, "MXL"),
            (1300, LowerLetter, error),
            (1300, UpperRoman, "MCCC"),
            (1664, UpperLetter, error),
            (1664, UpperRoman, "MDCLXIV"),
            (5000, LowerLetter, error),
            (5000, UpperRoman, "MMMMM"),
            (10000, UpperRoman, "MMMMMMMMMM"),
            (10000, LowerRoman, "mmmmmmmmmm"),
        ];
        for (number, format, word) in cases {
            let ours = match written(number, &format, Words::English) {
                Written::Text(text) => text,
                Written::Decimal(text) => format!("decimal {text}"),
                Written::Unrepresentable => UNREPRESENTABLE.to_owned(),
            };
            assert_eq!(ours, word, "{number} in {format:?}");
        }
    }

    /// Roman numerals as Word's references write them: `E-number-formats-roman` at its
    /// cases 01, 04, 09, 11, 12 and 18, `E-number-formats-limits`, which has capitals
    /// only, at 64999, 65000 and 100000 (#707).
    #[test]
    fn roman_numerals_stop_after_32767() {
        let cases = [
            (10_001, Some("MMMMMMMMMMI")),
            (16_383, Some("MMMMMMMMMMMMMMMMCCCLXXXIII")),
            (31_888, Some("MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMDCCCLXXXVIII")),
            (32_767, Some("MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMDCCLXVII")),
            (32_768, None),
            (64_000, None),
            (64_999, None),
            (65_000, None),
            (100_000, None),
        ];
        for (number, word) in cases {
            for (format, word) in [
                (NumberFormat::UpperRoman, word.map(str::to_owned)),
                (NumberFormat::LowerRoman, word.map(str::to_lowercase)),
            ] {
                assert_eq!(
                    written(number, &format, Words::English),
                    word.map_or(Written::Unrepresentable, Written::Text),
                    "{number} in {format:?}"
                );
            }
        }
        // A list label or a note writes such a number in decimal and says so.
        assert_eq!(
            number_text(32_768, &NumberFormat::UpperRoman, None),
            (
                "32768".to_owned(),
                Departures {
                    unrepresentable: true,
                    ..Departures::default()
                }
            )
        );
    }

    /// Hex as Word's reference `E-number-formats-limits` writes it, cases 03 to 05 (#707):
    /// 32767 and 32768 in hex digits, 65536 not at all; 65535 as `FFFF` follows `MAX_HEX`,
    /// whose limit between them is a hypothesis.
    #[test]
    fn hex_stops_after_four_digits() {
        let hex = |number| written(number, &NumberFormat::Hex, Words::English);
        assert_eq!(hex(32767), Written::Text("7FFF".to_owned()));
        assert_eq!(hex(32768), Written::Text("8000".to_owned()));
        assert_eq!(hex(65535), Written::Text("FFFF".to_owned()));
        assert_eq!(hex(65536), Written::Unrepresentable);
        // A list label or a note writes such a number in decimal and says so.
        assert_eq!(
            number_text(65536, &NumberFormat::Hex, None),
            (
                "65536".to_owned(),
                Departures {
                    unrepresentable: true,
                    ..Departures::default()
                }
            )
        );
    }

    /// Chicago marks as Word writes them: 116 and 117 in its reference `E-number-formats`,
    /// 118 to 1000 in `E-number-formats-limits`, pages 6 to 12 (#708); after 120, thirty
    /// `§`, the marks start again at one `*`, and 240 ends the second round.
    #[test]
    fn chicago_marks_start_again_after_120() {
        let cases: [(u32, char, usize); 13] = [
            (1, '*', 1),
            (4, '\u{a7}', 1),
            (5, '*', 2),
            (116, '\u{a7}', 29),
            (117, '*', 30),
            (118, '\u{2020}', 30),
            (120, '\u{a7}', 30),
            (121, '*', 1),
            (200, '\u{a7}', 20),
            (240, '\u{a7}', 30),
            (256, '\u{a7}', 4),
            (257, '*', 5),
            (1000, '\u{a7}', 10),
        ];
        for (number, mark, repeats) in cases {
            assert_eq!(
                written(number, &NumberFormat::Chicago, Words::English),
                Written::Text(mark.to_string().repeat(repeats)),
                "{number}"
            );
        }
        // A list label or a note in Chicago marks departs from nothing.
        assert_eq!(
            number_text(121, &NumberFormat::Chicago, None),
            ("*".to_owned(), Departures::default())
        );
    }

    #[test]
    fn german_ordinals_and_words_are_written_as_word_writes_them() {
        // E-number-formats, case 02.
        let german = |format| match written(27, &format, Words::German) {
            Written::Text(text) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(german(NumberFormat::Ordinal), "27.");
        assert_eq!(german(NumberFormat::OrdinalText), "Siebenundzwanzigste");
        assert_eq!(german(NumberFormat::CardinalText), "Siebenundzwanzig");
        // German dollar text is a hypothesis until a reference shows it.
        assert_eq!(
            german(NumberFormat::DollarText),
            "Siebenundzwanzig und 00/100"
        );
    }

    /// Each German case of Word's reference `E-number-formats-languages` (#709): a number
    /// and Word's CardText and OrdText of it.
    #[test]
    fn german_words_are_written_as_word_writes_them() {
        let cases: [(u32, &str, &str); 14] = [
            (0, "Null", "Nullte"),
            (1, "Eins", "Erste"),
            (3, "Drei", "Dritte"),
            (7, "Sieben", "Siebente"),
            (8, "Acht", "Achte"),
            (16, "Sechzehn", "Sechzehnte"),
            (17, "Siebzehn", "Siebzehnte"),
            (21, "Einundzwanzig", "Einundzwanzigste"),
            (100, "Hundert", "Hundertste"),
            (101, "Hunderteins", "Hunderterste"),
            (1000, "Eintausend", "Eintausendste"),
            (1001, "Eintausendeins", "Eintausenderste"),
            (
                1665,
                "Eintausendsechshundertfünfundsechzig",
                "Eintausendsechshundertfünfundsechzigste",
            ),
            (
                999_999,
                "Neunhundertneunundneunzigtausendneunhundertneunundneunzig",
                "Neunhundertneunundneunzigtausendneunhundertneunundneunzigste",
            ),
        ];
        for (number, cardinal, ordinal) in cases {
            for (format, word) in [
                (NumberFormat::CardinalText, cardinal),
                (NumberFormat::OrdinalText, ordinal),
            ] {
                assert_eq!(
                    written(number, &format, Words::German),
                    Written::Text(word.to_owned()),
                    "{number} in {format:?}"
                );
            }
        }
    }

    /// German words no reference of Word shows yet, which follow German grammar: a
    /// hypothesis until one does.
    #[test]
    fn german_words_follow_german_grammar() {
        let words: Vec<(String, String)> = [11, 20, 30, 107, 199, 200, 1100, 100_000, 100_100]
            .into_iter()
            .map(|n| (german(n, false), german(n, true)))
            .collect();
        let expected = [
            ("Elf", "Elfte"),
            ("Zwanzig", "Zwanzigste"),
            ("Dreißig", "Dreißigste"),
            ("Hundertsieben", "Hundertsiebente"),
            ("Hundertneunundneunzig", "Hundertneunundneunzigste"),
            ("Zweihundert", "Zweihundertste"),
            ("Eintausendeinhundert", "Eintausendeinhundertste"),
            ("Einhunderttausend", "Einhunderttausendste"),
            (
                "Einhunderttausendeinhundert",
                "Einhunderttausendeinhundertste",
            ),
        ];
        let expected: Vec<(String, String)> = expected
            .into_iter()
            .map(|(cardinal, ordinal)| (cardinal.to_owned(), ordinal.to_owned()))
            .collect();
        assert_eq!(words, expected);
    }

    #[test]
    fn english_words_have_every_ordinal_form() {
        let ordinals: Vec<String> = [1, 2, 3, 5, 8, 9, 12, 20, 40, 100, 101, 112, 999_999]
            .into_iter()
            .map(|n| english(n, true))
            .collect();
        assert_eq!(
            ordinals,
            [
                "first",
                "second",
                "third",
                "fifth",
                "eighth",
                "ninth",
                "twelfth",
                "twentieth",
                "fortieth",
                "one hundredth",
                "one hundred first",
                "one hundred twelfth",
                "nine hundred ninety-nine thousand nine hundred ninety-ninth",
            ]
        );
    }

    #[test]
    fn words_stop_at_a_million() {
        // Microsoft's knowledge base article Q97591 gives 999,999 as the largest.
        for format in [
            NumberFormat::CardinalText,
            NumberFormat::OrdinalText,
            NumberFormat::DollarText,
        ] {
            for words in [Words::English, Words::German] {
                assert!(matches!(written(999_999, &format, words), Written::Text(_)));
                assert_eq!(written(1_000_000, &format, words), Written::Unrepresentable);
            }
        }
        // Lists and notes write such a number in decimal and say so.
        let (text, departures) = number_text(1_000_000, &NumberFormat::CardinalText, None);
        assert_eq!(text, "1000000");
        assert!(departures.unrepresentable);
    }

    #[test]
    fn languages_are_read_from_their_tags() {
        assert_eq!(Words::of(None), (Words::English, true));
        assert_eq!(Words::of(Some("en-GB")), (Words::English, true));
        assert_eq!(Words::of(Some("DE-at")), (Words::German, true));
        assert_eq!(Words::of(Some("de")), (Words::German, true));
        assert_eq!(Words::of(Some("")), (Words::English, true));
        assert_eq!(Words::of(Some("fr-FR")), (Words::English, false));
        assert_eq!(Words::of(Some("deu")), (Words::English, false));
    }
}
