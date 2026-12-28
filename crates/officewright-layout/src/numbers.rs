//! Numbers as text, in the formats of page numbers, fields and list labels.

use std::ops::Range;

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

/// The largest number written in `chineseCounting`: MS-OI29500 2.1.548 o says that Word
/// displays no value above it. A hypothesis until a reference of Word shows it.
const MAX_CHINESE_COUNTING: u32 = 217_483_647;

/// The largest number written in `chineseCountingThousand` and `chineseLegalSimplified`:
/// MS-OI29500 2.1.548 j says that Word writes nothing after it. A hypothesis until a
/// reference of Word shows it.
const MAX_CHINESE_GROUPS: u32 = 999_999;

/// The characters of `chineseCounting` for 0 to 9 (ECMA-376 Part 1, §17.18.59). The
/// standard's list and the numFmt extensions of MS-DOCX (2.4) give U+25CB, a circle, for
/// zero, though the standard's example is printed with U+3007.
const CHINESE_COUNTING: [char; 10] = [
    '\u{25CB}', '一', '二', '三', '四', '五', '六', '七', '八', '九',
];

/// The characters of a Chinese format that names the powers of ten.
struct ChineseGroups {
    /// 0 to 9.
    digits: [char; 10],
    /// The names of 10, 100, 1000 and 10,000.
    ten: char,
    hundred: char,
    thousand: char,
    ten_thousand: char,
    /// The numbers in which a zero stands for the thousands they do not have.
    zero_for_thousands: Range<u32>,
}

/// The characters of `chineseCountingThousand` (ECMA-376 Part 1, §17.18.59). For missing
/// thousands the standard writes a zero from 10,000 to 100,000; Word does not
/// (MS-OI29500 2.1.548 e).
const CHINESE_THOUSANDS: ChineseGroups = ChineseGroups {
    digits: ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'],
    ten: '十',
    hundred: '百',
    thousand: '千',
    ten_thousand: '万',
    zero_for_thousands: 0..0,
};

/// The characters of `chineseLegalSimplified` (ECMA-376 Part 1, §17.18.59), whose digits
/// begin at 0 (MS-OI29500 2.1.548 p). For 10,000 the standard has U+4E07 and Word U+842C
/// (MS-OI29500 2.1.548 q).
const CHINESE_LEGAL: ChineseGroups = ChineseGroups {
    digits: ['零', '壹', '贰', '叁', '肆', '伍', '陆', '柒', '捌', '玖'],
    ten: '拾',
    hundred: '佰',
    thousand: '仟',
    ten_thousand: '\u{842C}',
    zero_for_thousands: 10_000..100_000,
};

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
    /// In decimal, since the layout does not write the format, or not this number in it.
    Decimal(String),
    /// Not at all: the format cannot represent the number, and Word writes
    /// [`UNREPRESENTABLE`] in a field.
    Unrepresentable,
}

/// How a list label's or a note's number is written otherwise than its format says, for
/// the report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Departures {
    /// In decimal, since the layout does not write the format, or not this number in it.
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
        NumberFormat::ChineseCounting if number > MAX_CHINESE_COUNTING => {
            return Written::Unrepresentable;
        }
        NumberFormat::ChineseCounting => chinese_counting(number),
        NumberFormat::ChineseCountingThousand | NumberFormat::ChineseLegalSimplified
            if number > MAX_CHINESE_GROUPS =>
        {
            return Written::Unrepresentable;
        }
        // The standard has no form for 0. For 10 it gives 一十 (ECMA-376 Part 1,
        // §17.18.59) where MS-DOCX 2.4 gives 十, which leaves its 一十一 to 一十九 in
        // doubt too. These stay decimal until a reference of Word shows them.
        NumberFormat::ChineseCountingThousand if matches!(number, 0 | 10..=19) => {
            return Written::Decimal(number.to_string());
        }
        NumberFormat::ChineseCountingThousand => chinese_groups(number, &CHINESE_THOUSANDS),
        NumberFormat::ChineseLegalSimplified => chinese_groups(number, &CHINESE_LEGAL),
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

/// `number` in `chineseCounting`: 一 to 九, 十, 十一 to 九十九, and from 100 on a character
/// for each decimal digit, as in 一○一. Word's reference `generated/contract-zh` shows 1 to
/// 8. The rest is a hypothesis until a reference shows it: it follows ECMA-376 Part 1,
/// §17.18.59, for 11 to 19 and for whole tens its example (十一, 二十), since its steps,
/// taken literally, would write 一十一 and 二十○.
fn chinese_counting(number: u32) -> String {
    let digit = |value: u32| CHINESE_COUNTING.get(value as usize);
    if !(10..100).contains(&number) {
        let digits = number.to_string();
        return digits
            .chars()
            .filter_map(|ch| ch.to_digit(10).and_then(digit))
            .collect();
    }
    let (tens, ones) = (number / 10, number % 10);
    let mut text = String::new();
    if tens > 1 {
        text.extend(digit(tens));
    }
    text.push('十');
    if ones > 0 {
        text.extend(digit(ones));
    }
    text
}

/// `number`, at most [`MAX_CHINESE_GROUPS`], with the digit and the name of each of its
/// powers of ten in the characters of `set`, by the steps of ECMA-376 Part 1, §17.18.59:
/// 一百一十, 壹仟零壹拾. A zero stands for missing hundreds only from 1000 to 10,000 and for
/// missing tens only from 100 to 1000, as those steps say, so that 1101 has none. Where
/// the standard's examples differ from its steps (九九 for 99, 一百一 for 101) the steps
/// hold. No reference of Word shows any of these numbers: all of it is a hypothesis until
/// one does.
fn chinese_groups(number: u32, set: &ChineseGroups) -> String {
    let digit = |value: u32| set.digits.get(value as usize);
    let mut text = String::new();
    if number == 0 {
        text.extend(digit(0));
        return text;
    }
    let ten_thousands = number / 10_000;
    if ten_thousands > 0 {
        // 100,000 is ten ten thousands, 一十万.
        if ten_thousands >= 10 {
            text.extend(digit(ten_thousands / 10));
            text.push(set.ten);
        }
        if ten_thousands % 10 > 0 {
            text.extend(digit(ten_thousands % 10));
        }
        text.push(set.ten_thousand);
    }
    let groups = [
        (1000, set.thousand, &set.zero_for_thousands),
        (100, set.hundred, &(1000..10_000)),
        (10, set.ten, &(100..1000)),
    ];
    for (size, name, zero) in groups {
        let count = number / size % 10;
        if count > 0 {
            text.extend(digit(count));
            text.push(name);
        } else if number % size > 0 && zero.contains(&number) {
            text.extend(digit(0));
        }
    }
    if number % 10 > 0 {
        text.extend(digit(number % 10));
    }
    text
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
            ChineseCounting,
            ChineseCountingThousand,
            ChineseLegalSimplified,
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

    /// The numbers at the boundaries of the Chinese formats, each as `chineseCounting`,
    /// `chineseCountingThousand` and `chineseLegalSimplified` write it. Word's reference
    /// `generated/contract-zh` shows 1 to 8 in the first; the rest follows ECMA-376
    /// Part 1, §17.18.59, and MS-OI29500 2.1.548, hypotheses until a reference shows them.
    #[test]
    fn chinese_numbers_are_written_as_the_standard_and_microsoft_s_notes_say() {
        let of = |text: &str| match text.strip_prefix("decimal ") {
            Some(number) => Written::Decimal(number.to_owned()),
            None if text == UNREPRESENTABLE => Written::Unrepresentable,
            None => Written::Text(text.to_owned()),
        };
        let error = UNREPRESENTABLE;
        let cases = [
            (0, "\u{25CB}", "decimal 0", "零"),
            (1, "一", "一", "壹"),
            (2, "二", "二", "贰"),
            (3, "三", "三", "叁"),
            (4, "四", "四", "肆"),
            (5, "五", "五", "伍"),
            (6, "六", "六", "陆"),
            (7, "七", "七", "柒"),
            (8, "八", "八", "捌"),
            (9, "九", "九", "玖"),
            (10, "十", "decimal 10", "壹拾"),
            (11, "十一", "decimal 11", "壹拾壹"),
            (19, "十九", "decimal 19", "壹拾玖"),
            (20, "二十", "二十", "贰拾"),
            (21, "二十一", "二十一", "贰拾壹"),
            (99, "九十九", "九十九", "玖拾玖"),
            (100, "一\u{25CB}\u{25CB}", "一百", "壹佰"),
            (101, "一\u{25CB}一", "一百零一", "壹佰零壹"),
            (110, "一一\u{25CB}", "一百一十", "壹佰壹拾"),
            (1000, "一\u{25CB}\u{25CB}\u{25CB}", "一千", "壹仟"),
            (1001, "一\u{25CB}\u{25CB}一", "一千零一", "壹仟零壹"),
            (1010, "一\u{25CB}一\u{25CB}", "一千零一十", "壹仟零壹拾"),
            (9999, "九九九九", "九千九百九十九", "玖仟玖佰玖拾玖"),
            (
                10_000,
                "一\u{25CB}\u{25CB}\u{25CB}\u{25CB}",
                "一万",
                "壹\u{842C}",
            ),
            (
                999_999,
                "九九九九九九",
                "九十九万九千九百九十九",
                "玖拾玖\u{842C}玖仟玖佰玖拾玖",
            ),
            (
                1_000_000,
                "一\u{25CB}\u{25CB}\u{25CB}\u{25CB}\u{25CB}\u{25CB}",
                error,
                error,
            ),
            (217_483_647, "二一七四八三六四七", error, error),
            (217_483_648, error, error, error),
            (u32::MAX, error, error, error),
        ];
        for (number, counting, thousand, legal) in cases {
            for (format, expected) in [
                (NumberFormat::ChineseCounting, counting),
                (NumberFormat::ChineseCountingThousand, thousand),
                (NumberFormat::ChineseLegalSimplified, legal),
            ] {
                assert_eq!(
                    written(number, &format, Words::English),
                    of(expected),
                    "{number} in {format:?}"
                );
            }
        }
    }

    /// Where the steps of ECMA-376 Part 1, §17.18.59, write a zero for the powers of ten a
    /// number does not have: for the hundreds only below 10,000 and for the tens only
    /// below 1000, and for the thousands only in `chineseLegalSimplified`, since Word
    /// leaves that zero out in `chineseCountingThousand` (MS-OI29500 2.1.548 e). 105, 1005
    /// and 10,005 are the standard's own samples. Hypotheses until a reference shows them.
    #[test]
    fn a_zero_stands_for_missing_powers_of_ten_where_the_standard_says() {
        let cases = [
            (105, "一百零五", "壹佰零伍"),
            (1005, "一千零五", "壹仟零伍"),
            (1100, "一千一百", "壹仟壹佰"),
            (1101, "一千一百一", "壹仟壹佰壹"),
            (10_005, "一万五", "壹\u{842C}零伍"),
            (10_010, "一万一十", "壹\u{842C}零壹拾"),
            (10_100, "一万一百", "壹\u{842C}零壹佰"),
            (11_005, "一万一千五", "壹\u{842C}壹仟伍"),
            (50_000, "五万", "伍\u{842C}"),
            (100_000, "一十万", "壹拾\u{842C}"),
            (100_005, "一十万五", "壹拾\u{842C}伍"),
            (120_000, "一十二万", "壹拾贰\u{842C}"),
        ];
        for (number, thousand, legal) in cases {
            assert_eq!(
                chinese_groups(number, &CHINESE_THOUSANDS),
                thousand,
                "{number}"
            );
            assert_eq!(chinese_groups(number, &CHINESE_LEGAL), legal, "{number}");
        }
    }

    /// The code points ECMA-376 Part 1, §17.18.59, lists, but for the ten thousand of
    /// `chineseLegalSimplified`, for which Word has U+842C (MS-OI29500 2.1.548 q). Other
    /// characters look like some of them, as U+3007 does like U+25CB.
    #[test]
    fn chinese_numbers_use_the_characters_the_standard_lists() {
        let points = |text: String| text.chars().map(u32::from).collect::<Vec<_>>();
        let ones = [
            0x4E00, 0x4E8C, 0x4E09, 0x56DB, 0x4E94, 0x516D, 0x4E03, 0x516B, 0x4E5D,
        ];
        let legal_ones = [
            0x58F9, 0x8D30, 0x53C1, 0x8086, 0x4F0D, 0x9646, 0x67D2, 0x634C, 0x7396,
        ];
        assert_eq!(
            points(text(123_456_789, NumberFormat::ChineseCounting)),
            ones
        );
        assert_eq!(
            points(text(100, NumberFormat::ChineseCounting)),
            [0x4E00, 0x25CB, 0x25CB]
        );
        assert_eq!(points(text(10, NumberFormat::ChineseCounting)), [0x5341]);
        for (number, (one, legal_one)) in (1..).zip(ones.into_iter().zip(legal_ones)) {
            assert_eq!(
                points(text(number, NumberFormat::ChineseCountingThousand)),
                [one]
            );
            assert_eq!(
                points(text(number, NumberFormat::ChineseLegalSimplified)),
                [legal_one]
            );
        }
        assert_eq!(
            points(text(11_110, NumberFormat::ChineseCountingThousand)),
            [
                0x4E00, 0x4E07, 0x4E00, 0x5343, 0x4E00, 0x767E, 0x4E00, 0x5341
            ]
        );
        assert_eq!(
            points(text(11_110, NumberFormat::ChineseLegalSimplified)),
            [
                0x58F9, 0x842C, 0x58F9, 0x4EDF, 0x58F9, 0x4F70, 0x58F9, 0x62FE
            ]
        );
        assert_eq!(
            points(text(101, NumberFormat::ChineseCountingThousand)),
            [0x4E00, 0x767E, 0x96F6, 0x4E00]
        );
        assert_eq!(
            points(text(0, NumberFormat::ChineseLegalSimplified)),
            [0x96F6]
        );
    }

    #[test]
    fn the_report_names_only_the_chinese_numbers_written_in_decimal() {
        let none = Departures::default();
        let unsupported = Departures {
            unsupported: true,
            ..none
        };
        let unrepresentable = Departures {
            unrepresentable: true,
            ..none
        };
        let departures = |number, format| number_text(number, &format, Some("zh-CN")).1;
        for number in (0..=130).chain([1000, 1010, 9999, 10_000, 999_999]) {
            assert_eq!(
                departures(number, NumberFormat::ChineseCounting),
                none,
                "{number}"
            );
            assert_eq!(
                departures(number, NumberFormat::ChineseLegalSimplified),
                none,
                "{number}"
            );
            let decimal = matches!(number, 0 | 10..=19);
            assert_eq!(
                departures(number, NumberFormat::ChineseCountingThousand),
                if decimal { unsupported } else { none },
                "{number}"
            );
        }
        // A number past a format's end, and a format the layout does not write.
        for format in [
            NumberFormat::ChineseCounting,
            NumberFormat::ChineseCountingThousand,
            NumberFormat::ChineseLegalSimplified,
        ] {
            assert_eq!(
                number_text(u32::MAX, &format, None),
                (u32::MAX.to_string(), unrepresentable),
                "{format:?}"
            );
        }
        assert_eq!(
            number_text(3, &NumberFormat::Other("taiwaneseCounting".into()), None),
            ("3".to_owned(), unsupported)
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
